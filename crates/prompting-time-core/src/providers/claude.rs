//! Claude's stdio protocol, with one owned process per active turn.
//!
//! Bindings are retained for this adapter's lifetime (at most 4096). After restart the runtime's
//! persisted binding is trusted; a missing native transcript fails closed and requires a new
//! conversation. In particular, initialize without a first prompt does not create a transcript.
//! Claude exposes session and message IDs, but not a turn ID: TurnStarted uses our generation UUID.

mod protocol;

pub(crate) use protocol::{MAX_IDENTITIES, MAX_TEXT_BYTES, operations};

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

use super::process::{
    EVENT_CHANNEL_CAPACITY, JsonLineProcess, JsonLineSender, JsonLineShutdown, MAX_LINE_BYTES,
};
use super::provider_command;
use super::{
    ApprovalResponse, ProviderAdapter, ProviderCapabilities, ProviderCapability, ProviderError,
    ProviderErrorCategory, ProviderEvent, ProviderHealth, ProviderId, ProviderSession,
    ProviderTurn, ProviderTurnOwner, ResumeSession, StartSession, TurnRequest,
};
use crate::context_budget::ContextBudget;
use crate::domain::ConversationId;
use crate::thinking::{ThinkingConfiguration, ThinkingDecision, ThinkingPreference};
use protocol::{PendingControl, Protocol};

const MAX_SESSION_BINDINGS: usize = 4096;
// Each retained input is limited to 64 KiB by protocol.rs: at most 8 MiB pending per turn.
// Answered entries retain only identities; original payloads are released at response reservation.
const MAX_CONTROLS: usize = 128;
/// How long a turn's start waits for Claude to initialize, report its settings, and take the
/// message (the eevee bridge's start waits as long), and how long each later write may take.
pub(crate) const OPERATION_TIMEOUT: Duration = Duration::from_secs(30);
const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long each of health's `claude --version` and `claude auth status` may take: Claude, a Node
/// program, can take over 5 s to start on a loaded Mac.
const INSPECTION_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_MODELS: usize = 256;

#[derive(Clone)]
pub struct ClaudeAdapter {
    inner: Arc<AdapterInner>,
    pub(super) start_timeout: Duration,
}

struct AdapterInner {
    binary: PathBuf,
    model: Option<String>,
    sessions: Mutex<HashMap<String, Arc<Binding>>>,
    stopped: AtomicBool,
}

struct Binding {
    conversation: ConversationId,
    workspace: PathBuf,
    dispatched: Arc<AtomicBool>,
    active: Mutex<Option<Arc<ActiveTurn>>>,
}

struct ActiveTurn {
    shared: Arc<TurnState>,
    worker: AsyncMutex<Option<JoinHandle<Result<(), ProviderError>>>>,
}

// The worker holds this state, not the ActiveTurn that owns its join handle.
struct TurnState {
    generation: String,
    thinking: ThinkingDecision,
    context_budget: ContextBudget,
    sender: JsonLineSender,
    process_shutdown: JsonLineShutdown,
    stop: watch::Sender<bool>,
    terminal: watch::Sender<Option<Result<(), ProviderError>>>,
    controls: Mutex<HashMap<String, PendingControl>>,
    interrupt_sent: AtomicBool,
    start_timeout: Duration,
}

impl TurnState {
    fn stop(&self) {
        self.stop.send_replace(true);
        self.process_shutdown.request();
    }
}

struct CancelOnDrop(Option<Arc<TurnState>>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(state) = &self.0 {
            state.stop();
        }
    }
}

impl ActiveTurn {
    async fn stop(&self) -> Result<(), ProviderError> {
        self.shared.stop();
        let mut slot = self.worker.lock().await;
        let result = match slot.as_mut() {
            Some(worker) => worker.await.map_err(|_| protocol_error("worker-stopped"))?,
            None => return Ok(()),
        };
        slot.take();
        result
    }
}

struct TurnOwner(Arc<ActiveTurn>);

impl Drop for TurnOwner {
    fn drop(&mut self) {
        self.0.shared.stop();
    }
}

#[async_trait]
impl ProviderTurnOwner for TurnOwner {
    async fn shutdown(self: Box<Self>) -> Result<(), ProviderError> {
        self.0.stop().await
    }
}

