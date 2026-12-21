//! Claude chats on eevee's `Session` (`engine.claude = "eevee"` in config.json): the provider
//! trait `claude.rs` implements, with eevee speaking Claude's protocol.
//!
//! - A session is an `eevee::session::Session` at level `ask` with `settings: none`, partial
//!   messages, and Claude's settings reported each turn. `settings: none` starts Claude with the
//!   native adapter's flags (`--setting-sources=`, `--strict-mcp-config`, and an empty
//!   `--mcp-config`), so neither engine loads the user's settings files, hooks, plugins, or MCP
//!   servers. A turn reports the model and effort Claude applied as the native adapter does.
//!   `start_session` takes the id eevee chose; `resume_session` resumes a Claude session id,
//!   whichever engine started it.
//! - A turn's `TurnRequest` becomes eevee's `TurnOptions` (effort, context budget). eevee
//!   refuses an effort Claude doesn't apply before the turn's message; on Auto the bridge asks
//!   again once with the effort Claude reported, so Auto still shows a capped effort.
//! - eevee's errors: a refusal before the message, a missing CLI, or a CLI too old is
//!   `NotDispatched`; every other error is `MayHaveDispatched`, so the runtime never retries it.
//! - A turn's start waits for Claude as long as the native adapter does (its
//!   `OPERATION_TIMEOUT`, 30 s), Auto's second start included: past it the start fails
//!   `claude-initialize-timeout` and the session stops, killing Claude. eevee's own wait for
//!   each answer (180 s) is for the user's MCP servers, which `settings: none` doesn't load.
//! - eevee's blocking `Turn` runs on a blocking thread of its own, which forwards its events
//!   and takes answers and interrupts through a channel, since a `Turn` can't be shared.
//! - A stop (the turn's owner dropped or shut down, a cancelled start, an interrupt Claude
//!   doesn't honor in time, the adapter's shutdown) stops the eevee session, which kills
//!   Claude at once, as the native adapter kills its process; the next turn opens the session
//!   again under its id, resuming it once a message reached Claude.
//!
//! - On the cloud instance ([`EeveeClaudeAdapter::in_sandboxes`]) each session runs in a sandbox
//!   of its own that eevee's provider makes ([`Sandboxes`]), never as a process of the instance:
//!   Claude signs in there from the Forge secret `CLAUDE_CODE_OAUTH_TOKEN`, which the provider
//!   resolves, and the session's archive is kept here while its sandbox is gone. eevee keeps the
//!   sandbox across turns and deletes it after `Sandboxes::idle` between turns, saving the
//!   session; the next turn resumes it in a new sandbox. A stop saves and deletes it too.
//!
//! Where this differs from `claude.rs` is written in the chats-on-eevee design
//! (`docs/superpowers/specs/2026-12-19-chats-on-eevee-design.md`).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc as std_mpsc};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use eevee::error::{Error as EeveeError, Kind};
use eevee::events::{EndReason, Event, StepStatus, ToolCall};
use eevee::registry::Cli;
use eevee::session::{Answer, Session, Turn, TurnOptions};
use eevee::spec::{
    Additions, Agent, ClaudeOptions, DEFAULT_SETUP_TIMEOUT, Effort, Level, Login, Placement,
    Profile, ProviderPlacement, RunSpec, SessionCarry, Settings,
};
use eevee_sandbox::client::Provider;
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use uuid::Uuid;

use super::claude::{ClaudeAdapter, MAX_IDENTITIES, MAX_TEXT_BYTES, OPERATION_TIMEOUT, operations};
use super::process::{EVENT_CHANNEL_CAPACITY, MAX_LINE_BYTES};
use super::{
    ApprovalRequestDetails, ApprovalResponse, NativeAgentStatus, NativeChildStatus,
    ProviderAdapter, ProviderCapabilities, ProviderCapability, ProviderError,
    ProviderErrorCategory, ProviderEvent, ProviderHealth, ProviderId, ProviderSession,
    ProviderTurn, ProviderTurnOwner, ResumeSession, StartSession, TurnRequest, UserInputOption,
    UserInputQuestion, child_path, withheld,
};
use crate::context_compaction::{CompactionObservation, CompactionPhase};
use crate::domain::{ConversationId, MutationState};
use crate::thinking::{ThinkingConfiguration, ThinkingPreference};
use crate::tool_operation::ToolOperation;

const MAX_SESSION_BINDINGS: usize = 4096;
const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(5);
/// How often a turn's thread checks for answers, interrupts, and a stop between eevee's events.
const POLL: Duration = Duration::from_millis(20);
/// Where a request's scope is when Claude names no file, as `claude.rs` says it.
const WORKSPACE_SCOPE: &str = "Current Claude session workspace";

/// How long a turn may run in a sandbox. eevee refuses a turn without a deadline there, as its
/// sandbox must end within the provider's longest lifetime (30 days on CoreWeave); on this machine
/// a chat's turn has none. Raise it if a cloud turn ever needs longer.
const SANDBOX_TURN_LIMIT: Duration = Duration::from_secs(6 * 60 * 60);

/// Where a cloud instance's Claude chats run: each chat's session in a sandbox of its own, which
/// eevee's provider makes from `image`.
#[derive(Clone)]
pub struct Sandboxes {
    /// The provider's command (eevee adds `serve`), such as eevee's CoreWeave provider's; None
    /// when it isn't installed.
    pub provider: Option<Vec<String>>,
    /// The instance's own Forge key, which the provider gets as `WANDB_API_KEY`: the variables
    /// withheld from providers (`withhold_from_providers`) stay out of the provider, and the
    /// sandboxes get only the login secret it names. None when the instance has none.
    pub forge_key: Option<String>,
    /// The image each sandbox is made from, holding `claude`; None when it isn't known.
    pub image: Option<String>,
    /// Where each session's archive is kept while its sandbox is gone.
    pub sessions: PathBuf,
    /// How long a session sits between turns before its sandbox is deleted; None is eevee's
    /// 15 minutes (`eevee::spec::DEFAULT_IDLE`), the TDD's.
    pub idle: Option<Duration>,
}

