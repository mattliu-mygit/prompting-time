//! Claude chats on eevee's `Session` (`engine.claude = "eevee"` in config.json): the provider
//! trait `claude.rs` implements, with eevee speaking Claude's protocol.
//!
//! - A session is an `eevee::session::Session` at level `ask` with the user's settings,
//!   partial messages, and Claude's settings reported each turn, so a turn reports the model and
//!   effort Claude applied as the native adapter does. `start_session` takes the id eevee chose;
//!   `resume_session` resumes a Claude session id, whichever engine started it.
//! - A turn's `TurnRequest` becomes eevee's `TurnOptions` (effort, context budget). eevee
//!   refuses an effort Claude doesn't apply before the turn's message; on Auto the bridge asks
//!   again once with the effort Claude reported, so Auto still shows a capped effort.
//! - eevee's errors: a refusal before the message, a missing CLI, or a CLI too old is
//!   `NotDispatched`; every other error is `MayHaveDispatched`, so the runtime never retries it.
//! - eevee's blocking `Turn` runs on a blocking thread of its own, which forwards its events
//!   and takes answers and interrupts through a channel, since a `Turn` can't be shared.
//!
//! Where this differs from `claude.rs` is written in the chats-on-eevee design
//! (`docs/superpowers/specs/2026-12-19-chats-on-eevee-design.md`).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc as std_mpsc};
use std::time::Duration;

use async_trait::async_trait;
use eevee::error::{Error as EeveeError, Kind};
use eevee::events::{EndReason, Event, StepStatus, ToolCall};
use eevee::session::{Answer, Session, Turn, TurnOptions};
use eevee::spec::{
    Additions, Agent, ClaudeOptions, Effort, Level, Login, Placement, Profile, RunSpec, Settings,
};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use uuid::Uuid;

use super::claude::{ClaudeAdapter, operations};
use super::process::{EVENT_CHANNEL_CAPACITY, MAX_LINE_BYTES};
use super::{
    ApprovalRequestDetails, ApprovalResponse, NativeAgentStatus, NativeChildStatus,
    ProviderAdapter, ProviderCapabilities, ProviderCapability, ProviderError,
    ProviderErrorCategory, ProviderEvent, ProviderHealth, ProviderId, ProviderSession,
    ProviderTurn, ProviderTurnOwner, ResumeSession, StartSession, TurnRequest, UserInputOption,
    UserInputQuestion, child_path,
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

/// Claude's chats on eevee. Cloning shares its sessions.
#[derive(Clone)]
pub struct EeveeClaudeAdapter {
    inner: Arc<Inner>,
}

struct Inner {
    binary: PathBuf,
    model: Option<String>,
    /// Where eevee writes each session's transcript.
    transcripts: PathBuf,
    sessions: Mutex<HashMap<String, Arc<Binding>>>,
    stopped: AtomicBool,
}

struct Binding {
    conversation: ConversationId,
    workspace: PathBuf,
    session: Arc<Session>,
    /// Set while a turn starts, so a second start on the session is refused.
    starting: AtomicBool,
    active: Mutex<Option<Arc<Active>>>,
}

/// A running turn: its thread, and what the adapter's calls send it.
struct Active {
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

    /// Stops the turn (eevee interrupts it and stops its Claude) and waits for its thread.
    async fn stop(&self) {
        self.stop.store(true, Ordering::Release);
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
            }),
        }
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
                settings: Settings::User,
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
        let spec = self.spec(workspace.clone());
        let session = tokio::task::spawn_blocking(move || match resume {
            Some(id) => Session::resume(&spec, &id),
            None => Session::start(&spec),
        })
        .await
        .map_err(|_| protocol_error("session-start-stopped"))?
        .map_err(|error| start_error(&error))?;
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
                        conversation,
                        workspace,
                        session: Arc::new(session),
                        starting: AtomicBool::new(false),
                        active: Mutex::new(None),
                    }),
                );
            }
        }
        Ok(claude_session(id))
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

    fn active_turns(&self) -> Vec<Arc<Active>> {
        self.inner
            .sessions
            .lock()
            .unwrap()
            .values()
            .filter_map(|binding| binding.active.lock().unwrap().clone())
            .collect()
    }
}