impl Drop for AdapterInner {
    fn drop(&mut self) {
        for binding in self.sessions.lock().unwrap().values() {
            if let Some(active) = binding.active.lock().unwrap().as_ref() {
                active.shared.stop();
            }
        }
    }
}

impl ClaudeAdapter {
    pub fn new(binary: PathBuf) -> Self {
        Self::with_model(binary, None)
    }

    /// `model` is a name `claude --model` takes, such as `sonnet`; None keeps Claude Code's
    /// default.
    pub fn with_model(binary: PathBuf, model: Option<String>) -> Self {
        Self {
            inner: Arc::new(AdapterInner {
                binary,
                model,
                sessions: Mutex::new(HashMap::new()),
                stopped: AtomicBool::new(false),
            }),
            start_timeout: OPERATION_TIMEOUT,
        }
    }

    /// How long a turn's start waits for Claude, `OPERATION_TIMEOUT` unless tests shorten it.
    pub fn with_start_timeout(mut self, limit: Duration) -> Self {
        self.start_timeout = limit;
        self
    }

    fn bind(
        &self,
        native_id: String,
        request: StartSession,
        dispatched: bool,
    ) -> Result<ProviderSession, ProviderError> {
        if Uuid::parse_str(&native_id).is_err() {
            return Err(rejected());
        }
        let workspace = request
            .working_directory
            .canonicalize()
            .map_err(|_| rejected())?;
        if !workspace.is_dir() {
            return Err(rejected());
        }
        let mut sessions = self.inner.sessions.lock().unwrap();
        if self.inner.stopped.load(Ordering::Acquire) {
            return Err(rejected());
        }
        if let Some(binding) = sessions.get(&native_id) {
            if binding.conversation != request.conversation_id || binding.workspace != workspace {
                return Err(rejected());
            }
        } else {
            if sessions.len() >= MAX_SESSION_BINDINGS {
                return Err(protocol_error(
                    "session-binding-capacity-create-new-adapter",
                ));
            }
            sessions.insert(
                native_id.clone(),
                Arc::new(Binding {
                    conversation: request.conversation_id,
                    workspace,
                    dispatched: Arc::new(AtomicBool::new(dispatched)),
                    active: Mutex::new(None),
                }),
            );
        }
        Ok(ProviderSession {
            provider: ProviderId::Claude,
            native_id,
            native_group_id: None,
        })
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

    fn active(&self, session: &ProviderSession) -> Result<Arc<ActiveTurn>, ProviderError> {
        let binding = self.binding(session)?;
        let active = binding
            .active
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(rejected)?;
        if *active.shared.stop.borrow() || active.shared.terminal.borrow().is_some() {
            return Err(rejected());
        }
        Ok(active)
    }

    fn active_turns(&self) -> Vec<Arc<ActiveTurn>> {
        self.inner
            .sessions
            .lock()
            .unwrap()
            .values()
            .filter_map(|binding| binding.active.lock().unwrap().clone())
            .collect()
    }
}

#[async_trait]
impl ProviderAdapter for ClaudeAdapter {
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

    async fn health(&self) -> Result<ProviderHealth, ProviderError> {
        let unavailable = |category: &str| {
            Ok(ProviderHealth::Unavailable {
                category: category.into(),
            })
        };
        let version = match inspect(&self.inner.binary, &["--version"]).await {
            Ok((bytes, true)) => String::from_utf8_lossy(&bytes)
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_owned(),
            _ => return unavailable("claude-not-installed-or-inspection-failed"),
        };
        let parts: Vec<_> = version.split('.').map(str::parse::<u32>).collect();
        if !matches!(parts.as_slice(), [Ok(2), Ok(minor), Ok(patch)] if (*minor, *patch) >= (1, 205))
        {
            return unavailable("claude-requires-major-2-version-2.1.205-or-newer");
        }
        let auth = match inspect(&self.inner.binary, &["auth", "status", "--json"]).await {
            Ok((bytes, success)) => serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|value| value.get("loggedIn").and_then(Value::as_bool))
                .filter(|logged_in| success || !logged_in),
            Err(_) => None,
        };
        match auth {
            Some(true) => Ok(ProviderHealth::Healthy { version }),
            Some(false) => unavailable("claude-login-required-run-claude-auth-login"),
            None => unavailable("claude-auth-status-unavailable-run-claude-auth-login"),
        }
    }