/// How long eevee's transcripts are kept: long enough to look into a turn that went wrong.
pub const TRANSCRIPT_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Removes the session folders in `transcripts` (eevee writes one per session) whose files last
/// changed more than `older_than` ago. A folder's own time is when its files were made, since
/// each turn only appends, so a folder's age is its newest file's. Prompting Time runs it as it
/// opens, before any session, so no open session's folder goes. Only then: an app left open for weeks keeps that time's transcripts
/// until it opens again; run it on the archived-worktree sweep too if that grows large.
pub fn remove_old_transcripts(transcripts: &Path, older_than: Duration) {
    let Ok(entries) = std::fs::read_dir(transcripts) else {
        return;
    };
    let Some(cutoff) = SystemTime::now().checked_sub(older_than) else {
        return;
    };
    let changed = |entry: &std::fs::DirEntry| entry.metadata().and_then(|meta| meta.modified());
    for entry in entries.flatten() {
        // A `DirEntry`'s file type doesn't follow a link, so only eevee's folders go.
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        let Ok(files) = std::fs::read_dir(&path) else {
            continue;
        };
        // Kept when any time can't be read.
        let old = std::iter::once(changed(&entry))
            .chain(files.map(|file| file.and_then(|file| changed(&file))))
            .all(|time| time.is_ok_and(|time| time < cutoff));
        if old {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

/// Claude's chats on eevee. Cloning shares its sessions.
#[derive(Clone)]
pub struct EeveeClaudeAdapter {
    inner: Arc<Inner>,
    start_timeout: Duration,
}

struct Inner {
    binary: PathBuf,
    model: Option<String>,
    /// Where eevee writes each session's transcript.
    transcripts: PathBuf,
    sessions: Mutex<HashMap<String, Arc<Binding>>>,
    stopped: AtomicBool,
    sandboxes: Option<Sandboxes>,
    /// The provider making the sandboxes, started at the first session that needs it and again
    /// once it has exited.
    provider: Mutex<Option<Arc<Provider>>>,
}

struct Binding {
    native_id: String,
    conversation: ConversationId,
    workspace: PathBuf,
    /// eevee's session; None once a stop ended it, until the next turn opens it again.
    session: Mutex<Option<Arc<Session>>>,
    /// Whether Claude may have the session saved: it was resumed, or a turn's message went to
    /// it. Opened again, it then resumes the session; else it opens it under its id again.
    dispatched: AtomicBool,
    /// Set while a turn starts, so a second start on the session is refused.
    starting: AtomicBool,
    active: Mutex<Option<Arc<Active>>>,
}

impl Binding {
    /// Stops Claude now, whatever it is doing, and waits until it has: eevee kills it, giving
    /// it 2 s to exit. For a blocking thread.
    fn halt_blocking(&self) {
        let session = self.session.lock().unwrap().take();
        if let Some(session) = session {
            let _ = session.stop();
        }
    }

    /// [`Binding::halt_blocking`], awaited.
    async fn halt(self: &Arc<Self>) {
        let binding = Arc::clone(self);
        let _ = tokio::task::spawn_blocking(move || binding.halt_blocking()).await;
    }

    /// [`Binding::halt_blocking`] on a thread of its own, for a drop, which can't wait. The
    /// session is taken at once, so a turn started right after opens a new one.
    fn halt_soon(&self) {
        if let Some(session) = self.session.lock().unwrap().take() {
            std::thread::spawn(move || {
                let _ = session.stop();
            });
        }
    }
}

/// A running turn: its thread, and what the adapter's calls send it.
struct Active {
    binding: Weak<Binding>,
    generation: String,
    commands: std_mpsc::Sender<Command>,
    stop: Arc<AtomicBool>,
    terminal: watch::Receiver<Option<Result<(), ProviderError>>>,
    pending: Arc<Mutex<HashMap<String, Pending>>>,
    interrupt_sent: AtomicBool,
    worker: AsyncMutex<Option<JoinHandle<()>>>,
}

impl Active {
    fn running(&self) -> bool {
        !self.stop.load(Ordering::Acquire) && self.terminal.borrow().is_none()
    }

    /// Stops the turn, its Claude killed unless the turn has ended, and waits for its thread.
    async fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        if self.terminal.borrow().is_none()
            && let Some(binding) = self.binding.upgrade()
        {
            binding.halt().await;
        }
        if let Some(worker) = self.worker.lock().await.take() {
            let _ = worker.await;
        }
    }
}

/// A request waiting for the user's answer, by the id the runtime knows it by.
struct Pending {
    eevee_id: String,
    /// A question request's questions: the id the runtime answers by, and Claude's text.
    questions: Option<Vec<(String, String)>>,
}

enum Command {
    Respond {
        request_id: String,
        answer: Answer,
        reply: oneshot::Sender<bool>,
    },
    Interrupt,
}

struct TurnOwner(Arc<Active>);

impl Drop for TurnOwner {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Release);
        if self.0.terminal.borrow().is_none()
            && let Some(binding) = self.0.binding.upgrade()
        {
            binding.halt_soon();
        }
    }
}

#[async_trait]
impl ProviderTurnOwner for TurnOwner {
    async fn shutdown(self: Box<Self>) -> Result<(), ProviderError> {
        self.0.stop().await;
        Ok(())
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        for binding in self.sessions.lock().unwrap().values() {
            if let Some(active) = binding.active.lock().unwrap().as_ref() {
                active.stop.store(true, Ordering::Release);
            }
            binding.halt_soon();
        }
    }
}

impl EeveeClaudeAdapter {
    /// `binary` is the `claude` eevee runs: eevee finds `claude` on PATH, so its folder goes
    /// first there. `model` is a name `claude --model` takes, None keeping Claude's default.
    /// `transcripts` is where eevee writes each session's transcript.
    pub fn new(binary: PathBuf, model: Option<String>, transcripts: PathBuf) -> Self {
        Self {
            inner: Arc::new(Inner {
                binary,
                model,
                transcripts,
                sessions: Mutex::new(HashMap::new()),
                stopped: AtomicBool::new(false),
                sandboxes: None,
                provider: Mutex::new(None),
            }),
            start_timeout: OPERATION_TIMEOUT,
        }
    }

    /// Claude's chats each in a sandbox of its own (`sandboxes`), as on the cloud instance,
    /// where no `claude` runs as a process of the instance.
    pub fn in_sandboxes(model: Option<String>, transcripts: PathBuf, sandboxes: Sandboxes) -> Self {
        let mut adapter = Self::new(PathBuf::from("claude"), model, transcripts);
        Arc::get_mut(&mut adapter.inner)
            .expect("the adapter isn't shared yet")
            .sandboxes = Some(sandboxes);
        adapter
    }

    /// How long a turn's start waits for Claude, `OPERATION_TIMEOUT` unless tests shorten it.
    pub fn with_start_timeout(mut self, limit: Duration) -> Self {
        self.start_timeout = limit;
        self
    }