/// Clears a binding's `starting` mark however the start ends, its future dropped included.
struct Starting<'a>(&'a AtomicBool);

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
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

    /// The native adapter's check (version and login); eevee refuses a Claude older than it
    /// runs when the session starts.
    async fn health(&self) -> Result<ProviderHealth, ProviderError> {
        ClaudeAdapter::new(self.inner.binary.clone()).health().await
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
        if request.prompt.len() > MAX_LINE_BYTES {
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
        let _starting = Starting(&binding.starting);
        let previous = binding.active.lock().unwrap().take();
        if let Some(previous) = previous {
            previous.stop().await;
        }
        let eevee_session = Arc::clone(&binding.session);
        let prompt = request.prompt;
        // Dropping this future leaves the blocking start running; the turn it returns is then
        // dropped, which interrupts it.
        let (turn, thinking) = tokio::task::spawn_blocking(move || {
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
            Ok::<_, ProviderError>((turn, thinking(&eevee_session)))
        })
        .await
        .map_err(|_| protocol_error("start-worker-stopped"))??;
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
        };
        let active = Arc::new(Active {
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
            active.stop.store(true, Ordering::Release);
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

    async fn shutdown(&self) -> Result<(), ProviderError> {
        self.inner.stopped.store(true, Ordering::Release);
        let active = self.active_turns();
        for turn in &active {
            turn.stop.store(true, Ordering::Release);
        }
        for turn in active {
            turn.stop().await;
        }
        Ok(())
    }

    fn force_shutdown(&self) {
        self.inner.stopped.store(true, Ordering::Release);
        for active in self.active_turns() {
            active.stop.store(true, Ordering::Release);
        }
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
        _ => rejected(),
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
        Kind::Refused if options.effort.is_some() => unsupported_thinking(),
        Kind::Refused => rejected(),
        Kind::CliMissing => ProviderError::NotDispatched {
            category: ProviderErrorCategory::NotInstalled,
        },
        Kind::CliVersion => rejected(),
        _ if error.message.contains("couldn't resume the session") => {
            protocol_error("native-session-missing-start-new-conversation")
        }
        kind => protocol_error(&format!("eevee-{kind}")),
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
            let mut mapped = self.mapper.map(event, None);
            if ending {
                ended = true;
                let result = match self.turn.wait() {
                    Ok(EndReason::Completed) => Ok(ProviderEvent::TurnCompleted),
                    Ok(EndReason::Interrupted) => Ok(ProviderEvent::Interrupted),
                    Ok(EndReason::Failed) => Err(protocol_error("result-failed-or-deferred")),
                    Err(error) => Err(match error.kind {
                        Kind::Cancelled => ProviderError::StreamClosed,
                        kind => protocol_error(&format!("eevee-{kind}")),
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
        if !ended {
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
    /// Each message's text the runtime has had so far.
    texts: HashMap<String, String>,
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
            tools: HashMap::new(),
            agent_parent: HashMap::new(),
            tasks: HashMap::new(),
            pending: Vec::new(),
        }
    }

    /// `event`'s events for the runtime; `owner` is the sub-agent call it came from.
    fn map(
        &mut self,
        event: Event,
        owner: Option<&str>,
    ) -> Vec<Result<ProviderEvent, ProviderError>> {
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
                self.texts
                    .entry(message_id.clone())
                    .or_default()
                    .push_str(&text);
                events.push(ProviderEvent::AssistantMessageDelta {
                    native_item_id: message_id,
                    content: text,
                });
            }
            Event::Message { message_id, text } if owner.is_none() => {
                let sent = self.texts.entry(message_id.clone()).or_default();
                if let Some(rest) = text.strip_prefix(sent.as_str())
                    && !rest.is_empty()
                {
                    events.push(ProviderEvent::AssistantMessageDelta {
                        native_item_id: message_id,
                        content: rest.to_owned(),
                    });
                    *sent = text;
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
            ),
            Event::SubAgent {
                agent_id,
                status,
                call: Some(call),
                ..
            } => {
                self.agent_parent
                    .entry(agent_id.clone())
                    .or_insert_with(|| owner.map(str::to_owned));
                self.tool(&mut events, agent_id, call, status, false, owner);
            }
            Event::SubAgentEvent { agent_id, event } => {
                return self.map(*event, Some(&agent_id));
            }
            Event::Raw { value, .. } => self.raw(&mut events, &value, owner),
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
        events.into_iter().map(Ok).collect()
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
    ) {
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
    }

    /// What eevee keeps as Claude wrote it: sub-agent tasks and compaction's other states.
    fn raw(&mut self, events: &mut Vec<ProviderEvent>, value: &Value, owner: Option<&str>) {
        if value["type"] != "system" {
            return;
        }
        match value["subtype"].as_str() {
            Some(subtype @ ("task_started" | "task_notification")) => {
                let (Some(task), Some(call)) =
                    (value["task_id"].as_str(), value["tool_use_id"].as_str())
                else {
                    return;
                };
                let status = if subtype == "task_started" {
                    NativeAgentStatus::Running
                } else {
                    match value["status"].as_str() {
                        Some("completed") => NativeAgentStatus::Completed,
                        Some("failed") => NativeAgentStatus::Errored,
                        Some("stopped") => NativeAgentStatus::Interrupted,
                        _ => return,
                    }
                };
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
            Some("status") if owner.is_none() && value["status"].is_null() => {
                events.push(self.compaction(if value["compact_result"] == "failed" {
                    CompactionPhase::Failed
                } else {
                    CompactionPhase::Cleared
                }));
            }
            _ => {}
        }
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