    async fn start_session(&self, request: StartSession) -> Result<ProviderSession, ProviderError> {
        self.bind(Uuid::now_v7().to_string(), request, false)
    }

    async fn resume_session(
        &self,
        native_id: &str,
        request: ResumeSession,
    ) -> Result<ProviderSession, ProviderError> {
        self.bind(
            native_id.into(),
            StartSession {
                context_budget: request.context_budget,
                conversation_id: request.conversation_id,
                working_directory: request.working_directory,
                remote: request.remote,
            },
            true,
        )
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
        if request.context_budget.requested_tokens().is_some() {
            // The process-local settings/environment contracts were audited for these exact CLIs.
            // Inspect version only: a turn must not add an authentication probe.
            let (version, success) = inspect(&self.inner.binary, &["--version"])
                .await
                .map_err(|_| unsupported_context_budget())?;
            if !success
                || !matches!(
                    String::from_utf8_lossy(&version).split_whitespace().next(),
                    Some("2.1.205" | "2.1.286")
                )
            {
                return Err(unsupported_context_budget());
            }
        }
        request
            .thinking
            .preference
            .validate()
            .map_err(|_| unsupported_thinking())?;
        match (
            &request.thinking.preference,
            &request.thinking.requested_effort,
        ) {
            (ThinkingPreference::ProviderDefault, None) => {}
            (ThinkingPreference::Manual { level }, Some(requested)) if level == requested => {}
            (ThinkingPreference::Auto, Some(level)) => {
                ThinkingPreference::Manual {
                    level: level.clone(),
                }
                .validate()
                .map_err(|_| unsupported_thinking())?;
            }
            _ => return Err(unsupported_thinking()),
        }
        let prompt = json!({"type":"user", "message":{"role":"user", "content":request.prompt},
            "parent_tool_use_id":null, "session_id":session.native_id});
        if serde_json::to_vec(&prompt).map_err(|_| rejected())?.len() > MAX_LINE_BYTES {
            return Err(rejected());
        }
        let binding = self.binding(session)?;
        let previous = binding.active.lock().unwrap().clone();
        if let Some(previous) = previous {
            if !*previous.shared.stop.borrow() && previous.shared.terminal.borrow().is_none() {
                return Err(rejected());
            }
            previous.stop().await?;
        }
        let (events, receiver) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        let (ready, started) = oneshot::channel();
        let active = {
            let mut slot = binding.active.lock().unwrap();
            if self.inner.stopped.load(Ordering::Acquire) {
                return Err(rejected());
            }
            if let Some(active) = slot.as_ref()
                && !*active.shared.stop.borrow()
                && active.shared.terminal.borrow().is_none()
            {
                return Err(rejected());
            }
            let mut command = provider_command(&self.inner.binary);
            command
                .args([
                    "--print",
                    "--input-format",
                    "stream-json",
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--include-partial-messages",
                    "--no-chrome",
                    "--permission-mode",
                    "default",
                    "--permission-prompt-tool",
                    "stdio",
                    "--setting-sources=",
                    "--strict-mcp-config",
                    "--mcp-config",
                    r#"{"mcpServers":{}}"#,
                ])
                .arg(format!(
                    "--{}={}",
                    if binding.dispatched.load(Ordering::Acquire) {
                        "resume"
                    } else {
                        "session-id"
                    },
                    session.native_id
                ))
                .current_dir(&binding.workspace)
                .env_remove("CLAUDECODE")
                .env("CLAUDE_CODE_ENTRYPOINT", "prompting-time");
            if let Some(model) = &self.inner.model {
                command.arg("--model").arg(model);
            }
            // --effort can persist Claude launch preferences. Override only this child; a
            // subsequent Provider default turn inherits the original parent environment.
            if let Some(level) = &request.thinking.requested_effort {
                command.env("CLAUDE_CODE_EFFORT_LEVEL", level);
            }
            if let Some(tokens) = request.context_budget.requested_tokens() {
                // Mirror these narrow child overrides in settings because native startup can
                // reapply legacy/settings env. Provider default omits both on its fresh process.
                let env = json!({"DISABLE_COMPACT":"0","DISABLE_AUTO_COMPACT":"0","CLAUDE_CODE_AUTO_COMPACT_WINDOW":""});
                command.arg("--settings").arg(
                    json!({"autoCompactEnabled":true,"autoCompactWindow":tokens,"env":env})
                        .to_string(),
                );
                command
                    .env("DISABLE_COMPACT", "0")
                    .env("DISABLE_AUTO_COMPACT", "0")
                    .env("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "");
            }
            let process = JsonLineProcess::spawn(command)?;
            let (stop, _) = watch::channel(false);
            let (terminal, _) = watch::channel(None);
            let shared = Arc::new(TurnState {
                generation: Uuid::now_v7().to_string(),
                thinking: request.thinking,
                context_budget: request.context_budget,
                sender: process.sender(),
                process_shutdown: process.shutdown_handle(),
                stop,
                terminal,
                controls: Mutex::new(HashMap::new()),
                interrupt_sent: AtomicBool::new(false),
                start_timeout: self.start_timeout,
            });
            let worker = tokio::spawn(run_turn(
                process,
                Arc::clone(&shared),
                session.native_id.clone(),
                Arc::clone(&binding.dispatched),
                prompt,
                events,
                ready,
            ));
            let active = Arc::new(ActiveTurn {
                shared,
                worker: AsyncMutex::new(Some(worker)),
            });
            *slot = Some(Arc::clone(&active));
            active
        };
        let mut guard = CancelOnDrop(Some(Arc::clone(&active.shared)));
        match started
            .await
            .map_err(|_| protocol_error("start-worker-stopped"))?
        {
            Ok(configuration) => {
                guard.0.take();
                Ok(ProviderTurn::new(receiver, TurnOwner(active)).with_thinking(configuration))
            }
            Err(error) => {
                active.stop().await?;
                Err(error)
            }
        }
    }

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
        let value = {
            let mut controls = active.shared.controls.lock().unwrap();
            let pending = controls.get_mut(request_id).ok_or_else(rejected)?;
            if pending.claimed {
                return Err(rejected());
            }
            let value = pending.response(response)?;
            // Reserve before any enqueue. Cancellation after this point never restores pending.
            pending.claimed = true;
            pending.release_input();
            value
        };
        let mut guard = CancelOnDrop(Some(Arc::clone(&active.shared)));
        write(
            &active.shared.sender,
            &value,
            Instant::now() + OPERATION_TIMEOUT,
        )
        .await?;
        if let Some(control) = active.shared.controls.lock().unwrap().get_mut(request_id) {
            control.written = true;
        }
        guard.0.take();
        Ok(())
    }