    fn spec(&self, workspace: PathBuf) -> RunSpec {
        let mut path = self
            .inner
            .binary
            .parent()
            .filter(|folder| folder.is_absolute())
            .map(|folder| vec![folder.to_path_buf()])
            .unwrap_or_default();
        path.extend(std::env::split_paths(&child_path()));
        let path = std::env::join_paths(path)
            .unwrap_or_else(|_| child_path())
            .to_string_lossy()
            .into_owned();
        RunSpec {
            agent: Agent::Claude {
                model: self.inner.model.clone(),
                options: ClaudeOptions {
                    partial_messages: true,
                    report_settings: true,
                    ..ClaudeOptions::default()
                },
            },
            profile: Profile {
                level: Level::Ask,
                settings: Settings::None,
                folders: Vec::new(),
                network: true,
                web: true,
                effort: None,
                keep_session: true,
            },
            workdir: workspace,
            placement: Placement::Local,
            login: Login::Stored,
            additions: Additions {
                env: BTreeMap::from([
                    ("PATH".to_owned(), path),
                    (
                        "CLAUDE_CODE_ENTRYPOINT".to_owned(),
                        "prompting-time".to_owned(),
                    ),
                ]),
                ..Additions::default()
            },
            system_prompt: None,
            answer_schema: None,
            resume: None,
            // A chat's turn has no deadline, as with the native adapter.
            timeout: Duration::MAX,
            transcript_dir: self.inner.transcripts.clone(),
            allow_full_locally: false,
            parent_env: None,
            before: Vec::new(),
            services: Vec::new(),
            after: Vec::new(),
        }
    }

    async fn bind(
        &self,
        resume: Option<String>,
        conversation: ConversationId,
        working_directory: PathBuf,
    ) -> Result<ProviderSession, ProviderError> {
        if resume
            .as_deref()
            .is_some_and(|id| Uuid::parse_str(id).is_err())
        {
            return Err(rejected());
        }
        let workspace = working_directory.canonicalize().map_err(|_| rejected())?;
        if !workspace.is_dir() || self.inner.stopped.load(Ordering::Acquire) {
            return Err(rejected());
        }
        if let Some(id) = &resume
            && let Some(binding) = self.inner.sessions.lock().unwrap().get(id)
        {
            return if binding.conversation == conversation && binding.workspace == workspace {
                Ok(claude_session(id.clone()))
            } else {
                Err(rejected())
            };
        }
        if self.inner.sessions.lock().unwrap().len() >= MAX_SESSION_BINDINGS {
            return Err(protocol_error(
                "session-binding-capacity-create-new-adapter",
            ));
        }
        let dispatched = resume.is_some();
        let session = self.open(workspace.clone(), resume, dispatched).await?;
        let id = session.id().to_owned();
        let mut sessions = self.inner.sessions.lock().unwrap();
        if self.inner.stopped.load(Ordering::Acquire) {
            return Err(rejected());
        }
        match sessions.get(&id) {
            Some(binding)
                if binding.conversation != conversation || binding.workspace != workspace =>
            {
                return Err(rejected());
            }
            // Resumed twice at once: the first binding stays, the second session stops.
            Some(_) => {}
            None => {
                sessions.insert(
                    id.clone(),
                    Arc::new(Binding {
                        native_id: id.clone(),
                        conversation,
                        workspace,
                        session: Mutex::new(Some(Arc::new(session))),
                        dispatched: AtomicBool::new(dispatched),
                        starting: AtomicBool::new(false),
                        active: Mutex::new(None),
                    }),
                );
            }
        }
        Ok(claude_session(id))
    }

    /// Opens an eevee session in `workspace`: resuming `id` when Claude may have it saved
    /// (`dispatched`), else a new one, under `id` when given.
    async fn open(
        &self,
        workspace: PathBuf,
        id: Option<String>,
        dispatched: bool,
    ) -> Result<Session, ProviderError> {
        let mut spec = self.spec(workspace);
        // A sandboxed session's archive is named after its id, so a new one's is chosen here.
        let id = id.or_else(|| {
            self.inner
                .sandboxes
                .as_ref()
                .map(|_| Uuid::new_v4().to_string())
        });
        if !dispatched && let Agent::Claude { options, .. } = &mut spec.agent {
            options.session_id = id.clone();
        }
        let adapter = self.clone();
        tokio::task::spawn_blocking(move || {
            if let (Some(sandboxes), Some(id)) = (&adapter.inner.sandboxes, &id) {
                adapter.place(&mut spec, sandboxes, id, dispatched)?;
            }
            match id {
                Some(id) if dispatched => Session::resume(&spec, &id),
                _ => Session::start(&spec),
            }
            .map_err(|error| start_error(&error))
        })
        .await
        .map_err(|_| protocol_error("session-start-stopped"))?
    }

    /// Moves `spec` into a sandbox of its own on `sandboxes`' provider, session `id` carried
    /// between sandboxes in an archive in `sandboxes.sessions`, restored from it when `resuming`.
    /// Blocks while the provider starts.
    fn place(
        &self,
        spec: &mut RunSpec,
        sandboxes: &Sandboxes,
        id: &str,
        resuming: bool,
    ) -> Result<(), ProviderError> {
        let image = (sandboxes.image.clone()).ok_or_else(|| protocol_error("sandbox-no-image"))?;
        let provider = self.provider(sandboxes)?;
        std::fs::create_dir_all(&sandboxes.sessions).map_err(|_| rejected())?;
        let archive = sandboxes.sessions.join(format!("{id}.tar.gz"));
        spec.placement = Placement::Provider(ProviderPlacement {
            provider,
            image,
            labels: BTreeMap::from([("product".to_owned(), "prompting-time".to_owned())]),
            // The TDD's assumed size for a task's sandbox.
            cpu: "2".into(),
            memory: "4Gi".into(),
            read_only: Vec::new(),
            mounts: Vec::new(),
            outputs: Vec::new(),
            from_snapshot: None,
            environment: None,
            setup_timeout: DEFAULT_SETUP_TIMEOUT,
            start_in: None,
            session: Some(SessionCarry {
                restore: (resuming && archive.exists()).then(|| archive.clone()),
                save: archive,
                outputs: None,
            }),
            idle: sandboxes.idle,
        });
        spec.login = Login::Secret;
        // The image's PATH applies there.
        spec.additions.env.remove("PATH");
        spec.timeout = SANDBOX_TURN_LIMIT;
        Ok(())
    }

    /// The provider making the sandboxes, started when none runs. `Provider::spawn` passes on
    /// this process's environment, so `env` takes out the variables withheld from providers, and
    /// the Forge key goes in alone.
    fn provider(&self, sandboxes: &Sandboxes) -> Result<Arc<Provider>, ProviderError> {
        let mut provider = self.inner.provider.lock().unwrap();
        if let Some(running) = provider.as_ref().filter(|running| !running.is_closed()) {
            return Ok(Arc::clone(running));
        }
        let program =
            (sandboxes.provider.as_ref()).ok_or_else(|| protocol_error("sandbox-no-provider"))?;
        let key =
            (sandboxes.forge_key.clone()).ok_or_else(|| protocol_error("sandbox-no-forge-key"))?;
        let mut command = vec!["/usr/bin/env".to_owned()];
        for name in withheld() {
            command.extend(["-u".to_owned(), name.to_owned()]);
        }
        command.extend(program.iter().cloned());
        let started = Provider::spawn(
            &command,
            &json!({}),
            &[(crate::forge_key::VARIABLE.to_owned(), key)],
        )
        .map_err(|_| protocol_error("sandbox-provider-failed"))?;
        Ok(Arc::clone(provider.insert(Arc::new(started))))
    }

