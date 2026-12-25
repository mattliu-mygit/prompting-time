//! Claude's, Devin's, and Codex's chats on eevee's `Session`: Prompting Time's provider trait,
//! with eevee speaking each CLI's protocol. One [`EeveeAdapter`] runs one CLI's chats.
//!
//! Every CLI:
//! - A session is an `eevee::session::Session` at level `ask`, started with Prompting Time's own
//!   environment (`provider_command`'s), less the variables each CLI's chats remove.
//!   `resume_session` resumes a session id, including one Prompting Time's own adapters started
//!   before eevee ran the chats.
//! - A session runs the model its `StartSession` or `ResumeSession` names, the chat's choice,
//!   else the configured one. A later `resume_session` naming another model, as the runtime's
//!   does before the turn after a new choice, opens the idle session again with it, as a
//!   restart would; a running turn keeps its model, and the turn after it takes the new one.
//! - eevee's errors: a refusal before the message, a missing CLI, or a CLI too old is
//!   `NotDispatched`; every other error is `MayHaveDispatched`, so the runtime never retries it.
//! - eevee's blocking `Turn` runs on a blocking thread of its own, which forwards its events
//!   and takes answers and interrupts through a channel, since a `Turn` can't be shared.
//! - A stop (the turn's owner dropped or shut down, a cancelled start, an interrupt the CLI
//!   doesn't honor in time, the adapter's shutdown) stops Claude's or Devin's eevee session,
//!   which kills the CLI at once; the next turn opens the session again under its id. A Codex
//!   turn's stop interrupts the turn, and its thread stays on the app-server.
//! - Claude's and Devin's steering stays refused (Prompting Time's rule for both); Codex's is
//!   Codex's own `turn/steer`.
//!
//! Claude:
//! - `settings: none`, partial messages, and Claude's settings reported each turn. `settings:
//!   none` starts Claude with `--setting-sources=`, `--strict-mcp-config`, and an empty
//!   `--mcp-config`, so it loads none of the user's settings files, hooks, plugins, or MCP
//!   servers. A turn reports the model and effort Claude applied. `start_session` takes the id
//!   eevee chose.
//! - A turn's `TurnRequest` becomes eevee's `TurnOptions` (effort, context budget). eevee
//!   refuses an effort Claude doesn't apply before the turn's message; on Auto the bridge asks
//!   again once with the effort Claude reported, so Auto still shows a capped effort.
//! - A turn's start waits 30 s for Claude (`CLAUDE_START_TIMEOUT`), Auto's second start
//!   included: past it the start fails `claude-initialize-timeout` and the session stops,
//!   killing Claude. eevee's own wait for each answer (180 s) is for the user's MCP servers,
//!   which `settings: none` doesn't load. A stopped session's next turn resumes it once a
//!   message reached Claude.
//! - On the cloud instance ([`EeveeAdapter::in_sandboxes`]) each session, Claude's or Codex's,
//!   runs in a sandbox of its own that eevee's provider makes ([`Sandboxes`]), never as a
//!   process of the instance: the CLI signs in there from the Forge secret eevee names for it
//!   (`CLAUDE_CODE_OAUTH_TOKEN`, `CODEX_AUTH_JSON`), which the provider resolves, with
//!   `settings: none` and nothing of the instance's environment but Claude's
//!   `CLAUDE_CODE_ENTRYPOINT`, and the session's archive is kept here while its sandbox is gone.
//!   eevee keeps the sandbox across turns and deletes it after `Sandboxes::idle` between turns,
//!   saving the session; the next turn resumes it in a new sandbox. A stop saves and deletes it
//!   too. A chat on a repo starts from the repo's dependency store, in its checkout, carries
//!   its commits and edits across a pause with the session, and pushes with the Forge secret
//!   `GH_TOKEN`, which its sandbox gets by name (`repo.rs`). Devin's chats don't run there: eevee runs Devin's sessions on a provider only at
//!   `auto` and `full`, not at `ask`.
//!
//! Devin (`acp.rs` reads its events):
//! - `settings: user`, the user's own Devin config, rules, and MCP servers, and the command line
//!   `devin acp [--model=<name>]`. `start_session` creates the session, which Devin keeps
//!   (`keep_session`); the first turn runs on that `devin acp`.
//! - One `devin acp` per turn: each turn ends by stopping the session, and the next opens it
//!   again by loading it (`Session::resume`). `--model` sets only a new session's model: eevee
//!   switches a loaded session to the session's model only when Devin offers that exact name
//!   and the session runs another, else the session keeps its own. A turn's start (opening the session and sending
//!   the message) waits 60 s; past it the start fails `devin-setup-timeout`. The model and
//!   thought level a turn reports are Devin's session's, read from the session's transcript.
//! - Only Auto and Provider default thinking are taken, neither changing anything, and a
//!   context budget is accepted but not sent.
//!
//! Codex (`codex.rs` reads its events, with `codex_lines.rs`):
//! - One `codex app-server` for all of Codex's chats: eevee's [`CodexServer`], started with the
//!   adapter, each chat's session a thread on it, at level `auto` (`approvalPolicy:
//!   on-request`, `sandbox: workspace-write`), with the user's own Codex config (`settings:
//!   user`) and Prompting Time's environment, and the configured model as `-c model=`, which
//!   every thread on it runs: a chat's chosen model applies only in a sandbox. eevee
//!   says the workspace sandbox's network access on the command line; the bridge says Codex's
//!   default, off.
//! - A turn's model and effort: the thread's model, its efforts and default from `model/list`,
//!   and Codex's configured effort (`config/read`) for Provider default; every turn sends its
//!   effort, which eevee checks against `model/list` once more. A context budget is taken only
//!   on Codex 0.153.4, the version it was checked on; changing it reopens the thread with it.
//! - In a sandbox each session runs its own app-server there, as eevee shares none on a
//!   provider: a turn's model and effort come from that app-server's `model/list`
//!   (`Session::codex_models`), which resumes a paused session, so it waits as long as a
//!   session's setup does. Its Codex runs with `settings: none`, so Provider default is the
//!   model's default effort, which the turn sends too, as eevee refuses a turn naming no effort
//!   after one that named one. It takes no context budget.
//! - A turn's start, a steer, and an interrupt each wait 30 s for the app-server.
//!
//! Where this differs from Prompting Time's own adapters, which ran the chats before eevee, is
//! written in the chats-on-eevee design (`docs/superpowers/specs/2026-12-19-chats-on-eevee-design.md`).

mod acp;
mod claude_operations;
mod codex;
mod codex_lines;
mod codex_operations;
mod health;
mod repo;

pub use repo::{
    Builder, CREDENTIAL_HELPER, EnvironmentProposal, FileCopy, KeyChange, MacSecret, NotBuilt,
    ProposalImages, Repos, Synced, TASK_FOLDER,
};

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc as std_mpsc};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use eevee::error::{Error as EeveeError, Kind};
use eevee::events::{EndReason, Event, StepStatus, ToolCall};
use eevee::registry::Cli;
use eevee::session::{Answer, CodexServer, Session, Turn, TurnOptions};
use eevee::spec::{
    Additions, Agent, ClaudeOptions, CodexOptions, DEFAULT_SETUP_TIMEOUT, DevinOptions, Effort,
    Level, Login, Placement, Profile, ProviderPlacement, RunSpec, SessionCarry, Settings,
};
use eevee_sandbox::client::Provider;
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use uuid::Uuid;

use self::codex_lines::budget_supported;
use super::{
    ApprovalRequestDetails, ApprovalResponse, NativeAgentStatus, NativeChildStatus,
    ProviderAdapter, ProviderCapabilities, ProviderCapability, ProviderError,
    ProviderErrorCategory, ProviderEvent, ProviderHealth, ProviderId, ProviderSession,
    ProviderTurn, ProviderTurnOwner, ResumeSession, StartSession, TurnRequest, UserInputOption,
    UserInputQuestion, child_path, withheld,
};
use crate::context_compaction::{CompactionObservation, CompactionPhase};
use crate::context_usage::ContextReport;
use crate::domain::{ConversationId, MutationState, RemoteRepo};
use crate::thinking::{ThinkingConfiguration, ThinkingPreference};
use crate::tool_operation::ToolOperation;

const MAX_SESSION_BINDINGS: usize = 4096;
/// How many events a turn holds for the runtime before the CLI's next waits.
const EVENT_CHANNEL_CAPACITY: usize = 256;
/// The longest line the bridge writes to a CLI: an answer to a request.
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
/// How long a Claude turn's start waits for Claude to initialize, report its settings, and take
/// the message.
const CLAUDE_START_TIMEOUT: Duration = Duration::from_secs(30);
/// How many messages, tools, and tasks one Claude turn may name, and how much text it may stream.
const MAX_IDENTITIES: usize = 1024;
const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;
/// How long a Codex turn's start, steer, and interrupt each wait for the app-server.
const CODEX_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long Claude's interrupt waits for the turn's end.
const CLAUDE_INTERRUPT_TIMEOUT: Duration = Duration::from_secs(5);
/// How often a turn's thread checks for answers, interrupts, and a stop between eevee's events.
const POLL: Duration = Duration::from_millis(20);
/// Where a request's scope is when Claude names no file.
const WORKSPACE_SCOPE: &str = "Current Claude session workspace";

/// How long a turn may run in a sandbox. eevee refuses a turn without a deadline there, as its
/// sandbox must end within the provider's longest lifetime (30 days on CoreWeave); on this machine
/// a chat's turn has none. Raise it if a cloud turn ever needs longer.
const SANDBOX_TURN_LIMIT: Duration = Duration::from_secs(6 * 60 * 60);