    async fn interrupt(
        &self,
        session: &ProviderSession,
        active_turn: &str,
    ) -> Result<(), ProviderError> {
        let active = self.active(session)?;
        if active.shared.generation != active_turn
            || active.shared.interrupt_sent.swap(true, Ordering::AcqRel)
        {
            return Err(rejected());
        }
        let mut guard = CancelOnDrop(Some(Arc::clone(&active.shared)));
        let deadline = Instant::now() + INTERRUPT_TIMEOUT;
        let mut terminal = active.shared.terminal.subscribe();
        let result = async {
            write(&active.shared.sender, &json!({"type":"control_request", "request_id":format!("interrupt:{active_turn}"), "request":{"subtype":"interrupt"}}), deadline).await?;
            loop {
                if let Some(result) = terminal.borrow().clone() { return result; }
                timeout_at(deadline, terminal.changed()).await.map_err(|_| protocol_error("interrupt-terminal-timeout"))?.map_err(|_| protocol_error("interrupt-owner-stopped"))?;
            }
        }.await;
        active.stop().await?;
        guard.0.take();
        result
    }

    async fn shutdown(&self) -> Result<(), ProviderError> {
        self.inner.stopped.store(true, Ordering::Release);
        let active = self.active_turns();
        for turn in &active {
            turn.shared.stop();
        }
        let mut result = Ok(());
        for turn in active {
            if let Err(error) = turn.stop().await {
                result = Err(error);
            }
        }
        result
    }

    fn force_shutdown(&self) {
        self.inner.stopped.store(true, Ordering::Release);
        for active in self.active_turns() {
            active.shared.stop();
        }
    }
}