    /// The binding's eevee session, opened again under its id when a stop ended it.
    async fn session_of(&self, binding: &Binding) -> Result<Arc<Session>, ProviderError> {
        if let Some(session) = binding.session.lock().unwrap().clone() {
            return Ok(session);
        }
        let session = Arc::new(
            self.open(
                binding.workspace.clone(),
                Some(binding.native_id.clone()),
                binding.dispatched.load(Ordering::Acquire),
            )
            .await?,
        );
        *binding.session.lock().unwrap() = Some(Arc::clone(&session));
        Ok(session)
    }

    fn binding(&self, session: &ProviderSession) -> Result<Arc<Binding>, ProviderError> {
        if session.provider != ProviderId::Claude
            || session.native_group_id.is_some()
            || self.inner.stopped.load(Ordering::Acquire)
        {
            return Err(rejected());
        }
        self.inner
            .sessions
            .lock()
            .unwrap()
            .get(&session.native_id)
            .cloned()
            .ok_or_else(rejected)
    }

    fn active(&self, session: &ProviderSession) -> Result<Arc<Active>, ProviderError> {
        let active = self
            .binding(session)?
            .active
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(rejected)?;
        if !active.running() {
            return Err(rejected());
        }
        Ok(active)
    }

    fn bindings(&self) -> Vec<Arc<Binding>> {
        self.inner
            .sessions
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect()
    }
}

/// Clears a binding's `starting` mark however the start ends. A start whose future is dropped
/// before eevee answered stops the session, so Claude, still starting, gets no message.
struct Starting {
    binding: Arc<Binding>,
    answered: bool,
}

impl Drop for Starting {
    fn drop(&mut self) {
        if !self.answered {
            self.binding.halt_soon();
        }
        self.binding.starting.store(false, Ordering::Release);
    }
}

#[async_trait]
impl ProviderAdapter for EeveeClaudeAdapter {
    fn id(&self) -> ProviderId {
        ProviderId::Claude
    }

    fn capabilities(&self) -> ProviderCapabilities {
        [
            ProviderCapability::Streaming,
            ProviderCapability::DeferredApproval,
            ProviderCapability::Interruption,
            ProviderCapability::Resume,
            ProviderCapability::ChildAgents,
        ]
        .into()
    }

    /// The native adapter's check (version and login), with eevee's own version floor. In
    /// sandboxes no `claude` runs here: the instance's routing knows whether a login is saved
    /// (`PromptingTime::set_login_failed`), and a turn says why its sandbox can't start.
    async fn health(&self) -> Result<ProviderHealth, ProviderError> {
        if self.inner.sandboxes.is_some() {
            return Ok(ProviderHealth::Healthy {
                version: "sandboxed".into(),
            });
        }
        let health = ClaudeAdapter::new(self.inner.binary.clone())
            .health()
            .await?;
        Ok(match health {
            ProviderHealth::Healthy { version }
                if !at_least(&version, Cli::Claude.minimum_version()) =>
            {
                ProviderHealth::Unavailable {
                    category: EEVEE_VERSION_CATEGORY.into(),
                }
            }
            health => health,
        })
    }

    async fn start_session(&self, request: StartSession) -> Result<ProviderSession, ProviderError> {
        self.bind(None, request.conversation_id, request.working_directory)
            .await
    }

    async fn resume_session(
        &self,
        native_id: &str,
        request: ResumeSession,
    ) -> Result<ProviderSession, ProviderError> {
        self.bind(
            Some(native_id.to_owned()),
            request.conversation_id,
            request.working_directory,
        )
        .await
    }