/// Where a cloud instance's Claude and Codex chats run: each chat's session in a sandbox of its
/// own, which eevee's provider makes from `image`.
#[derive(Clone)]
pub struct Sandboxes {
    /// The provider's command (eevee adds `serve`), such as eevee's CoreWeave provider's; None
    /// when it isn't installed.
    pub provider: Option<Vec<String>>,
    /// The instance's own Forge key, which the provider gets as `WANDB_API_KEY`: the variables
    /// withheld from providers (`withhold_from_providers`) stay out of the provider, and the
    /// sandboxes get only the Forge secrets eevee names: the CLI's login, and `GH_TOKEN` on a
    /// repo. None when the instance has none.
    pub forge_key: Option<String>,
    /// The image each sandbox is made from, holding `claude` and `codex`; None when it isn't
    /// known.
    pub image: Option<String>,
    /// Where each session's archive is kept while its sandbox is gone.
    pub sessions: PathBuf,
    /// How long a session sits between turns before its sandbox is deleted; None is eevee's
    /// 15 minutes (`eevee::spec::DEFAULT_IDLE`), the TDD's.
    pub idle: Option<Duration>,
    /// The dependency stores a task on a repo starts from (`repo.rs`); None refuses its turns.
    pub repos: Option<Repos>,
}

impl Sandboxes {
    /// Starts the provider making the sandboxes, or answers why it can't, as an error code such as
    /// `sandbox-no-provider`. `Provider::spawn` passes on this process's environment, so `env`
    /// takes out the variables withheld from providers, and the Forge key goes in alone.
    pub fn start_provider(&self) -> Result<Provider, &'static str> {
        let program = self.provider.as_ref().ok_or("sandbox-no-provider")?;
        let key = self.forge_key.clone().ok_or("sandbox-no-forge-key")?;
        let mut command = vec!["/usr/bin/env".to_owned()];
        for name in withheld() {
            command.extend(["-u".to_owned(), name.to_owned()]);
        }
        command.extend(program.iter().cloned());
        Provider::spawn(
            &command,
            &json!({}),
            &[(crate::forge_key::VARIABLE.to_owned(), key)],
        )
        .map_err(|_| "sandbox-provider-failed")
    }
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

/// The CLI an [`EeveeAdapter`] runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Bridged {
    Claude,
    Devin,
    Codex,
}

impl Bridged {
    fn provider(self) -> ProviderId {
        match self {
            Bridged::Claude => ProviderId::Claude,
            Bridged::Devin => ProviderId::Devin,
            Bridged::Codex => ProviderId::Codex,
        }
    }

    fn binary(self) -> &'static str {
        match self {
            Bridged::Claude => "claude",
            Bridged::Devin => "devin",
            Bridged::Codex => "codex",
        }
    }

    /// A protocol error named for the CLI, such as `devin-setup-timeout`.
    fn error(self, category: &str) -> ProviderError {
        ProviderError::Protocol {
            category: format!("{}-{category}", self.binary()),
        }
    }

    /// How long a turn's start waits for the CLI.
    fn start_timeout(self) -> Duration {
        match self {
            Bridged::Claude => CLAUDE_START_TIMEOUT,
            Bridged::Devin => acp::SETUP_TIMEOUT,
            Bridged::Codex => CODEX_REQUEST_TIMEOUT,
        }
    }

    fn interrupt_timeout(self) -> Duration {
        match self {
            Bridged::Claude => CLAUDE_INTERRUPT_TIMEOUT,
            Bridged::Devin => acp::INTERRUPT_TIMEOUT,
            Bridged::Codex => CODEX_REQUEST_TIMEOUT,
        }
    }

    /// The error a start past its wait fails with.
    fn start_timeout_error(self) -> ProviderError {
        match self {
            Bridged::Claude => self.error("initialize-timeout"),
            Bridged::Devin => self.error("setup-timeout"),
            Bridged::Codex => request_timeout(),
        }
    }

    /// The error an interrupt past its wait fails with.
    fn interrupt_timeout_error(self) -> ProviderError {
        match self {
            Bridged::Codex => request_timeout(),
            cli => cli.error("interrupt-terminal-timeout"),
        }
    }
}

/// One CLI's chats on eevee: Claude's, Devin's, or Codex's. Cloning shares its sessions.
#[derive(Clone)]
pub struct EeveeAdapter {
    inner: Arc<Inner>,
    start_timeout: Duration,
}

struct Inner {
    cli: Bridged,
    binary: PathBuf,
    model: Option<String>,
    /// Where eevee writes each session's transcript.
    transcripts: PathBuf,
    sessions: Mutex<HashMap<String, Arc<Binding>>>,
    stopped: AtomicBool,
    /// Wakes the turns still starting when the adapter shuts down.
    stopping: Notify,
    /// Codex's app-server, which every Codex chat's session is a thread on.
    server: Option<Arc<CodexServer>>,
    /// What Codex's `initialize` said it is, which `health` reports.
    user_agent: String,
    /// The environment Codex's app-server started with, which each session's spec repeats.
    codex_env: BTreeMap<String, String>,
    sandboxes: Option<Sandboxes>,
    /// The provider making the sandboxes, started at the first session that needs it and again
    /// once it has exited.
    provider: Mutex<Option<Arc<Provider>>>,
}

struct Binding {
    native_id: String,
    conversation: ConversationId,
    workspace: PathBuf,
    /// The repo a cloud task's sandbox starts on.
    remote: Option<RemoteRepo>,
    /// eevee's session; None once a stop ended it, until the next turn opens it again.
    session: Mutex<Option<Arc<Session>>>,
    /// Whether the CLI may have the session saved: it was resumed, a turn's message went to it,
    /// or Devin created it (which keeps it). Opened again, it then resumes the session; else
    /// it opens it under its id again (Claude's).
    dispatched: AtomicBool,
    /// Set while a turn starts, so a second start on the session is refused.
    starting: AtomicBool,
    active: Mutex<Option<Arc<Active>>>,
    /// Codex's thread stays on the app-server when a turn stops: a stop interrupts the turn
    /// rather than stopping the session.
    keeps_session: bool,
    /// Codex's session the thread belongs to (`thread.sessionId`), the session's group.
    group: Option<String>,
    /// The context budget Codex's thread was opened with.
    budget: Mutex<Option<u32>>,
    /// The model the session runs, which it keeps each time it is opened again: the chat's
    /// choice, else the adapter's configured model. A later bind naming another moves it
    /// (`EeveeAdapter::switch_model`).
    model: Mutex<Option<String>>,
    /// Held while a Codex turn starts on its blocking thread, so a start whose future was
    /// dropped finishes, its turn interrupted, before the next starts.
    start_lock: Arc<Mutex<()>>,
}

impl Binding {
    /// Stops the CLI now, whatever it is doing, and waits until it has: eevee kills it, giving
    /// it 2 s to exit. For a blocking thread.
    fn halt_blocking(&self) {
        if self.keeps_session {
            return;
        }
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
        if self.keeps_session {
            return;
        }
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
    /// The turn's id, as the runtime knows it: Codex's turn id, else one the bridge made.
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

    /// Stops the turn, its CLI killed unless the turn has ended, and waits for its thread.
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
    /// The Codex sub-agent thread whose turn asked, which the runtime answers it as; None for
    /// the session's own.
    owner: Option<String>,
    asked: Asked,
}

/// What a waiting request asks.
enum Asked {
    /// Claude's approval, answered `allow` or `deny`.
    Approval,
    /// Claude's questions: the id the runtime answers each by, and Claude's text.
    Questions(Vec<(String, String)>),
    /// Devin's permission request: the ids of its options that allow and reject the call once.
    Permission {
        allow: Option<String>,
        reject: Option<String>,
    },
    /// Codex's approval or permission request, answered `accept` or `decline`.
    CodexApproval,
    /// Codex's questions, by the ids the runtime answers them by.
    CodexQuestions(Vec<String>),
}

enum Command {
    Respond {
        request_id: String,
        answer: Answer,
        reply: oneshot::Sender<bool>,
    },
    Interrupt,
    Steer {
        text: String,
        reply: oneshot::Sender<Result<(), ProviderError>>,
    },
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
        stop_server_soon(self.server.as_ref());
    }
}

/// Stops Codex's app-server on a thread of its own, for a caller that can't wait.
fn stop_server_soon(server: Option<&Arc<CodexServer>>) {
    if let Some(server) = server.cloned() {
        std::thread::spawn(move || server.stop());
    }
}

impl EeveeAdapter {
    /// Claude's chats. `binary` is the `claude` eevee runs: eevee finds `claude` on PATH, so
    /// its folder goes first there. `model` is a name `claude --model` takes, None keeping
    /// Claude's default. `transcripts` is where eevee writes each session's transcript.
    pub fn claude(binary: PathBuf, model: Option<String>, transcripts: PathBuf) -> Self {
        Self::new(Bridged::Claude, binary, model, transcripts)
    }

    /// Devin's chats. `binary` is the `devin` eevee runs, found as Claude's is. `model` is a
    /// name `devin models` lists, such as `claude-opus-5-5-high-fast`, for new sessions, and for a
    /// loaded session that offers it by that exact name; None keeps Devin's default. `transcripts` is where eevee writes each session's transcript.
    pub fn devin(binary: PathBuf, model: Option<String>, transcripts: PathBuf) -> Self {
        Self::new(Bridged::Devin, binary, model, transcripts)
    }