async fn inspect(binary: &PathBuf, args: &[&str]) -> Result<(Vec<u8>, bool), ProviderError> {
    let mut child = provider_command(binary)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| protocol_error("inspection-unavailable"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| protocol_error("inspection-stdout"))?
        .take(16 * 1024 + 1);
    let operation = async {
        let mut bytes = Vec::new();
        stdout
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| protocol_error("inspection-read"))?;
        if bytes.len() > 16 * 1024 {
            return Err(protocol_error("inspection-output-limit"));
        }
        // auth status may return nonzero for a valid loggedIn=false response.
        let status = child
            .wait()
            .await
            .map_err(|_| protocol_error("inspection-exit"))?;
        Ok((bytes, status.success()))
    };
    let result = timeout_at(Instant::now() + INSPECTION_TIMEOUT, operation)
        .await
        .unwrap_or_else(|_| Err(protocol_error("inspection-timeout")));
    if result.is_err() {
        let _ = child.kill().await;
    }
    result
}

async fn write(
    sender: &JsonLineSender,
    value: &Value,
    deadline: Instant,
) -> Result<(), ProviderError> {
    timeout_at(deadline, sender.send(value))
        .await
        .map_err(|_| protocol_error("control-write-timeout"))?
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

fn validate_context_budget(settings: &Value, budget: ContextBudget) -> Result<(), ProviderError> {
    let Some(tokens) = budget.requested_tokens() else {
        return Ok(());
    };
    let effective = &settings["effective"];
    let env = &effective["env"];
    let valid_errors = match settings.get("errors") {
        None => true,
        Some(Value::Array(errors)) => errors.is_empty(),
        _ => false,
    };
    if effective["autoCompactEnabled"].as_bool() != Some(true)
        || effective["autoCompactWindow"].as_u64() != Some(u64::from(tokens))
        || env["DISABLE_COMPACT"].as_str() != Some("0")
        || env["DISABLE_AUTO_COMPACT"].as_str() != Some("0")
        || env["CLAUDE_CODE_AUTO_COMPACT_WINDOW"].as_str() != Some("")
        || !valid_errors
    {
        return Err(unsupported_context_budget());
    }
    Ok(())
}

// Initialize and get_settings include account/settings data. Only these allowlisted, bounded
// capability fields survive startup; neither raw response is retained in the turn or audit.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EffortModel {
    value: Option<String>,
    resolved_model: Option<String>,
    supports_effort: Option<bool>,
    supported_effort_levels: Option<Vec<String>>,
}

fn effort_models(response: &Value) -> Result<Vec<EffortModel>, ProviderError> {
    let entries = response["models"]
        .as_array()
        .ok_or_else(unsupported_thinking)?;
    if entries.is_empty() || entries.len() > MAX_MODELS {
        return Err(unsupported_thinking());
    }
    entries
        .iter()
        .map(|entry| {
            let model: EffortModel =
                serde_json::from_value(entry.clone()).map_err(|_| unsupported_thinking())?;
            for name in [&model.value, &model.resolved_model].into_iter().flatten() {
                if name.is_empty() || name.len() > 256 {
                    return Err(unsupported_thinking());
                }
            }
            if let Some(levels) = &model.supported_effort_levels {
                ThinkingConfiguration {
                    model: "metadata".into(),
                    supported_efforts: levels.clone(),
                    configured_effort: None,
                }
                .validate()
                .map_err(|_| unsupported_thinking())?;
            }
            Ok(model)
        })
        .collect()
}