    async fn start_turn(
        &self,
        session: &ProviderSession,
        request: TurnRequest,
    ) -> Result<ProviderTurn, ProviderError> {
        request
            .context_budget
            .validate()
            .map_err(|_| unsupported_context_budget())?;
        request
            .thinking
            .preference
            .validate()
            .map_err(|_| unsupported_thinking())?;
        let auto = match (
            &request.thinking.preference,
            &request.thinking.requested_effort,
        ) {
            (ThinkingPreference::ProviderDefault, None) => false,
            (ThinkingPreference::Manual { level }, Some(requested)) if level == requested => false,
            (ThinkingPreference::Auto, Some(_)) => true,
            _ => return Err(unsupported_thinking()),
        };
        let options = TurnOptions {
            effort: request
                .thinking
                .requested_effort
                .as_deref()
                .map(effort)
                .transpose()?,
            context_budget: request.context_budget.requested_tokens(),
        };
        // The line eevee writes Claude, as the native adapter bounds it.
        let line = json!({"type":"user", "message":{"role":"user", "content":request.prompt},
            "parent_tool_use_id":null, "session_id":session.native_id});
        if serde_json::to_vec(&line).map_err(|_| rejected())?.len() > MAX_LINE_BYTES {
            return Err(rejected());
        }
        let binding = self.binding(session)?;
        if binding
            .active
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|active| active.running())
            || binding.starting.swap(true, Ordering::AcqRel)
        {
            return Err(rejected());
        }
        let mut starting = Starting {
            binding: Arc::clone(&binding),
            answered: true,
        };
        let previous = binding.active.lock().unwrap().take();
        if let Some(previous) = previous {
            previous.stop().await;
        }
        let eevee_session = self.session_of(&binding).await?;
        let prompt = request.prompt;
        let sent = Arc::clone(&binding);
        // From here a dropped future stops the session (`Starting`), which ends the start
        // before Claude has the message, or kills Claude once it has.
        starting.answered = false;
        let started = tokio::task::spawn_blocking(move || {
            let turn = match eevee_session.turn_with(&prompt, &options) {
                // Auto shows the effort Claude applies, capped or not: ask once more with it.
                Err(error) if error.kind == Kind::Refused && auto => {
                    let applied = eevee_session
                        .claude_settings()
                        .map(|applied| applied.effort);
                    let requested = options.effort.map(effort_name);
                    match applied {
                        Some(applied) if applied.as_deref() != requested => {
                            let retry = TurnOptions {
                                effort: applied.as_deref().map(effort).transpose()?,
                                ..options
                            };
                            eevee_session
                                .turn_with(&prompt, &retry)
                                .map_err(|error| turn_error(&error, retry))
                        }
                        _ => Err(turn_error(&error, options)),
                    }
                }
                result => result.map_err(|error| turn_error(&error, options)),
            }?;
            // Claude has the message: from now on the session is opened again by resuming it.
            sent.dispatched.store(true, Ordering::Release);
            Ok::<_, ProviderError>((turn, thinking(&eevee_session)))
        });
        // Returning unanswered stops the session (`Starting`), killing the Claude that is late.
        let started = timeout(self.start_timeout, started)
            .await
            .map_err(|_| protocol_error("initialize-timeout"))?;
        starting.answered = true;
        let (turn, thinking) = started.map_err(|_| protocol_error("start-worker-stopped"))??;
        let generation = Uuid::now_v7().to_string();
        let (events, receiver) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        let (commands, inbox) = std_mpsc::channel();
        let (terminal_sender, terminal) = watch::channel(None);
        let stop = Arc::new(AtomicBool::new(false));
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let pump = Pump {
            turn,
            inbox,
            events,
            terminal: terminal_sender,
            stop: Arc::clone(&stop),
            pending: Arc::clone(&pending),
            mapper: Mapper::new(generation.clone(), session.native_id.clone()),
            binding: Arc::downgrade(&binding),
            failed: false,
        };
        let active = Arc::new(Active {
            binding: Arc::downgrade(&binding),
            generation,
            commands,
            stop,
            terminal,
            pending,
            interrupt_sent: AtomicBool::new(false),
            worker: AsyncMutex::new(Some(tokio::task::spawn_blocking(move || pump.run()))),
        });
        *binding.active.lock().unwrap() = Some(Arc::clone(&active));
        if self.inner.stopped.load(Ordering::Acquire) {
            active.stop().await;
        }
        let turn = ProviderTurn::new(receiver, TurnOwner(active));
        Ok(match thinking {
            Some(thinking) => turn.with_thinking(thinking),
            None => turn,
        })
    }

    /// Steering stays refused, as with the native adapter (Prompting Time's rule for Claude).
    async fn steer(&self, _: &ProviderSession, _: &str, _: &str) -> Result<(), ProviderError> {
        Err(rejected())
    }

    async fn respond(
        &self,
        session: &ProviderSession,
        request_id: &str,
        response: ApprovalResponse,
    ) -> Result<(), ProviderError> {
        let active = self.active(session)?;
        let (eevee_id, answer) = {
            let mut pending = active.pending.lock().unwrap();
            let waiting = pending.get(request_id).ok_or_else(rejected)?;
            let answer = answer(waiting, response)?;
            let eevee_id = waiting.eevee_id.clone();
            // Reserved before it is sent: a second answer is refused, whatever happens to this.
            pending.remove(request_id);
            (eevee_id, answer)
        };
        let (reply, replied) = oneshot::channel();
        active
            .commands
            .send(Command::Respond {
                request_id: eevee_id,
                answer,
                reply,
            })
            .map_err(|_| rejected())?;
        match replied.await {
            Ok(true) => Ok(()),
            Ok(false) => Err(rejected()),
            // The turn ended before its thread read the answer, which may have reached it.
            Err(_) => Err(ProviderError::StreamClosed),
        }
    }

    async fn interrupt(
        &self,
        session: &ProviderSession,
        active_turn: &str,
    ) -> Result<(), ProviderError> {
        let active = self.active(session)?;
        if active.generation != active_turn || active.interrupt_sent.swap(true, Ordering::AcqRel) {
            return Err(rejected());
        }
        active
            .commands
            .send(Command::Interrupt)
            .map_err(|_| rejected())?;
        let mut terminal = active.terminal.clone();
        let result = timeout(INTERRUPT_TIMEOUT, async {
            loop {
                if let Some(result) = terminal.borrow_and_update().clone() {
                    return result;
                }
                if terminal.changed().await.is_err() {
                    return Err(protocol_error("interrupt-owner-stopped"));
                }
            }
        })
        .await
        .unwrap_or_else(|_| Err(protocol_error("interrupt-terminal-timeout")));
        active.stop().await;
        result
    }

    /// Stops every session, a turn still starting included, and waits for each turn's thread.
    async fn shutdown(&self) -> Result<(), ProviderError> {
        self.inner.stopped.store(true, Ordering::Release);
        let bindings = self.bindings();
        for binding in &bindings {
            if let Some(active) = binding.active.lock().unwrap().as_ref() {
                active.stop.store(true, Ordering::Release);
            }
        }
        for binding in bindings {
            binding.halt().await;
            let active = binding.active.lock().unwrap().clone();
            if let Some(active) = active {
                active.stop().await;
            }
        }
        Ok(())
    }

    fn force_shutdown(&self) {
        self.inner.stopped.store(true, Ordering::Release);
        for binding in self.bindings() {
            if let Some(active) = binding.active.lock().unwrap().as_ref() {
                active.stop.store(true, Ordering::Release);
            }
            binding.halt_soon();
        }
    }
}

/// What `health` reports for a Claude older than eevee runs
/// (`eevee::registry::Cli::minimum_version`).
pub const EEVEE_VERSION_CATEGORY: &str = "claude-older-than-eevee-runs";

/// Whether the dotted version `version` is at least `minimum`, part by part.
fn at_least(version: &str, minimum: &str) -> bool {
    let parts = |text: &str| -> Option<Vec<u64>> {
        text.split('.').map(|part| part.parse().ok()).collect()
    };
    match (parts(version), parts(minimum)) {
        (Some(version), Some(minimum)) => version >= minimum,
        _ => false,
    }
}

fn claude_session(native_id: String) -> ProviderSession {
    ProviderSession {
        provider: ProviderId::Claude,
        native_id,
        native_group_id: None,
    }
}

/// eevee's effort for a level Prompting Time names; Claude takes no `minimal`.
fn effort(level: &str) -> Result<Effort, ProviderError> {
    Ok(match level {
        "low" => Effort::Low,
        "medium" => Effort::Medium,
        "high" => Effort::High,
        "xhigh" => Effort::XHigh,
        "max" => Effort::Max,
        _ => return Err(unsupported_thinking()),
    })
}

fn effort_name(effort: Effort) -> &'static str {
    match effort {
        Effort::Minimal => "minimal",
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::XHigh => "xhigh",
        Effort::Max => "max",
    }
}

/// The model and effort Claude applied to the turn just started, when its settings said.
fn thinking(session: &Session) -> Option<ThinkingConfiguration> {
    let applied = session.claude_settings()?;
    let configuration = ThinkingConfiguration {
        model: applied.model,
        supported_efforts: applied.supported_efforts,
        configured_effort: applied.effort,
    };
    configuration.validate().ok().map(|()| configuration)
}