    /// Codex's chats, on one `codex app-server` started now and initialized within
    /// `initialization_timeout`. `binary` is the
    /// `codex` eevee runs, found as Claude's is; `model`, a name Codex's `-c model=` takes for
    /// every thread, None keeping the user's config's. `transcripts` is where eevee writes the
    /// app-server's transcript and each session's; the app-server starts in its parent. A Codex older than eevee runs is refused
    /// with [`EEVEE_CODEX_VERSION_CATEGORY`].
    pub async fn codex(
        binary: PathBuf,
        model: Option<String>,
        transcripts: PathBuf,
        initialization_timeout: Duration,
    ) -> Result<Self, ProviderError> {
        let mut adapter = Self::new(Bridged::Codex, binary, model, transcripts);
        let inner = Arc::get_mut(&mut adapter.inner).expect("a new adapter");
        inner.codex_env = native_env(&inner.binary, &[]);
        // It starts in the folder that holds the transcripts' (Prompting Time's own), as no
        // thread runs there.
        let folder = inner
            .transcripts
            .parent()
            .filter(|folder| folder.is_absolute())
            .map_or_else(home_folder, Path::to_path_buf);
        let model = adapter.inner.model.clone();
        let spec = adapter.codex_spec(folder, None, model);
        let started = tokio::task::spawn_blocking(move || CodexServer::start(&spec));
        let server = match timeout(initialization_timeout, started).await {
            Err(_) => {
                return Err(ProviderError::Transport {
                    category: "codex-initialization-timeout".into(),
                });
            }
            Ok(Err(_)) => return Err(Bridged::Codex.error("server-start-stopped")),
            Ok(Ok(Err(error))) => {
                return Err(match error.kind {
                    Kind::CliMissing => ProviderError::NotInstalled {
                        binary: "codex".into(),
                        diagnostic: error.message,
                    },
                    Kind::CliVersion => ProviderError::Protocol {
                        category: EEVEE_CODEX_VERSION_CATEGORY.into(),
                    },
                    kind => Bridged::Codex.error(&format!("eevee-{kind}")),
                });
            }
            Ok(Ok(Ok(server))) => server,
        };
        let inner = Arc::get_mut(&mut adapter.inner).expect("a new adapter");
        inner.user_agent = codex::user_agent(&server.transcript().raw)
            .unwrap_or_else(|| "codex app-server".into());
        inner.server = Some(server);
        Ok(adapter)
    }

    fn new(cli: Bridged, binary: PathBuf, model: Option<String>, transcripts: PathBuf) -> Self {
        Self {
            inner: Arc::new(Inner {
                cli,
                binary,
                model,
                transcripts,
                sessions: Mutex::new(HashMap::new()),
                stopped: AtomicBool::new(false),
                stopping: Notify::new(),
                server: None,
                user_agent: String::new(),
                codex_env: BTreeMap::new(),
                sandboxes: None,
                provider: Mutex::new(None),
            }),
            start_timeout: cli.start_timeout(),
        }
    }

    /// `provider`'s chats each in a sandbox of its own (`sandboxes`), as on the cloud instance,
    /// where no agent CLI runs as a process of the instance. eevee refuses Devin's there, at
    /// level `ask`.
    pub fn in_sandboxes(
        provider: ProviderId,
        model: Option<String>,
        transcripts: PathBuf,
        sandboxes: Sandboxes,
    ) -> Self {
        let cli = match provider {
            ProviderId::Claude => Bridged::Claude,
            ProviderId::Devin => Bridged::Devin,
            ProviderId::Codex => Bridged::Codex,
        };
        let mut adapter = Self::new(cli, PathBuf::from(cli.binary()), model, transcripts);
        Arc::get_mut(&mut adapter.inner)
            .expect("the adapter isn't shared yet")
            .sandboxes = Some(sandboxes);
        adapter
    }

    /// Whether Codex takes a context budget: only on Codex 0.153.4, the version it was checked on.
    fn codex_takes_budget(&self) -> bool {
        self.inner
            .server
            .as_ref()
            .and_then(|server| server.version())
            .is_some_and(|version| budget_supported(&format!("codex-cli {version}")))
    }

    /// Codex's app-server, while it runs. One that exited is stopped, which reaps it.
    fn server(&self) -> Result<Arc<CodexServer>, ProviderError> {
        match &self.inner.server {
            Some(server) if server.running() => Ok(Arc::clone(server)),
            server => {
                stop_server_soon(server.as_ref());
                Err(ProviderError::Transport {
                    category: "codex-dispatcher-closed".into(),
                })
            }
        }
    }

    /// The spec of a Codex thread in `workspace` with the context budget `budget`, running
    /// `model`, which the app-server's own spec matches but for its folder: a thread on the
    /// shared app-server runs the server's model.
    fn codex_spec(
        &self,
        workspace: PathBuf,
        budget: Option<u32>,
        model: Option<String>,
    ) -> RunSpec {
        let mut spec = self.spec(workspace, None);
        spec.agent = Agent::Codex {
            model,
            options: CodexOptions {
                context_budget: budget,
                // Codex's own default: eevee says the sandbox's network on the command line, where
                // Prompting Time leaves it to Codex; the later `-c` wins.
                extra_args_unchecked: vec![
                    "-c".into(),
                    "sandbox_workspace_write.network_access=false".into(),
                ],
                ..CodexOptions::default()
            },
        };
        spec
    }

    fn cli(&self) -> Bridged {
        self.inner.cli
    }

    /// How long a turn's start waits for the CLI, which tests shorten.
    pub fn with_start_timeout(mut self, limit: Duration) -> Self {
        self.start_timeout = limit;
        self
    }