fn thinking_configuration(
    models: Vec<EffortModel>,
    settings: &Value,
    decision: &ThinkingDecision,
) -> Result<ThinkingConfiguration, ProviderError> {
    let applied = &settings["applied"];
    let model = applied["model"].as_str().ok_or_else(unsupported_thinking)?;
    let configured_effort = match applied.get("effort") {
        Some(Value::Null) => None,
        Some(Value::String(level)) => Some(level.clone()),
        _ => return Err(unsupported_thinking()),
    };
    let mut supported: Option<Vec<String>> = None;
    for entry in models
        .into_iter()
        .filter(|entry| entry.resolved_model.as_deref().or(entry.value.as_deref()) == Some(model))
    {
        let mut levels = match (entry.supports_effort, entry.supported_effort_levels) {
            (Some(true), Some(levels)) if !levels.is_empty() => levels,
            (Some(false), None) => Vec::new(),
            (Some(false), Some(levels)) if levels.is_empty() => levels,
            _ => return Err(unsupported_thinking()),
        };
        // Several native aliases can resolve to the active model. Accept agreement, but never
        // guess between conflicting capability records. Preserve native ordering for display.
        if let Some(previous) = &supported {
            let mut sorted_previous: Vec<String> = previous.clone();
            sorted_previous.sort();
            levels.sort();
            if levels != sorted_previous {
                return Err(unsupported_thinking());
            }
        } else {
            supported = Some(levels);
        }
    }
    let configuration = ThinkingConfiguration {
        model: model.into(),
        supported_efforts: supported.ok_or_else(unsupported_thinking)?,
        configured_effort,
    };
    configuration
        .validate()
        .map_err(|_| unsupported_thinking())?;
    if configuration
        .configured_effort
        .as_ref()
        .is_some_and(|level| !configuration.supported_efforts.contains(level))
    {
        return Err(unsupported_thinking());
    }
    if let ThinkingPreference::Manual { level } = &decision.preference
        && (!configuration.supported_efforts.contains(level)
            || configuration.configured_effort.as_ref() != Some(level))
    {
        return Err(unsupported_thinking());
    }
    // Auto reports the native applied effort honestly, including model or organization caps.
    Ok(configuration)
}