/// An error opening a session, before any turn: nothing was sent to Claude.
fn start_error(error: &EeveeError) -> ProviderError {
    match error.kind {
        Kind::CliMissing => ProviderError::NotDispatched {
            category: ProviderErrorCategory::NotInstalled,
        },
        Kind::Sandbox(_) => protocol_error("sandbox-refused"),
        _ => rejected(),
    }
}

/// An eevee error the turn can't say better: a sandbox's provider's as the chat shows it.
fn eevee_error(kind: Kind) -> ProviderError {
    match kind {
        Kind::Sandbox(_) => protocol_error("sandbox-refused"),
        kind => protocol_error(&format!("eevee-{kind}")),
    }
}

/// An error starting a turn. Only what eevee refuses before the turn's message, or a Claude
/// missing or too old, is `NotDispatched`; anything else may have reached Claude.
fn turn_error(error: &EeveeError, options: TurnOptions) -> ProviderError {
    match error.kind {
        Kind::Refused
            if options.context_budget.is_some() && error.message.contains("context budget") =>
        {
            unsupported_context_budget()
        }
        Kind::Refused if options.effort.is_some() && error.message.contains("effort") => {
            unsupported_thinking()
        }
        Kind::Refused => rejected(),
        Kind::CliMissing => ProviderError::NotDispatched {
            category: ProviderErrorCategory::NotInstalled,
        },
        Kind::CliVersion => rejected(),
        // What Claude says on stderr when it has no such session, as the native adapter reads it.
        _ if [
            "no conversation found",
            "no session found",
            "session not found",
        ]
        .iter()
        .any(|missing| error.message.to_lowercase().contains(missing)) =>
        {
            protocol_error("native-session-missing-start-new-conversation")
        }
        kind => eevee_error(kind),
    }
}

/// The answer eevee takes for the runtime's `response` to `waiting`.
fn answer(waiting: &Pending, response: ApprovalResponse) -> Result<Answer, ProviderError> {
    let Some(questions) = &waiting.questions else {
        return match response {
            ApprovalResponse::Approved => Ok(Answer::Option("allow".into())),
            ApprovalResponse::Denied => Ok(Answer::Option("deny".into())),
            _ => Err(rejected()),
        };
    };
    let answers = match response {
        ApprovalResponse::Denied => return Ok(Answer::Cancel),
        ApprovalResponse::Answers(answers) => answers,
        ApprovalResponse::Answer(answer) if questions.len() == 1 => {
            BTreeMap::from([(questions[0].0.clone(), vec![answer])])
        }
        _ => return Err(rejected()),
    };
    if answers.len() != questions.len() {
        return Err(rejected());
    }
    let mut native = BTreeMap::new();
    for (id, text) in questions {
        match answers.get(id).map(Vec::as_slice) {
            Some([answer]) if !answer.trim().is_empty() => {
                native.insert(text.clone(), vec![answer.clone()]);
            }
            _ => return Err(rejected()),
        }
    }
    Ok(Answer::Answers(native))
}

/// A turn's thread: reads eevee's events into the runtime's, and carries out answers,
/// interrupts, and a stop.
struct Pump {
    turn: Turn,
    inbox: std_mpsc::Receiver<Command>,
    events: mpsc::Sender<Result<ProviderEvent, ProviderError>>,
    terminal: watch::Sender<Option<Result<(), ProviderError>>>,
    stop: Arc<AtomicBool>,
    pending: Arc<Mutex<HashMap<String, Pending>>>,
    mapper: Mapper,
    binding: Weak<Binding>,
    /// Set once the turn failed on something Claude said: its Claude was stopped, and the
    /// rest of its events go nowhere.
    failed: bool,
}

impl Pump {
    fn run(mut self) {
        let mut interrupted = false;
        let mut ended = false;
        while !ended {
            while let Ok(command) = self.inbox.try_recv() {
                match command {
                    Command::Respond {
                        request_id,
                        answer,
                        reply,
                    } => {
                        let _ = reply.send(self.turn.respond(&request_id, answer).is_ok());
                    }
                    Command::Interrupt => {
                        interrupted = true;
                        let _ = self.turn.interrupt();
                    }
                }
            }
            let stopping = self.stop.load(Ordering::Acquire);
            if stopping && !interrupted {
                interrupted = true;
                let _ = self.turn.interrupt();
            }
            let event = match self.turn.events().recv_timeout(POLL) {
                Ok(event) => event,
                Err(std_mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
            };
            let ending = matches!(event, Event::TurnEnded { .. });
            if self.failed {
                ended = ending;
                if ending {
                    let _ = self.turn.wait();
                }
                continue;
            }
            let mut mapped = match self.mapper.map(event, None) {
                Ok(events) => events.into_iter().map(Ok).collect::<Vec<_>>(),
                // As the native adapter fails a turn on a stream it can't read: the turn ends
                // with the error, its Claude stopped.
                Err(error) => {
                    self.failed = true;
                    self.terminal.send_replace(Some(Err(error.clone())));
                    self.send(Err(error));
                    if let Some(binding) = self.binding.upgrade() {
                        binding.halt_blocking();
                    }
                    continue;
                }
            };
            if ending {
                ended = true;
                let result = match self.turn.wait() {
                    Ok(EndReason::Completed) => Ok(ProviderEvent::TurnCompleted),
                    Ok(EndReason::Interrupted) => Ok(ProviderEvent::Interrupted),
                    Ok(EndReason::Failed) => Err(protocol_error("result-failed-or-deferred")),
                    Err(error) => Err(match error.kind {
                        Kind::Cancelled => ProviderError::StreamClosed,
                        kind => eevee_error(kind),
                    }),
                };
                // A stop ends the turn as the native adapter's does: its stream closed.
                let result = if stopping && result.is_ok() {
                    Err(ProviderError::StreamClosed)
                } else {
                    result
                };
                self.terminal
                    .send_replace(Some(result.as_ref().map(|_| ()).map_err(Clone::clone)));
                mapped.push(result);
            }
            for (pending, event) in self.mapper.pending.drain(..) {
                self.pending.lock().unwrap().insert(pending, event);
            }
            for event in mapped {
                self.send(event);
            }
        }
        if !ended && !self.failed {
            let error = ProviderError::StreamClosed;
            self.terminal.send_replace(Some(Err(error.clone())));
            self.send(Err(error));
        }
        self.pending.lock().unwrap().clear();
    }

    /// Sends `event` unless the turn is stopped or nobody reads it: a slow reader can't hold
    /// up a stop.
    fn send(&self, mut event: Result<ProviderEvent, ProviderError>) {
        loop {
            match self.events.try_send(event) {
                Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => return,
                Err(mpsc::error::TrySendError::Full(back)) => {
                    if self.stop.load(Ordering::Acquire) {
                        return;
                    }
                    event = back;
                    std::thread::sleep(POLL);
                }
            }
        }
    }
}

/// A tool call as the bridge has reported it so far.
struct Tool {
    operation: ToolOperation,
    completed: bool,
}

/// eevee's events read into the runtime's, as `claude/protocol.rs` reads Claude's lines.
struct Mapper {
    generation: String,
    session: String,
    started: bool,
    /// Each message's text the runtime has had so far, and their bytes together.
    texts: HashMap<String, String>,
    text_bytes: usize,
    tools: HashMap<String, Tool>,
    /// The sub-agent call each sub-agent call was made in, None for the session's own.
    agent_parent: HashMap<String, Option<String>>,
    /// Claude's task id for each sub-agent call.
    tasks: HashMap<String, String>,
    /// Requests the turn's thread files for the adapter's `respond`.
    pending: Vec<(String, Pending)>,
}

impl Mapper {
    fn new(generation: String, session: String) -> Self {
        Self {
            generation,
            session,
            started: false,
            texts: HashMap::new(),
            text_bytes: 0,
            tools: HashMap::new(),
            agent_parent: HashMap::new(),
            tasks: HashMap::new(),
            pending: Vec::new(),
        }
    }