    /// The spec of a session in `workspace` running `model`, None keeping the CLI's default.
    fn spec(&self, workspace: PathBuf, model: Option<String>) -> RunSpec {
        let (agent, settings, mut env) = match self.cli() {
            Bridged::Claude => (
                Agent::Claude {
                    model,
                    options: ClaudeOptions {
                        partial_messages: true,
                        report_settings: true,
                        ..ClaudeOptions::default()
                    },
                },
                Settings::None,
                native_env(&self.inner.binary, &["CLAUDECODE"]),
            ),
            Bridged::Devin => (
                Agent::Devin {
                    model,
                    options: DevinOptions::default(),
                },
                Settings::User,
                // Devin Desktop's terminals set ACP_BACKEND, which makes the CLI report no login.
                native_env(&self.inner.binary, &["ACP_BACKEND", "DEVIN_MODEL"]),
            ),
            // `codex_spec` sets the agent; the environment is the app-server's.
            Bridged::Codex => (
                Agent::Codex {
                    model: None,
                    options: CodexOptions::default(),
                },
                Settings::User,
                self.inner.codex_env.clone(),
            ),
        };
        // `on-request` and `workspace-write` for every Codex thread.
        let level = if self.cli() == Bridged::Codex {
            Level::Auto
        } else {
            Level::Ask
        };
        if self.cli() == Bridged::Claude {
            env.insert(
                "CLAUDE_CODE_ENTRYPOINT".to_owned(),
                "prompting-time".to_owned(),
            );
        }
        RunSpec {
            agent,
            profile: Profile {
                level,
                settings,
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
                env,
                ..Additions::default()
            },
            system_prompt: None,
            answer_schema: None,
            resume: None,
            // A chat's turn has no deadline.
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
        remote: Option<RemoteRepo>,
        budget: Option<u32>,
        model: Option<String>,
    ) -> Result<ProviderSession, ProviderError> {
        let valid = |id: &str| match self.cli() {
            Bridged::Claude => Uuid::parse_str(id).is_ok(),
            Bridged::Devin => acp::valid_session_id(id),
            Bridged::Codex => {
                !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
            }
        };
        if resume.as_deref().is_some_and(|id| !valid(id)) {
            return Err(rejected());
        }
        let workspace = working_directory.canonicalize().map_err(|_| rejected())?;
        // A repo's task runs only in a sandbox, which starts on it.
        if !workspace.is_dir()
            || self.inner.stopped.load(Ordering::Acquire)
            || (remote.is_some() && self.inner.sandboxes.is_none())
        {
            return Err(rejected());
        }
        // Codex's thread opens in the folder as given.
        let workspace = if self.cli() == Bridged::Codex {
            working_directory
        } else {
            workspace
        };
        // Codex's shared app-server runs every thread on its own model (`-c model=`), which
        // eevee refuses a thread to change; a chosen model applies in a sandbox, whose session
        // runs an app-server of its own.
        let model = if self.cli() == Bridged::Codex && self.inner.sandboxes.is_none() {
            self.inner.model.clone()
        } else {
            model
        };
        let bound =
            (resume.as_ref()).and_then(|id| self.inner.sessions.lock().unwrap().get(id).cloned());
        if let Some(binding) = bound {
            if binding.conversation != conversation
                || binding.workspace != workspace
                || binding.remote != remote
            {
                return Err(rejected());
            }
            // The chat chose another model since the session was bound.
            if *binding.model.lock().unwrap() != model {
                self.switch_model(&binding, model).await?;
            }
            return Ok(self.session(binding.native_id.clone(), binding.group.clone()));
        }
        if self.inner.sessions.lock().unwrap().len() >= MAX_SESSION_BINDINGS {
            return Err(self
                .cli()
                .error("session-binding-capacity-create-new-adapter"));
        }
        // Claude may have a session saved once it was resumed; Devin keeps every session.
        let mut group = None;
        let (id, session, dispatched) = match (self.cli(), resume) {
            // A resumed Devin session is loaded by its turn.
            (Bridged::Devin, Some(id)) => (id, None, true),
            (Bridged::Devin, None) => {
                let session = self.create_devin(workspace.clone(), model.clone()).await?;
                (session.id().to_owned(), Some(session), true)
            }
            (Bridged::Claude, resume) => {
                let dispatched = resume.is_some();
                let session = self
                    .open(
                        workspace.clone(),
                        remote.clone(),
                        conversation,
                        resume,
                        dispatched,
                        model.clone(),
                    )
                    .await?;
                (session.id().to_owned(), Some(session), dispatched)
            }
            (Bridged::Codex, resume) => {
                let session = self
                    .open_codex(
                        workspace.clone(),
                        remote.clone(),
                        conversation,
                        resume,
                        budget,
                        model.clone(),
                    )
                    .await?;
                group = Some(codex_group(&session)?);
                (session.id().to_owned(), Some(session), true)
            }
        };
        let mut sessions = self.inner.sessions.lock().unwrap();
        if self.inner.stopped.load(Ordering::Acquire) {
            return Err(rejected());
        }
        match sessions.get(&id) {
            Some(binding)
                if binding.conversation != conversation
                    || binding.workspace != workspace
                    || binding.remote != remote =>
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
                        remote,
                        session: Mutex::new(session.map(Arc::new)),
                        dispatched: AtomicBool::new(dispatched),
                        starting: AtomicBool::new(false),
                        active: Mutex::new(None),
                        keeps_session: self.cli() == Bridged::Codex,
                        group: group.clone(),
                        budget: Mutex::new(budget),
                        start_lock: Arc::default(),
                        model: Mutex::new(model),
                    }),
                );
            }
        }
        Ok(self.session(id, group))
    }

    /// Moves an idle `binding` to `model`, as binding it again after a restart would: Claude's
    /// or Devin's session stops, so the next turn opens it again with the model, and a Codex
    /// thread in a sandbox opens again with it. A binding whose turn runs or starts keeps its
    /// model; the bind before a later turn moves it. Only the chat's own turn binds it, so no
    /// turn starts between the check and the stop.
    async fn switch_model(
        &self,
        binding: &Arc<Binding>,
        model: Option<String>,
    ) -> Result<(), ProviderError> {
        let busy = binding.starting.load(Ordering::Acquire)
            || (binding.active.lock().unwrap().as_ref()).is_some_and(|active| active.running());
        if busy {
            return Ok(());
        }
        *binding.model.lock().unwrap() = model;
        if self.cli() == Bridged::Codex {
            let budget = *binding.budget.lock().unwrap();
            return self.reload_codex(binding, budget).await;
        }
        binding.halt().await;
        Ok(())
    }

    fn session(&self, native_id: String, native_group_id: Option<String>) -> ProviderSession {
        ProviderSession {
            provider: self.cli().provider(),
            native_id,
            native_group_id,
        }
    }

    /// Opens a Codex thread on the app-server in `workspace` with the context budget `budget`:
    /// resuming `resume`, else a new one. Waits 30 s, as a request to Codex does;
    /// a session eevee opens after that is let go. In sandboxes it opens `conversation`'s
    /// session in a sandbox of its own instead, waiting as long as eevee's setup does.
    async fn open_codex(
        &self,
        workspace: PathBuf,
        remote: Option<RemoteRepo>,
        conversation: ConversationId,
        resume: Option<String>,
        budget: Option<u32>,
        model: Option<String>,
    ) -> Result<Session, ProviderError> {
        let mut spec = self.codex_spec(workspace, budget, model);
        if let Some(sandboxes) = self.inner.sandboxes.clone() {
            let adapter = self.clone();
            let giving_up = GivenUp::default();
            let given_up = Arc::clone(&giving_up.0);
            return tokio::task::spawn_blocking(move || {
                // Codex names the thread only once it runs, so the archive is named after the
                // chat.
                let archive = format!("codex-{conversation}");
                adapter.place(
                    &mut spec,
                    &sandboxes,
                    &archive,
                    resume.is_some(),
                    remote.as_ref().map(|remote| (remote, conversation)),
                    &given_up,
                )?;
                match resume {
                    Some(id) => Session::resume(&spec, &id),
                    None => Session::start(&spec),
                }
                .map_err(|error| start_error(Bridged::Codex, &error))
            })
            .await
            .map_err(|_| Bridged::Codex.error("session-start-stopped"))?;
        }
        let server = self.server()?;
        let opened = tokio::task::spawn_blocking(move || match resume {
            Some(id) => Session::resume_on(&server, &spec, &id),
            None => Session::start_on(&server, &spec),
        });
        timeout(CODEX_REQUEST_TIMEOUT, opened)
            .await
            .map_err(|_| request_timeout())?
            .map_err(|_| Bridged::Codex.error("session-start-stopped"))?
            .map_err(|error| match error.kind {
                Kind::Refused => rejected(),
                kind => Bridged::Codex.error(&format!("eevee-{kind}")),
            })
    }

    /// Opens `binding`'s Codex thread again with the context budget `budget`: its session lets the
    /// thread go, and a new one resumes it.
    async fn reload_codex(
        &self,
        binding: &Arc<Binding>,
        budget: Option<u32>,
    ) -> Result<(), ProviderError> {
        *binding.budget.lock().unwrap() = None;
        let old = binding.session.lock().unwrap().take();
        if let Some(old) = old {
            let _ = tokio::task::spawn_blocking(move || old.stop()).await;
        }
        let model = binding.model.lock().unwrap().clone();
        let session = self
            .open_codex(
                binding.workspace.clone(),
                binding.remote.clone(),
                binding.conversation,
                Some(binding.native_id.clone()),
                budget,
                model,
            )
            .await?;
        if session.id() != binding.native_id || Some(codex_group(&session)?) != binding.group {
            return Err(Bridged::Codex.error("thread-reopened-as-another"));
        }
        *binding.session.lock().unwrap() = Some(Arc::new(session));
        *binding.budget.lock().unwrap() = budget;
        Ok(())
    }

    /// Creates a Devin session in `workspace`, which Devin keeps, waiting as long as the native
    /// adapter's `session/new` (60 s). A session eevee opens after that is stopped.
    async fn create_devin(
        &self,
        workspace: PathBuf,
        model: Option<String>,
    ) -> Result<Session, ProviderError> {
        let spec = self.spec(workspace, model);
        let opened = tokio::task::spawn_blocking(move || Session::start(&spec));
        timeout(self.start_timeout, opened)
            .await
            .map_err(|_| self.cli().error("setup-timeout"))?
            .map_err(|_| self.cli().error("session-start-stopped"))?
            .map_err(|error| match error.kind {
                Kind::CliMissing | Kind::CliVersion | Kind::Refused => {
                    start_error(Bridged::Devin, &error)
                }
                _ => self.cli().error("session-new-rejected"),
            })
    }

    /// Opens a Claude session of `conversation` in `workspace`: resuming `id` when Claude may
    /// have it saved (`dispatched`), else a new one, under `id` when given.
    async fn open(
        &self,
        workspace: PathBuf,
        remote: Option<RemoteRepo>,
        conversation: ConversationId,
        id: Option<String>,
        dispatched: bool,
        model: Option<String>,
    ) -> Result<Session, ProviderError> {
        let mut spec = self.spec(workspace, model);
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
        let giving_up = GivenUp::default();
        let given_up = Arc::clone(&giving_up.0);
        tokio::task::spawn_blocking(move || {
            if let (Some(sandboxes), Some(id)) = (&adapter.inner.sandboxes, &id) {
                let remote = remote.as_ref().map(|remote| (remote, conversation));
                adapter.place(&mut spec, sandboxes, id, dispatched, remote, &given_up)?;
            }
            match id {
                Some(id) if dispatched => Session::resume(&spec, &id),
                _ => Session::start(&spec),
            }
            .map_err(|error| start_error(Bridged::Claude, &error))
        })
        .await
        .map_err(|_| protocol_error("session-start-stopped"))?
    }

    /// Moves `spec` into a sandbox of its own on `sandboxes`' provider, session `id` carried
    /// between sandboxes in an archive in `sandboxes.sessions`, restored from it when `resuming`.
    /// A task on `remote`, with its conversation, starts from the repo's dependency store, in its
    /// checkout, its work carried with the session in the folder `<sessions>/<id>` (`repo.rs`).
    /// Blocks while the provider starts, on git, and while a near miss is topped up, until
    /// `given_up` says the start was given up.
    fn place(
        &self,
        spec: &mut RunSpec,
        sandboxes: &Sandboxes,
        id: &str,
        resuming: bool,
        remote: Option<(&RemoteRepo, ConversationId)>,
        given_up: &Arc<AtomicBool>,
    ) -> Result<(), ProviderError> {
        let cli = self.cli();
        let image = (sandboxes.image.clone()).ok_or_else(|| cli.error("sandbox-no-image"))?;
        let provider = self.provider(sandboxes)?;
        std::fs::create_dir_all(&sandboxes.sessions).map_err(|_| rejected())?;
        let archive = sandboxes.sessions.join(format!("{id}.tar.gz"));
        let carry = sandboxes.sessions.join(id);
        let placed = match remote {
            None => None,
            Some((remote, conversation)) => {
                let repos = (sandboxes.repos.as_ref())
                    .ok_or_else(|| cli.error(repo::Refusal::NoStores.code()))?;
                let placed = repos
                    .place(remote, &carry, conversation, &provider, &image, given_up)
                    .map_err(|refusal| {
                        eprintln!(
                            "prompting-time: {}'s sandbox can't start on {}: {refusal}",
                            cli.binary(),
                            remote.repository
                        );
                        cli.error(refusal.code())
                    })?;
                Some(placed)
            }
        };
        let (mounts, outputs, from_snapshot, start_in, secrets) = match &placed {
            Some(placed) => (
                placed.mounts.clone(),
                placed.outputs.clone(),
                Some(placed.snapshot.clone()),
                Some(PathBuf::from(repo::TASK_FOLDER)),
                vec![repo::PUSH_SECRET.to_owned()],
            ),
            None => (Vec::new(), Vec::new(), None, None, Vec::new()),
        };
        if let Some(placed) = placed {
            spec.before = placed.before;
            spec.after = placed.after;
            spec.additions
                .hosts
                .extend(repo::PUSH_HOSTS.map(str::to_owned));
        }
        spec.placement = Placement::Provider(ProviderPlacement {
            provider,
            image,
            labels: BTreeMap::from([("product".to_owned(), "prompting-time".to_owned())]),
            // The TDD's assumed size for a task's sandbox.
            cpu: "2".into(),
            memory: "4Gi".into(),
            read_only: Vec::new(),
            mounts,
            from_snapshot,
            environment: None,
            setup_timeout: DEFAULT_SETUP_TIMEOUT,
            start_in,
            session: Some(SessionCarry {
                restore: (resuming && archive.exists()).then(|| archive.clone()),
                save: archive,
                outputs: (!outputs.is_empty()).then_some(carry),
            }),
            outputs,
            idle: sandboxes.idle,
            secrets,
        });
        spec.login = Login::Secret;
        // Nothing of the user's is there, and eevee refuses `settings: user` on a provider.
        spec.profile.settings = Settings::None;
        // The instance's own environment stays here; the image's, PATH included, applies there.
        // Only the entrypoint name Prompting Time gives Claude goes; Codex gets nothing.
        spec.additions
            .env
            .retain(|name, _| name == "CLAUDE_CODE_ENTRYPOINT");
        spec.timeout = SANDBOX_TURN_LIMIT;
        Ok(())
    }

    /// The provider making the sandboxes, started when none runs.
    fn provider(&self, sandboxes: &Sandboxes) -> Result<Arc<Provider>, ProviderError> {
        let mut provider = self.inner.provider.lock().unwrap();
        if let Some(running) = provider.as_ref().filter(|running| !running.is_closed()) {
            return Ok(Arc::clone(running));
        }
        let started = sandboxes
            .start_provider()
            .map_err(|code| self.cli().error(code))?;
        Ok(Arc::clone(provider.insert(Arc::new(started))))
    }

    /// The binding's Claude session, opened again under its id when a stop ended it.
    async fn session_of(&self, binding: &Binding) -> Result<Arc<Session>, ProviderError> {
        if let Some(session) = binding.session.lock().unwrap().clone() {
            return Ok(session);
        }
        let model = binding.model.lock().unwrap().clone();
        let session = Arc::new(
            self.open(
                binding.workspace.clone(),
                binding.remote.clone(),
                binding.conversation,
                Some(binding.native_id.clone()),
                binding.dispatched.load(Ordering::Acquire),
                model,
            )
            .await?,
        );
        *binding.session.lock().unwrap() = Some(Arc::clone(&session));
        Ok(session)
    }

    fn binding(&self, session: &ProviderSession) -> Result<Arc<Binding>, ProviderError> {
        if session.provider != self.cli().provider()
            || (session.native_group_id.is_some() && self.cli() != Bridged::Codex)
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

    /// The running Codex turn whose request `request_id` the session `session` answers: the
    /// session's own turn's, or a sub-agent's request answered as the
    /// sub-agent's thread.
    fn codex_asker(
        &self,
        session: &ProviderSession,
        request_id: &str,
    ) -> Result<Arc<Active>, ProviderError> {
        if session.provider != ProviderId::Codex || self.inner.stopped.load(Ordering::Acquire) {
            return Err(rejected());
        }
        let actives = self.bindings().into_iter().filter_map(|binding| {
            let active = binding.active.lock().unwrap().clone()?;
            Some((binding.native_id.clone(), active))
        });
        for (thread, active) in actives {
            if !active.running() {
                continue;
            }
            let owner = active
                .pending
                .lock()
                .unwrap()
                .get(request_id)
                .map(|pending| pending.owner.clone().unwrap_or_else(|| thread.clone()));
            if let Some(owner) = owner {
                return if owner == session.native_id {
                    Ok(active)
                } else {
                    Err(rejected())
                };
            }
        }
        Err(rejected())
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

    /// [`ProviderAdapter::start_turn`]'s work.
    async fn start(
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
        let (auto, options) = match self.cli() {
            Bridged::Claude => {
                let auto = match (
                    &request.thinking.preference,
                    &request.thinking.requested_effort,
                ) {
                    (ThinkingPreference::ProviderDefault, None) => false,
                    (ThinkingPreference::Manual { level }, Some(requested))
                        if level == requested =>
                    {
                        false
                    }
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
                (auto, options)
            }
            // Devin's effort is part of its model's name: Auto and Provider default change
            // nothing, and the context budget isn't sent.
            Bridged::Devin => {
                if matches!(
                    request.thinking.preference,
                    ThinkingPreference::Manual { .. }
                ) {
                    return Err(unsupported_thinking());
                }
                (false, TurnOptions::default())
            }
            // Codex's effort is chosen below, from its model list, and its budget is the
            // thread's own.
            Bridged::Codex => (false, TurnOptions::default()),
        };
        // The line eevee writes the CLI, within `MAX_LINE_BYTES`.
        let line = match self.cli() {
            Bridged::Claude => {
                json!({"type":"user", "message":{"role":"user", "content":request.prompt},
                "parent_tool_use_id":null, "session_id":session.native_id})
            }
            Bridged::Devin => {
                json!({"jsonrpc":"2.0","id":0,"method":"session/prompt",
                "params":{"sessionId":session.native_id,"prompt":[{"type":"text","text":request.prompt}]}})
            }
            Bridged::Codex => {
                json!({"method":"turn/start","id":0,"params":{"threadId":session.native_id,
                "input":[{"type":"text","text":request.prompt}],"effort":"medium"}})
            }
        };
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
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        let previous = binding.active.lock().unwrap().take();
        if let Some(previous) = previous {
            previous.stop().await;
        }
        // Codex's thread takes the turn's budget, and the turn its model and effort, before
        // anything is sent.
        let codex_thinking = if self.cli() == Bridged::Codex {
            Some(self.codex_prepare(&binding, &request).await?)
        } else {
            None
        };
        let prompt = request.prompt;
        let started = match self.cli() {
            Bridged::Claude => {
                let eevee_session = self.session_of(&binding).await?;
                let sent = Arc::clone(&binding);
                tokio::task::spawn_blocking(move || {
                    claude_start(&eevee_session, &prompt, options, auto, &sent).map(
                        |(turn, thinking)| Begun {
                            turn,
                            thinking,
                            early: Vec::new(),
                            codex: None,
                        },
                    )
                })
            }
            Bridged::Codex => {
                let (thinking, effort) = codex_thinking.expect("Codex's thinking");
                let session = binding
                    .session
                    .lock()
                    .unwrap()
                    .clone()
                    .ok_or_else(rejected)?;
                let options = TurnOptions {
                    effort: Some(effort),
                    context_budget: *binding.budget.lock().unwrap(),
                };
                let lock = Arc::clone(&binding.start_lock);
                let cancelled = Arc::clone(&starting.cancelled);
                tokio::task::spawn_blocking(move || {
                    let _one = lock.lock().unwrap();
                    codex_start(&session, &prompt, &options, &cancelled).map(|begun| Begun {
                        thinking: Some(thinking),
                        ..begun
                    })
                })
            }
            Bridged::Devin => {
                let existing = binding.session.lock().unwrap().clone();
                let model = binding.model.lock().unwrap().clone();
                let spec = self.spec(binding.workspace.clone(), model.clone());
                let opening = Arc::clone(&binding);
                let cancelled = Arc::clone(&starting.cancelled);
                tokio::task::spawn_blocking(move || {
                    let session = match existing {
                        Some(session) => session,
                        None => devin_open(&spec, &opening, &cancelled)?,
                    };
                    // The message goes out with the turn's start; a refusal sends none.
                    let turn = session
                        .turn_with(&prompt, &options)
                        .map_err(|_| rejected())?;
                    Ok(Begun {
                        turn,
                        thinking: acp::thinking(&session.transcript().raw, model),
                        early: Vec::new(),
                        codex: None,
                    })
                })
            }
        };
        // From here a dropped future stops the session (`Starting`), which ends the start
        // before the CLI has the message, or kills the CLI once it has.
        starting.answered = false;
        // Returning unanswered stops the session (`Starting`), killing the CLI that is late, as
        // does the adapter's shutdown, which a Devin session still opening doesn't see.
        let shutdown = self.inner.stopping.notified();
        tokio::pin!(shutdown);
        shutdown.as_mut().enable();
        if self.inner.stopped.load(Ordering::Acquire) {
            return Err(ProviderError::StreamClosed);
        }
        let started = tokio::select! {
            started = timeout(self.start_timeout, started) => started
                .map_err(|_| self.cli().start_timeout_error())?,
            () = &mut shutdown => return Err(ProviderError::StreamClosed),
        };
        starting.answered = true;
        let Begun {
            turn,
            thinking,
            early,
            codex,
        } = started.map_err(|_| self.cli().error("start-worker-stopped"))??;
        // Codex's turn is known by Codex's id.
        let generation = match &codex {
            Some((turn_id, _)) => turn_id.clone(),
            None => Uuid::now_v7().to_string(),
        };
        let (events, receiver) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        let (commands, inbox) = std_mpsc::channel();
        let (terminal_sender, terminal) = watch::channel(None);
        let stop = Arc::new(AtomicBool::new(false));
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let mapper = match self.cli() {
            Bridged::Claude => {
                Mapping::Claude(Mapper::new(generation.clone(), session.native_id.clone()))
            }
            Bridged::Devin => Mapping::Devin(acp::DevinMapper::new(generation.clone())),
            Bridged::Codex => {
                let (turn_id, tail) = codex.expect("Codex's turn");
                Mapping::Codex(codex::CodexMapper::new(
                    session.native_id.clone(),
                    turn_id,
                    tail,
                ))
            }
        };
        let pump = Pump {
            early: early.into(),
            turn,
            inbox,
            events,
            terminal: terminal_sender,
            stop: Arc::clone(&stop),
            pending: Arc::clone(&pending),
            mapper,
            binding: Arc::downgrade(&binding),
            failed: false,
            ended_with: None,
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

    /// Before a Codex turn: its thread reopened with the turn's context budget when that is
    /// another (on the one version that takes one), or when an earlier reopen failed and left it
    /// closed; then the turn's model and effort, picked within 30 s; in a sandbox from the
    /// session's own app-server's list, with no configured effort, within a session's setup and a
    /// request, since the list may resume a paused session. All refused before anything is sent.
    async fn codex_prepare(
        &self,
        binding: &Arc<Binding>,
        request: &TurnRequest,
    ) -> Result<(ThinkingConfiguration, Effort), ProviderError> {
        let budget = request.context_budget.requested_tokens();
        if budget != *binding.budget.lock().unwrap() {
            if !self.codex_takes_budget() {
                return Err(unsupported_context_budget());
            }
            timeout(CODEX_REQUEST_TIMEOUT, self.reload_codex(binding, budget))
                .await
                .map_err(|_| unsupported_context_budget())?
                .map_err(|_| unsupported_context_budget())?;
        } else if binding.session.lock().unwrap().is_none() {
            // A reopen for a model or budget failed after letting the thread go: open it again,
            // unless the chat's session was released since.
            let bound = (self.inner.sessions.lock().unwrap().get(&binding.native_id))
                .is_some_and(|bound| Arc::ptr_eq(bound, binding));
            if !bound || self.inner.stopped.load(Ordering::Acquire) {
                return Err(rejected());
            }
            self.reload_codex(binding, budget).await?;
        }
        let (server, limit) = match self.inner.sandboxes {
            Some(_) => (None, DEFAULT_SETUP_TIMEOUT + CODEX_REQUEST_TIMEOUT),
            None => {
                let server = self
                    .server()
                    .map_err(|error| ProviderError::NotDispatched {
                        category: error.category(),
                    })?;
                (Some(server), CODEX_REQUEST_TIMEOUT)
            }
        };
        let session = binding
            .session
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(rejected)?;
        let thread = binding.native_id.clone();
        let folder = binding.workspace.clone();
        let decision = request.thinking.clone();
        let picked = tokio::task::spawn_blocking(move || {
            // The list comes first: a paused session resumes for it, opening its thread again.
            let models = match &server {
                Some(server) => server.models(),
                None => session.codex_models(),
            };
            let opened = codex::opened(&session.transcript().raw, &thread);
            let configured = |cwd: &Path| match &server {
                Some(server) => server.configured_effort(cwd),
                None => Ok(None),
            };
            codex::thinking(models, configured, &opened, &folder, &decision)
        });
        timeout(limit, picked)
            .await
            .map_err(|_| ProviderError::NotDispatched {
                category: ProviderErrorCategory::TimedOut,
            })?
            .map_err(|_| ProviderError::NotDispatched {
                category: ProviderErrorCategory::Protocol,
            })?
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
/// before eevee answered stops the session, so the CLI, still starting, gets no message; a
/// Devin session the start is still opening is stopped as it opens (`cancelled`).
struct Starting {
    binding: Arc<Binding>,
    answered: bool,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Starting {
    fn drop(&mut self) {
        if !self.answered {
            // Set before the session is taken, which the opening start checks under the same
            // lock, so a session opened late is stopped either way.
            self.cancelled.store(true, Ordering::Release);
            self.binding.halt_soon();
        }
        self.binding.starting.store(false, Ordering::Release);
    }
}

#[async_trait]
impl ProviderAdapter for EeveeAdapter {
    fn id(&self) -> ProviderId {
        self.cli().provider()
    }

    /// Devin's has no child agents, and only Codex steers.
    fn capabilities(&self) -> ProviderCapabilities {
        let mut capabilities = vec![
            ProviderCapability::Streaming,
            ProviderCapability::DeferredApproval,
            ProviderCapability::Interruption,
            ProviderCapability::Resume,
        ];
        if self.cli() != Bridged::Devin {
            capabilities.push(ProviderCapability::ChildAgents);
        }
        if self.cli() == Bridged::Codex {
            capabilities.push(ProviderCapability::Steering);
        }
        capabilities.into_iter().collect()
    }

    /// The CLI's version and login, as eevee checks them (`health.rs`); Codex's is whether its
    /// app-server runs.
    async fn health(&self) -> Result<ProviderHealth, ProviderError> {
        if self.inner.sandboxes.is_some() {
            return Ok(ProviderHealth::Healthy {
                version: "sandboxed".into(),
            });
        }
        let binary = &self.inner.binary;
        Ok(match self.cli() {
            Bridged::Codex => match self.server() {
                Ok(_) => ProviderHealth::Healthy {
                    version: self.inner.user_agent.clone(),
                },
                Err(_) => ProviderHealth::Unavailable {
                    category: "codex-app-server-exited".into(),
                },
            },
            Bridged::Claude => {
                let env = native_env(binary, &["CLAUDECODE"]);
                health::check(Cli::Claude, binary, env, EEVEE_VERSION_CATEGORY).await
            }
            Bridged::Devin => {
                let env = native_env(binary, &["ACP_BACKEND", "DEVIN_MODEL"]);
                health::check(Cli::Devin, binary, env, EEVEE_DEVIN_VERSION_CATEGORY).await
            }
        })
    }

    async fn start_session(&self, request: StartSession) -> Result<ProviderSession, ProviderError> {
        let budget = request.context_budget.requested_tokens();
        // A new Codex thread opens with its budget, on the one version that takes one.
        if self.cli() == Bridged::Codex
            && (request.context_budget.validate().is_err()
                || budget.is_some() && !self.codex_takes_budget())
        {
            return Err(unsupported_context_budget());
        }
        let budget = if self.cli() == Bridged::Codex {
            budget
        } else {
            None
        };
        self.bind(
            None,
            request.conversation_id,
            request.working_directory,
            request.remote,
            budget,
            request.model.or_else(|| self.inner.model.clone()),
        )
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
            request.remote,
            None,
            request.model.or_else(|| self.inner.model.clone()),
        )
        .await
    }

    /// A Devin turn that doesn't start leaves no `devin acp` running between turns: the session
    /// opened for it, or created for the chat's first turn, stops.
    async fn start_turn(
        &self,
        session: &ProviderSession,
        request: TurnRequest,
    ) -> Result<ProviderTurn, ProviderError> {
        let started = self.start(session, request).await;
        if started.is_err()
            && self.cli() == Bridged::Devin
            && let Ok(binding) = self.binding(session)
        {
            let idle = !binding.starting.load(Ordering::Acquire)
                && !binding
                    .active
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|active| active.running());
            if idle {
                binding.halt().await;
            }
        }
        started
    }

    /// Codex's steer is its own `turn/steer` into the running turn, waiting 30 s. Steering stays
    /// refused for Claude and Devin (Prompting Time's rule for both; eevee would cancel a Devin
    /// turn and send the text as the next).
    async fn steer(
        &self,
        session: &ProviderSession,
        active_turn: &str,
        text: &str,
    ) -> Result<(), ProviderError> {
        if self.cli() != Bridged::Codex {
            return Err(rejected());
        }
        let active = self.active(session)?;
        if active.generation != active_turn || active.interrupt_sent.load(Ordering::Acquire) {
            return Err(rejected());
        }
        let (reply, replied) = oneshot::channel();
        active
            .commands
            .send(Command::Steer {
                text: text.to_owned(),
                reply,
            })
            .map_err(|_| rejected())?;
        match timeout(CODEX_REQUEST_TIMEOUT, replied).await {
            Ok(Ok(result)) => result,
            // The turn ended before its thread read the steer, which never went out.
            Ok(Err(_)) => Err(rejected()),
            Err(_) => Err(request_timeout()),
        }
    }

    async fn respond(
        &self,
        session: &ProviderSession,
        request_id: &str,
        response: ApprovalResponse,
    ) -> Result<(), ProviderError> {
        let active = match self.cli() {
            Bridged::Codex => self.codex_asker(session, request_id)?,
            _ => self.active(session)?,
        };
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
        if active.generation != active_turn {
            return Err(rejected());
        }
        // A second interrupt of a Codex turn waits for the first's end: one confirmation for
        // both callers.
        if active.interrupt_sent.swap(true, Ordering::AcqRel) {
            if self.cli() != Bridged::Codex {
                return Err(rejected());
            }
        } else {
            active
                .commands
                .send(Command::Interrupt)
                .map_err(|_| rejected())?;
        }
        let mut terminal = active.terminal.clone();
        let cli = self.cli();
        let result = timeout(cli.interrupt_timeout(), async {
            loop {
                if let Some(result) = terminal.borrow_and_update().clone() {
                    return result;
                }
                if terminal.changed().await.is_err() {
                    return Err(cli.error("interrupt-owner-stopped"));
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            // Codex's app-server stops when an interrupt isn't confirmed in time.
            if cli == Bridged::Codex {
                stop_server_soon(self.inner.server.as_ref());
            }
            Err(cli.interrupt_timeout_error())
        });
        active.stop().await;
        result
    }

    /// Stops the session's eevee session, Codex's thread included, and forgets its binding; the
    /// next turn opens it again under its id, from what the CLI keeps.
    async fn release_session(&self, native_id: &str) {
        let binding = self.inner.sessions.lock().unwrap().remove(native_id);
        let session = binding.and_then(|binding| binding.session.lock().unwrap().take());
        if let Some(session) = session {
            let _ = tokio::task::spawn_blocking(move || session.stop()).await;
        }
    }

    /// Stops the sessions of an archived task on a repo, saving them, and forgets their
    /// bindings, so a restored task's next turn places them again; then lets go of its store.
    async fn release_conversation(&self, conversation: ConversationId) {
        let Some(sandboxes) = self.inner.sandboxes.clone() else {
            return;
        };
        let Some(repos) = sandboxes.repos.clone() else {
            return;
        };
        let bindings: Vec<Arc<Binding>> = (self.inner.sessions.lock().unwrap())
            .extract_if(|_, binding| {
                binding.conversation == conversation && binding.remote.is_some()
            })
            .map(|(_, binding)| binding)
            .collect();
        for binding in bindings {
            let session = binding.session.lock().unwrap().take();
            if let Some(session) = session {
                let _ = tokio::task::spawn_blocking(move || session.stop()).await;
            }
        }
        let adapter = self.clone();
        let _ = tokio::task::spawn_blocking(move || {
            repos.release(conversation, || adapter.provider(&sandboxes).ok());
        })
        .await;
    }

    /// Stops every session, a turn still starting included, and waits for each turn's thread.
    async fn shutdown(&self) -> Result<(), ProviderError> {
        self.inner.stopped.store(true, Ordering::Release);
        self.inner.stopping.notify_waiters();
        let bindings = self.bindings();
        for binding in &bindings {
            if let Some(active) = binding.active.lock().unwrap().as_ref() {
                active.stop.store(true, Ordering::Release);
            }
        }
        // Codex's app-server stops, ending every turn on it.
        if let Some(server) = self.inner.server.clone() {
            let _ = tokio::task::spawn_blocking(move || server.stop()).await;
        }
        for binding in bindings {
            binding.halt().await;
            let active = binding.active.lock().unwrap().clone();
            if let Some(active) = active {
                active.stop().await;
            }
        }
        if let Some(repos) = (self.inner.sandboxes.as_ref()).and_then(|s| s.repos.as_ref()) {
            repos.release_all();
        }
        Ok(())
    }

    fn force_shutdown(&self) {
        self.inner.stopped.store(true, Ordering::Release);
        self.inner.stopping.notify_waiters();
        for binding in self.bindings() {
            if let Some(active) = binding.active.lock().unwrap().as_ref() {
                active.stop.store(true, Ordering::Release);
            }
            binding.halt_soon();
        }
        stop_server_soon(self.inner.server.as_ref());
    }
}

/// Starts a Claude turn of `prompt` with `options`: on Auto (`auto`), once more with the
/// effort Claude applies when eevee refused the one asked for. Marks `binding` dispatched once
/// Claude has the message. For a blocking thread.
fn claude_start(
    session: &Session,
    prompt: &str,
    options: TurnOptions,
    auto: bool,
    binding: &Binding,
) -> Result<(Turn, Option<ThinkingConfiguration>), ProviderError> {
    let turn = match session.turn_with(prompt, &options) {
        // Auto shows the effort Claude applies, capped or not: ask once more with it.
        Err(error) if error.kind == Kind::Refused && auto => {
            let applied = session.claude_settings().map(|applied| applied.effort);
            let requested = options.effort.map(effort_name);
            match applied {
                Some(applied) if applied.as_deref() != requested => {
                    let retry = TurnOptions {
                        effort: applied.as_deref().map(effort).transpose()?,
                        ..options
                    };
                    session
                        .turn_with(prompt, &retry)
                        .map_err(|error| turn_error(&error, retry))
                }
                _ => Err(turn_error(&error, options)),
            }
        }
        result => result.map_err(|error| turn_error(&error, options)),
    }?;
    // Claude has the message: from now on the session is opened again by resuming it.
    binding.dispatched.store(true, Ordering::Release);
    Ok((turn, thinking(session)))
}

/// Opens `binding`'s Devin session again by loading it, as each turn does, and keeps it as the binding's unless the start was `cancelled` meanwhile, when
/// it is stopped. For a blocking thread.
fn devin_open(
    spec: &RunSpec,
    binding: &Binding,
    cancelled: &AtomicBool,
) -> Result<Arc<Session>, ProviderError> {
    let session = Arc::new(
        Session::resume(spec, &binding.native_id).map_err(|error| acp::open_error(&error))?,
    );
    let mut slot = binding.session.lock().unwrap();
    if cancelled.load(Ordering::Acquire) {
        drop(slot);
        let _ = session.stop();
        return Err(ProviderError::StreamClosed);
    }
    *slot = Some(Arc::clone(&session));
    Ok(session)
}

/// What `health` reports for a Claude older than eevee runs
/// (`eevee::registry::Cli::minimum_version`).
pub const EEVEE_VERSION_CATEGORY: &str = "claude-older-than-eevee-runs";

/// What `health` reports for a Devin older than eevee runs.
pub const EEVEE_DEVIN_VERSION_CATEGORY: &str = "devin-older-than-eevee-runs";

/// What [`EeveeAdapter::codex`] fails with for a Codex older than eevee runs.
pub const EEVEE_CODEX_VERSION_CATEGORY: &str = "codex-older-than-eevee-runs";

/// A turn eevee started: its events so far, and for Codex, Codex's id for it and the
/// transcript's lines from its start.
struct Begun {
    turn: Turn,
    thinking: Option<ThinkingConfiguration>,
    early: Vec<Event>,
    codex: Option<(String, codex::Tail)>,
}

/// Starts a Codex turn of `prompt` with `options` on `session`, unless the start was
/// `cancelled` meanwhile, and waits for Codex to name it:
/// the turn, its events so far, and Codex's id with the transcript from the turn's start; the
/// caller adds the turn's thinking.
/// eevee refuses only before `turn/start` goes out, so its errors are `NotDispatched`; a turn
/// Codex refused fails `codex-turn-start-failed`. A turn started for a start that was
/// cancelled meanwhile is dropped, which interrupts it. For a blocking thread.
fn codex_start(
    session: &Session,
    prompt: &str,
    options: &TurnOptions,
    cancelled: &AtomicBool,
) -> Result<Begun, ProviderError> {
    if cancelled.load(Ordering::Acquire) {
        return Err(ProviderError::StreamClosed);
    }
    let raw = session.transcript().raw.clone();
    let tail = codex::Tail::at_end(raw.clone());
    let turn = session
        .turn_with(prompt, options)
        .map_err(|error| match error.kind {
            // A paused session's new sandbox, refused or lost as it resumed.
            Kind::Sandbox(_) => Bridged::Codex.error("sandbox-refused"),
            kind => ProviderError::NotDispatched {
                category: match kind {
                    Kind::Refused => ProviderErrorCategory::Rejected,
                    _ => ProviderErrorCategory::Transport,
                },
            },
        })?;
    if cancelled.load(Ordering::Acquire) {
        return Err(ProviderError::StreamClosed);
    }
    let mut early = Vec::new();
    let mut started = false;
    let mut ended = false;
    while let Ok(event) = turn.events().try_recv() {
        match &event {
            Event::TurnStarted { .. } => started = true,
            Event::TurnEnded { .. } => ended = true,
            _ => {}
        }
        early.push(event);
    }
    // Codex answered `turn/start` with an error: no turn ran.
    if !started && ended {
        return Err(Bridged::Codex.error("turn-start-failed"));
    }
    // Codex's own id, from `turn/start`'s result, which eevee has read: eevee's events number
    // the session's turns instead.
    let named = codex::started_turn(&raw).ok_or_else(|| ProviderError::Protocol {
        category: "turn-start-id".into(),
    })?;
    Ok(Begun {
        turn,
        thinking: None,
        early,
        codex: Some((named, tail)),
    })
}

/// The Codex session a thread belongs to, which `ProviderSession` names as its group.
fn codex_group(session: &Session) -> Result<String, ProviderError> {
    codex::opened(&session.transcript().raw, session.id())
        .group
        .ok_or_else(|| ProviderError::Protocol {
            category: "thread-session-id".into(),
        })
}

/// Where Codex's app-server starts: the user's home.
fn home_folder() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .unwrap_or_else(std::env::temp_dir)
}

/// A request to Codex that wasn't answered in time.
fn request_timeout() -> ProviderError {
    ProviderError::Transport {
        category: "request-timeout".into(),
    }
}

/// The environment a CLI starts with, as `provider_command` gives it: Prompting Time's
/// own without `removed` and the variables withheld from providers, its PATH the child PATH with
/// `binary`'s folder first, since eevee finds the CLI on PATH. eevee sets `HOME` to the user's,
/// which this keeps.
fn native_env(binary: &Path, removed: &[&str]) -> BTreeMap<String, String> {
    let mut env = eevee::env::process_env();
    for name in removed.iter().copied().chain(withheld()) {
        env.remove(name);
    }
    let mut path = binary
        .parent()
        .filter(|folder| folder.is_absolute())
        .map(|folder| vec![folder.to_path_buf()])
        .unwrap_or_default();
    path.extend(std::env::split_paths(&child_path()));
    let path = std::env::join_paths(path)
        .unwrap_or_else(|_| child_path())
        .to_string_lossy()
        .into_owned();
    env.insert("PATH".to_owned(), path);
    env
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
        Effort::Ultra => "ultra",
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

/// An error opening `cli`'s session, before any turn: nothing was sent to the CLI.
fn start_error(cli: Bridged, error: &EeveeError) -> ProviderError {
    match error.kind {
        Kind::CliMissing => ProviderError::NotDispatched {
            category: ProviderErrorCategory::NotInstalled,
        },
        Kind::Sandbox(_) => cli.error("sandbox-refused"),
        _ => rejected(),
    }
}

/// Set once dropped: a session's start, whose future was dropped as its turn was given up, stops
/// waiting on its repo (`repo::Repos::place`).
#[derive(Default)]
struct GivenUp(Arc<AtomicBool>);

impl Drop for GivenUp {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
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
        // What Claude says on stderr when it has no such session.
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
    let questions = match &waiting.asked {
        Asked::Approval => {
            return match response {
                ApprovalResponse::Approved => Ok(Answer::Option("allow".into())),
                ApprovalResponse::Denied => Ok(Answer::Option("deny".into())),
                _ => Err(rejected()),
            };
        }
        // The option that allows or rejects the call once.
        Asked::Permission { allow, reject } => {
            return match response {
                ApprovalResponse::Approved => allow.clone(),
                ApprovalResponse::Denied => reject.clone(),
                _ => None,
            }
            .map(Answer::Option)
            .ok_or_else(rejected);
        }
        // Codex's request takes `accept` or `decline`.
        Asked::CodexApproval => {
            return match response {
                ApprovalResponse::Approved => Ok(Answer::Option("accept".into())),
                ApprovalResponse::Denied => Ok(Answer::Option("decline".into())),
                _ => Err(rejected()),
            };
        }
        // Codex's questions take every question's answers by its id.
        Asked::CodexQuestions(ids) => {
            return match response {
                ApprovalResponse::Answers(answers)
                    if answers.len() == ids.len()
                        && ids.iter().all(|id| answers.contains_key(id)) =>
                {
                    Ok(Answer::Answers(answers))
                }
                _ => Err(rejected()),
            };
        }
        Asked::Questions(questions) => questions,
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

/// One turn's reading of eevee's events, by the CLI's.
enum Mapping {
    Claude(Mapper),
    Devin(acp::DevinMapper),
    Codex(codex::CodexMapper),
}

/// A turn's thread: reads eevee's events into the runtime's, and carries out answers,
/// interrupts, and a stop.
struct Pump {
    /// The turn's events its start read already.
    early: std::collections::VecDeque<Event>,
    turn: Turn,
    inbox: std_mpsc::Receiver<Command>,
    events: mpsc::Sender<Result<ProviderEvent, ProviderError>>,
    terminal: watch::Sender<Option<Result<(), ProviderError>>>,
    stop: Arc<AtomicBool>,
    pending: Arc<Mutex<HashMap<String, Pending>>>,
    mapper: Mapping,
    binding: Weak<Binding>,
    /// Set once the turn failed on something the CLI said: its CLI was stopped, and the
    /// rest of its events go nowhere.
    failed: bool,
    /// The error the turn's `TurnEnded` said, read with its end.
    ended_with: Option<String>,
}

impl Pump {
    fn run(mut self) {
        let mut interrupted = false;
        let mut ended = false;
        // Codex's turn starts with its id, sent once Codex named the turn.
        if let Mapping::Codex(mapper) = &self.mapper {
            self.send(Ok(ProviderEvent::TurnStarted {
                native_turn_id: mapper.turn().to_owned(),
            }));
        }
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
                    Command::Steer { text, reply } => {
                        let _ =
                            reply.send(self.turn.steer(&text).map_err(|error| match error.kind {
                                Kind::Refused => rejected(),
                                Kind::Cancelled => ProviderError::StreamClosed,
                                _ => Bridged::Codex.error("steer-failed"),
                            }));
                    }
                }
            }
            let stopping = self.stop.load(Ordering::Acquire);
            if stopping && !interrupted {
                interrupted = true;
                let _ = self.turn.interrupt();
            }
            let event = match self.early.pop_front() {
                Some(event) => event,
                None => match self.turn.events().recv_timeout(POLL) {
                    Ok(event) => event,
                    Err(std_mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                },
            };
            let ending = matches!(event, Event::TurnEnded { .. });
            if self.failed {
                ended = ending;
                if ending {
                    let _ = self.turn.wait();
                }
                continue;
            }
            if let Event::TurnEnded { error, .. } = &event {
                self.ended_with.clone_from(error);
            }
            let context = context_report(&event);
            let mapped = match &mut self.mapper {
                Mapping::Claude(mapper) => mapper.map(event, None),
                Mapping::Devin(mapper) => mapper.map(event),
                Mapping::Codex(mapper) => mapper.map(event),
            };
            let mut mapped = match mapped {
                Ok(events) => events.into_iter().map(Ok).collect::<Vec<_>>(),
                // A stream the bridge can't read fails the turn: the turn ends with the error,
                // its CLI stopped.
                Err(error) => {
                    self.failed = true;
                    self.terminal.send_replace(Some(Err(error.clone())));
                    self.send(Err(error));
                    // Codex's turn is interrupted, its app-server going on for the other chats.
                    if matches!(self.mapper, Mapping::Codex(_)) {
                        interrupted = true;
                        let _ = self.turn.interrupt();
                    } else if let Some(binding) = self.binding.upgrade() {
                        binding.halt_blocking();
                    }
                    continue;
                }
            };
            if let Some(report) = context {
                mapped.insert(0, Ok(ProviderEvent::ContextUsage { report }));
            }
            let (filed, cancel) = match &mut self.mapper {
                Mapping::Claude(mapper) => (std::mem::take(&mut mapper.pending), Vec::new()),
                Mapping::Devin(mapper) => (
                    std::mem::take(&mut mapper.pending),
                    std::mem::take(&mut mapper.cancel),
                ),
                Mapping::Codex(mapper) => (std::mem::take(&mut mapper.pending), Vec::new()),
            };
            for (pending, event) in filed {
                self.pending.lock().unwrap().insert(pending, event);
            }
            for request in cancel {
                let _ = self.turn.respond(&request, Answer::Cancel);
            }
            if ending {
                ended = true;
                let result = self.end();
                // A stop ends the turn with its stream closed.
                let result = if stopping && result.is_ok() {
                    Err(ProviderError::StreamClosed)
                } else {
                    result
                };
                self.terminal
                    .send_replace(Some(result.as_ref().map(|_| ()).map_err(Clone::clone)));
                mapped.push(result);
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
        // One `devin acp` per turn: Devin is stopped once its turn has ended; the next turn loads the session again. The next turn's start waits for
        // this thread, so it never finds the session being stopped.
        if matches!(self.mapper, Mapping::Devin(_))
            && let Some(binding) = self.binding.upgrade()
        {
            binding.halt_blocking();
        }
    }

    /// How the turn ended, once eevee says it has.
    fn end(&mut self) -> Result<ProviderEvent, ProviderError> {
        let result = self.turn.wait();
        match self.mapper {
            Mapping::Claude(_) => match result {
                Ok(EndReason::Completed) => Ok(ProviderEvent::TurnCompleted),
                Ok(EndReason::Interrupted) => Ok(ProviderEvent::Interrupted),
                Ok(EndReason::Failed) => Err(protocol_error("result-failed-or-deferred")),
                Err(error) => Err(match error.kind {
                    Kind::Cancelled => ProviderError::StreamClosed,
                    kind => eevee_error(kind),
                }),
            },
            Mapping::Devin(_) => {
                let unanswered = !self.pending.lock().unwrap().is_empty();
                acp::end(result, self.ended_with.as_deref(), unanswered)
            }
            Mapping::Codex(_) => codex::end(result),
        }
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

/// What `event` says about the session's context, as eevee-chat's host reads it: the size it
/// holds, a compaction, or the turn's usage so far. A sub-agent's events, which eevee wraps, say
/// nothing about the session's.
fn context_report(event: &Event) -> Option<ContextReport> {
    match event {
        Event::ContextSize {
            used_tokens,
            window_tokens,
        } => Some(ContextReport::Size {
            used: *used_tokens,
            window: *window_tokens,
        }),
        Event::Compacted { .. } => Some(ContextReport::Compacted),
        Event::Usage { tokens, .. } => Some(ContextReport::Turn {
            tokens: tokens.into(),
        }),
        _ => None,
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

    /// `event`'s events for the runtime; `owner` is the sub-agent call it came from. Fails on a
    /// message's text that contradicts what was streamed, and past the bounds on a turn's ids
    /// and text (`MAX_IDENTITIES`, `MAX_TEXT_BYTES`).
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
            // A sub-agent's text isn't the chat's.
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
                        owner: None,
                        asked: Asked::Approval,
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
                        owner: None,
                        asked: Asked::Questions(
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

    /// A tool call `call`, the step or sub-agent `id`.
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
        let started = claude_operations::input(name, &call.input);
        let done = matches!(status, StepStatus::Completed | StepStatus::Failed);
        let operation = if done {
            let mut result = claude_operations::result(
                name,
                &json!({"is_error": status == StepStatus::Failed, "content": call.output}),
            );
            result.title = started.title.clone();
            started.merge(result)
        } else {
            started
        };
        // A file tool that succeeded changed its file;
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

    /// Notes `text` more of message `id`'s, within the turn's bounds.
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

    use super::{EeveeAdapter, remove_old_transcripts};

    /// A turn's start waits for the CLI unless a test shortens it: Claude 30 s, Devin 60 s.
    #[test]
    fn a_start_waits_for_the_cli() {
        let transcripts = std::path::PathBuf::from("transcripts");
        let eevee = EeveeAdapter::claude("claude".into(), None, transcripts.clone());
        assert_eq!(eevee.start_timeout, Duration::from_secs(30));
        let eevee = EeveeAdapter::devin("devin".into(), None, transcripts);
        assert_eq!(eevee.start_timeout, Duration::from_secs(60));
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