async fn run_turn(
    mut process: JsonLineProcess,
    state: Arc<TurnState>,
    session: String,
    dispatched: Arc<AtomicBool>,
    prompt: Value,
    events: mpsc::Sender<Result<ProviderEvent, ProviderError>>,
    ready: oneshot::Sender<Result<ThinkingConfiguration, ProviderError>>,
) -> Result<(), ProviderError> {
    let mut stop = state.stop.subscribe();
    let mut ready = Some(ready);
    let run = async {
        let deadline = Instant::now() + state.start_timeout;
        let init_id = format!("initialize:{}", state.generation);
        write(&state.sender, &json!({"type":"control_request","request_id":init_id,"request":{"subtype":"initialize","hooks":null,"forwardSubagentText":true}}), deadline).await?;
        let models = loop {
            let value = timeout_at(deadline, process.recv())
                .await
                .map_err(|_| protocol_error("initialize-timeout"))?
                .ok_or(ProviderError::StreamClosed)??;
            protocol::validate_session(&value, &session)?;
            if value["type"] == "control_response" && value["response"]["request_id"] == init_id {
                if value["response"]["subtype"] != "success" {
                    return Err(protocol_error("initialize-rejected"));
                }
                break effort_models(&value["response"]["response"])?;
            }
            if value["type"] == "system" && value["subtype"] == "commands_changed" {
                protocol::validate_system_advisory(&value, &session)?;
                continue;
            }
            if value["type"] != "system" || value["subtype"] != "init" {
                return Err(protocol_error("unexpected-initialize-envelope"));
            }
        };
        let settings_id = format!("get_settings:{}", state.generation);
        write(&state.sender, &json!({"type":"control_request","request_id":settings_id,"request":{"subtype":"get_settings"}}), deadline).await?;
        let configuration = loop {
            let value = timeout_at(deadline, process.recv())
                .await
                .map_err(|_| protocol_error("settings-timeout"))?
                .ok_or(ProviderError::StreamClosed)??;
            protocol::validate_session(&value, &session)?;
            if value["type"] == "control_response" && value["response"]["request_id"] == settings_id
            {
                if value["response"]["subtype"] != "success" {
                    return Err(if state.context_budget.requested_tokens().is_some() {
                        unsupported_context_budget()
                    } else {
                        unsupported_thinking()
                    });
                }
                validate_context_budget(&value["response"]["response"], state.context_budget)?;
                break thinking_configuration(
                    models,
                    &value["response"]["response"],
                    &state.thinking,
                )?;
            }
            if value["type"] == "system" && value["subtype"] == "commands_changed" {
                protocol::validate_system_advisory(&value, &session)?;
                continue;
            }
            if value["type"] != "system" || value["subtype"] != "init" {
                return Err(protocol_error("unexpected-settings-envelope"));
            }
        };
        // From this point a prompt might reach the native process. Never retry it as Fresh.
        dispatched.store(true, Ordering::Release);
        write(&state.sender, &prompt, deadline).await?;
        events
            .send(Ok(ProviderEvent::TurnStarted {
                native_turn_id: state.generation.clone(),
            }))
            .await
            .map_err(|_| ProviderError::StreamClosed)?;
        if let Some(ready) = ready.take() {
            let _ = ready.send(Ok(configuration));
        }
        let mut protocol = Protocol::new(session.clone());
        loop {
            let value = process.recv().await.ok_or(ProviderError::StreamClosed)??;
            protocol::validate_session(&value, &session)?;
            match value["type"].as_str() {
                Some("control_request") => {
                    let native_id = protocol::required_id(&value, "request_id")?;
                    let request_id = format!("{}:{native_id}", state.generation);
                    let (mut pending, event, reply) =
                        protocol::control(&value, request_id.clone())?;
                    if pending.claimed {
                        pending.release_input();
                    }
                    {
                        let mut controls = state.controls.lock().unwrap();
                        if controls.len() >= MAX_CONTROLS
                            || controls.contains_key(&request_id)
                            || pending.tool_use_id.as_ref().is_some_and(|tool| {
                                controls
                                    .values()
                                    .any(|control| control.tool_use_id.as_ref() == Some(tool))
                            })
                        {
                            return Err(protocol_error("control-capacity-or-duplicate"));
                        }
                        controls.insert(request_id.clone(), pending);
                    }
                    if let Some(reply) = reply {
                        write(&state.sender, &reply, Instant::now() + OPERATION_TIMEOUT).await?;
                        if let Some(control) = state.controls.lock().unwrap().get_mut(&request_id) {
                            control.written = true;
                        }
                    }
                    if let Some(event) = event {
                        events
                            .send(Ok(event))
                            .await
                            .map_err(|_| ProviderError::StreamClosed)?;
                    }
                }
                Some("control_cancel_request") => {
                    let native_id = protocol::required_id(&value, "request_id")?;
                    let key = format!("{}:{native_id}", state.generation);
                    if state
                        .controls
                        .lock()
                        .unwrap()
                        .get(&key)
                        .is_some_and(|request| !request.written)
                    {
                        return Err(protocol_error("active-question-withdrawn-turn-stopped"));
                    }
                }
                Some("control_response") => {
                    if value["response"]["request_id"] != format!("interrupt:{}", state.generation)
                        || !state.interrupt_sent.load(Ordering::Acquire)
                        || value["response"]["subtype"] != "success"
                    {
                        return Err(protocol_error("unexpected-control-response"));
                    }
                }
                _ => {
                    for event in protocol.normalize(value)? {
                        let terminal = event.is_terminal();
                        if terminal {
                            if state
                                .controls
                                .lock()
                                .unwrap()
                                .values()
                                .any(|control| !control.claimed)
                                && event != ProviderEvent::Interrupted
                            {
                                return Err(protocol_error("result-with-pending-control"));
                            }
                            state.terminal.send_replace(Some(Ok(())));
                        }
                        events
                            .send(Ok(event))
                            .await
                            .map_err(|_| ProviderError::StreamClosed)?;
                        if terminal {
                            return Ok(());
                        }
                    }
                }
            }
        }
    };
    let result = tokio::select! {
        biased;
        _ = async { if !*stop.borrow() { let _ = stop.changed().await; } } => Err(ProviderError::StreamClosed),
        result = run => result,
    };
    let result = result.map_err(|error| {
        let stderr = String::from_utf8_lossy(&process.stderr_snapshot()).to_lowercase();
        if stderr.contains("no conversation found")
            || stderr.contains("no session found")
            || stderr.contains("session not found")
        {
            protocol_error("native-session-missing-start-new-conversation")
        } else {
            error
        }
    });
    if let Err(error) = &result {
        state.terminal.send_replace(Some(Err(error.clone())));
        if let Some(ready) = ready.take() {
            let _ = ready.send(Err(error.clone()));
        }
        if !*stop.borrow() {
            tokio::select! { _ = stop.changed() => {}, _ = events.send(Err(error.clone())) => {} }
        }
    }
    // The canonical stream closes before waiting for native EOF: Claude remains interactive.
    drop(events);
    state.controls.lock().unwrap().clear();
    process.shutdown().await
}