    /// `event`'s events for the runtime; `owner` is the sub-agent call it came from. Fails, as
    /// the native adapter does, on a message's text that contradicts what was streamed, and
    /// past the native adapter's bounds on a turn's ids and text.
    fn map(
        &mut self,
        event: Event,
        owner: Option<&str>,
    ) -> Result<Vec<ProviderEvent>, ProviderError> {
        let mut events = Vec::new();
        match event {
            Event::TurnStarted { .. } if !self.started => {
                self.started = true;
                events.push(ProviderEvent::TurnStarted {
                    native_turn_id: self.generation.clone(),
                });
            }
            // A sub-agent's text isn't the chat's, as the native adapter leaves it out.
            Event::MessageDelta { message_id, text } if owner.is_none() => {
                self.text(&message_id, &text)?;
                events.push(ProviderEvent::AssistantMessageDelta {
                    native_item_id: message_id,
                    content: text,
                });
            }
            Event::Message { message_id, text } if owner.is_none() => {
                let sent = self.texts.get(&message_id).map_or("", String::as_str);
                let rest = text
                    .strip_prefix(sent)
                    .ok_or_else(|| protocol_error("unmapped-streamed-text-frame"))?
                    .to_owned();
                if !rest.is_empty() {
                    self.text(&message_id, &rest)?;
                    events.push(ProviderEvent::AssistantMessageDelta {
                        native_item_id: message_id,
                        content: rest,
                    });
                }
            }
            Event::ToolStep {
                step_id,
                status,
                files_changed,
                call: Some(call),
                ..
            } => self.tool(
                &mut events,
                step_id,
                call,
                status,
                !files_changed.is_empty(),
                owner,
            )?,
            Event::SubAgent {
                agent_id,
                status,
                call: Some(call),
                ..
            } => {
                self.agent_parent
                    .entry(agent_id.clone())
                    .or_insert_with(|| owner.map(str::to_owned));
                self.tool(&mut events, agent_id, call, status, false, owner)?;
            }
            Event::SubAgentEvent { agent_id, event } => {
                return self.map(*event, Some(&agent_id));
            }
            Event::Raw { value, .. } => self.raw(&mut events, &value, owner)?,
            Event::Status { text } if owner.is_none() && text == "compacting" => {
                events.push(self.compaction(CompactionPhase::Started));
            }
            Event::Compacted {
                native_id,
                boundary_id: Some(boundary_id),
                ..
            } if owner.is_none() => {
                let mut event = self.compaction(CompactionPhase::Completed { boundary_id });
                if let (Some(native_id), ProviderEvent::Compaction { observation }) =
                    (native_id, &mut event)
                {
                    observation.native_session_id = native_id;
                }
                events.push(event);
            }
            Event::ApprovalRequested {
                request_id,
                operation,
                scope,
                details,
                ..
            } => {
                let id = format!("{}:{request_id}", self.generation);
                self.pending.push((
                    id.clone(),
                    Pending {
                        eevee_id: request_id,
                        questions: None,
                    },
                ));
                events.push(ProviderEvent::ApprovalRequested {
                    request_id: id,
                    operation: operation.unwrap_or_else(|| "Tool".into()),
                    scope: scope.unwrap_or_else(|| WORKSPACE_SCOPE.into()),
                    details: serde_json::from_value::<ApprovalRequestDetails>(details).ok(),
                });
            }
            Event::QuestionAsked {
                request_id,
                questions,
            } => {
                let id = format!("{}:{request_id}", self.generation);
                let questions: Vec<UserInputQuestion> = questions
                    .into_iter()
                    .enumerate()
                    .map(|(index, question)| UserInputQuestion {
                        id: format!("{id}:{index}"),
                        header: "Question".into(),
                        question: question.question,
                        options: (!question.options.is_empty()).then(|| {
                            question
                                .options
                                .into_iter()
                                .map(|option| UserInputOption {
                                    label: option.label,
                                    description: String::new(),
                                })
                                .collect()
                        }),
                        is_other: true,
                        is_secret: false,
                    })
                    .collect();
                self.pending.push((
                    id.clone(),
                    Pending {
                        eevee_id: request_id,
                        questions: Some(
                            questions
                                .iter()
                                .map(|question| (question.id.clone(), question.question.clone()))
                                .collect(),
                        ),
                    },
                ));
                events.push(ProviderEvent::UserInputRequested {
                    request_id: id,
                    questions,
                    auto_resolution_ms: None,
                });
            }
            // The turn's end is read from `Turn::wait`, by the turn's thread.
            _ => {}
        }
        Ok(events)
    }

    /// A tool call `call`, the step or sub-agent `id`, as the native adapter reports one.
    fn tool(
        &mut self,
        events: &mut Vec<ProviderEvent>,
        id: String,
        call: ToolCall,
        status: StepStatus,
        changed_files: bool,
        owner: Option<&str>,
    ) -> Result<(), ProviderError> {
        if !self.tools.contains_key(&id) && self.tools.len() >= MAX_IDENTITIES {
            return Err(protocol_error("tool-capacity-or-cycle"));
        }
        let name = call.name.as_str();
        let started = operations::input(name, &call.input);
        let done = matches!(status, StepStatus::Completed | StepStatus::Failed);
        let operation = if done {
            let mut result = operations::result(
                name,
                &json!({"is_error": status == StepStatus::Failed, "content": call.output}),
            );
            result.title = started.title.clone();
            started.merge(result)
        } else {
            started
        };
        // As the native adapter reads a result: a file tool that succeeded changed its file;
        // any other finished call may have changed something.
        let mutation = if !done {
            MutationState::NoneObserved
        } else if changed_files {
            MutationState::Observed
        } else {
            MutationState::Unknown
        };
        let tool = self.tools.entry(id.clone()).or_insert(Tool {
            operation: operation.clone(),
            completed: false,
        });
        if done && !tool.completed {
            events.push(ProviderEvent::MutationEvidence { mutation });
        }
        tool.completed |= done;
        tool.operation = operation.clone();
        events.push(ProviderEvent::NativeItemActivity {
            native_item_id: id,
            native_turn_id: None,
            native_agent_id: owner.and_then(|call| self.tasks.get(call).cloned()),
            description: operation.title.clone(),
            operation: Some(operation),
            mutation,
        });
        Ok(())
    }

    /// Notes `text` more of message `id`'s, within the native adapter's bounds.
    fn text(&mut self, id: &str, text: &str) -> Result<(), ProviderError> {
        if !self.texts.contains_key(id) && self.texts.len() >= MAX_IDENTITIES {
            return Err(protocol_error("text-identity-capacity"));
        }
        self.text_bytes += text.len();
        if self.text_bytes > MAX_TEXT_BYTES {
            return Err(protocol_error("text-capacity"));
        }
        self.texts.entry(id.to_owned()).or_default().push_str(text);
        Ok(())
    }

    /// What eevee keeps as Claude wrote it: sub-agent tasks and compaction's other states.
    fn raw(
        &mut self,
        events: &mut Vec<ProviderEvent>,
        value: &Value,
        owner: Option<&str>,
    ) -> Result<(), ProviderError> {
        if value["type"] != "system" {
            return Ok(());
        }
        match value["subtype"].as_str() {
            Some(subtype @ ("task_started" | "task_notification")) => {
                let (Some(task), Some(call)) =
                    (value["task_id"].as_str(), value["tool_use_id"].as_str())
                else {
                    return Ok(());
                };
                let status = if subtype == "task_started" {
                    NativeAgentStatus::Running
                } else {
                    match value["status"].as_str() {
                        Some("completed") => NativeAgentStatus::Completed,
                        Some("failed") => NativeAgentStatus::Errored,
                        Some("stopped") => NativeAgentStatus::Interrupted,
                        _ => return Ok(()),
                    }
                };
                if !self.tasks.contains_key(call) && self.tasks.len() >= MAX_IDENTITIES {
                    return Err(protocol_error("task-capacity"));
                }
                self.tasks.insert(call.to_owned(), task.to_owned());
                let parent = self
                    .agent_parent
                    .get(call)
                    .cloned()
                    .flatten()
                    .and_then(|parent| self.tasks.get(&parent).cloned())
                    .unwrap_or_else(|| self.session.clone());
                let terminal = status != NativeAgentStatus::Running;
                events.push(ProviderEvent::ChildAgentActivity {
                    native_item_id: call.to_owned(),
                    parent_native_thread_id: parent,
                    child_native_thread_ids: vec![task.to_owned()],
                    child_statuses: vec![NativeChildStatus {
                        native_thread_id: task.to_owned(),
                        status,
                    }],
                    operation: "spawn".into(),
                    status: if terminal { "completed" } else { "inProgress" }.into(),
                });
            }
            Some("status") if owner.is_none() && value.get("status") == Some(&Value::Null) => {
                events.push(self.compaction(if value["compact_result"] == "failed" {
                    CompactionPhase::Failed
                } else {
                    CompactionPhase::Cleared
                }));
            }
            _ => {}
        }
        Ok(())
    }

    fn compaction(&self, phase: CompactionPhase) -> ProviderEvent {
        ProviderEvent::Compaction {
            observation: CompactionObservation {
                native_session_id: self.session.clone(),
                native_turn_id: None,
                native_agent_id: None,
                phase,
            },
        }
    }
}

fn protocol_error(category: &str) -> ProviderError {
    ProviderError::Protocol {
        category: format!("claude-{category}"),
    }
}

fn rejected() -> ProviderError {
    ProviderError::NotDispatched {
        category: ProviderErrorCategory::Rejected,
    }
}

fn unsupported_thinking() -> ProviderError {
    ProviderError::NotDispatched {
        category: ProviderErrorCategory::UnsupportedThinking,
    }
}

fn unsupported_context_budget() -> ProviderError {
    ProviderError::NotDispatched {
        category: ProviderErrorCategory::UnsupportedContextBudget,
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::time::{Duration, SystemTime};

    use super::{ClaudeAdapter, EeveeClaudeAdapter, OPERATION_TIMEOUT, remove_old_transcripts};

    /// A turn's start waits 30 s for Claude on both engines unless a test shortens it.
    #[test]
    fn a_start_waits_30_seconds_on_both_engines() {
        let binary = std::path::PathBuf::from("claude");
        assert_eq!(OPERATION_TIMEOUT, Duration::from_secs(30));
        assert_eq!(
            ClaudeAdapter::new(binary.clone()).start_timeout,
            OPERATION_TIMEOUT
        );
        let eevee = EeveeClaudeAdapter::new(binary, None, std::path::PathBuf::from("transcripts"));
        assert_eq!(eevee.start_timeout, OPERATION_TIMEOUT);
    }

    #[test]
    fn old_transcripts_go_and_recent_ones_stay() {
        let transcripts = tempfile::tempdir().unwrap();
        let week = Duration::from_secs(7 * 24 * 60 * 60);
        let set_age = |path: &std::path::Path, age| {
            File::open(path)
                .unwrap()
                .set_modified(SystemTime::now() - age)
                .unwrap();
        };
        // Folder age, then its file's: a turn appending to an old session's file keeps it.
        for (name, folder_age, file_age) in [
            ("claude-old", week * 2, week * 2),
            ("claude-recent", week / 7, week / 7),
            ("claude-used-lately", week * 2, week / 7),
        ] {
            let folder = transcripts.path().join(name);
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("stream.jsonl"), "{}").unwrap();
            set_age(&folder.join("stream.jsonl"), file_age);
            set_age(&folder, folder_age);
        }
        // An old file, not a session's folder, stays; a missing transcripts folder is no error.
        let note = transcripts.path().join("note");
        fs::write(&note, "").unwrap();
        File::options()
            .write(true)
            .open(&note)
            .unwrap()
            .set_modified(SystemTime::now() - week * 2)
            .unwrap();
        remove_old_transcripts(&transcripts.path().join("missing"), week);

        remove_old_transcripts(transcripts.path(), week);

        let mut left: Vec<_> = fs::read_dir(transcripts.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["claude-recent", "claude-used-lately", "note"]);
    }
}
