//! Devin's ACP server (`devin acp`, the Agent Client Protocol over stdio), with one owned process
//! per active turn and one short-lived process to create each session.
//!
//! Devin names a session when it creates it, so `start_session` runs `session/new`, asking Devin
//! to keep the session before its first prompt, and each turn loads it with `session/load`. The
//! replayed history `session/load` streams is discarded. Bindings are retained for this adapter's
//! lifetime (at most 4096); after restart the runtime's persisted binding is trusted, and a session
//! Devin no longer has fails the turn.
//!
//! The model is `devin acp --model`, from Prompting Time's config file, else Devin's default. Its
//! effort is part of Devin's model name, so only Auto and Provider default thinking are accepted
//! and neither changes anything. Devin compacts its own context: the conversation's context budget
//! is accepted but not sent. Session updates Prompting Time doesn't show, such as plans, usage, and
//! Devin's own `_meta` extensions, are discarded; only text, tool calls, and permission requests
//! reach the timeline. Devin loads the user's own Devin config, rules, and MCP servers.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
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
    ApprovalRequestDetails, ApprovalResponse, FileChangeApprovalDetail, FileChangeKind,
    ProviderAdapter, ProviderCapabilities, ProviderCapability, ProviderError,
    ProviderErrorCategory, ProviderEvent, ProviderHealth, ProviderId, ProviderSession,
    ProviderTurn, ProviderTurnOwner, ResumeSession, StartSession, TurnRequest,
};
use crate::domain::{ConversationId, MutationState};
use crate::thinking::{ThinkingConfiguration, ThinkingPreference};
use crate::tool_operation::{ToolOperation, ToolOperationStatus};

const MAX_SESSION_BINDINGS: usize = 4096;
pub(super) const MAX_CONTROLS: usize = 128;
pub(super) const MAX_TOOLS: usize = 1024;
pub(super) const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;
/// Devin connects the user's MCP servers before it answers, which can take a while.
pub(super) const SETUP_TIMEOUT: Duration = Duration::from_secs(60);
const OPERATION_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(10);
const PROMPT_ID: &str = "prompt";

#[derive(Clone)]
pub struct DevinAdapter {
    inner: Arc<AdapterInner>,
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
    active: Mutex<Option<Arc<ActiveTurn>>>,
}

struct ActiveTurn {
    shared: Arc<TurnState>,
    worker: AsyncMutex<Option<JoinHandle<Result<(), ProviderError>>>>,
}

struct TurnState {
    generation: String,
    session: String,
    sender: JsonLineSender,
    process_shutdown: JsonLineShutdown,
    stop: watch::Sender<bool>,
    terminal: watch::Sender<Option<Result<(), ProviderError>>>,
    controls: Mutex<HashMap<String, PendingPermission>>,
    interrupt_sent: AtomicBool,
}

/// A `session/request_permission` Devin waits on: its JSON-RPC ID and the options that allow or
/// reject the tool call once.
struct PendingPermission {
    native_id: Value,
    allow: Option<String>,
    reject: Option<String>,
    claimed: bool,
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

impl DevinAdapter {
    /// `model` is a name `devin models` lists, such as `claude-opus-5-5-high-fast`; None keeps
    /// Devin's default.
    pub fn new(binary: PathBuf, model: Option<String>) -> Self {
        Self {
            inner: Arc::new(AdapterInner {
                binary,
                model,
                sessions: Mutex::new(HashMap::new()),
                stopped: AtomicBool::new(false),
            }),
        }
    }

    fn command(&self, workspace: &PathBuf) -> tokio::process::Command {
        let mut command = provider_command(&self.inner.binary);
        command.arg("acp");
        if let Some(model) = &self.inner.model {
            command.arg("--model").arg(model);
        }
        // Devin Desktop's terminals set ACP_BACKEND, which makes the CLI report no login.
        command
            .current_dir(workspace)
            .env_remove("ACP_BACKEND")
            .env_remove("DEVIN_MODEL");
        command
    }

    fn bind(
        &self,
        native_id: String,
        conversation: ConversationId,
        workspace: PathBuf,
    ) -> Result<ProviderSession, ProviderError> {
        if !valid_session_id(&native_id) {
            return Err(rejected());
        }
        let mut sessions = self.inner.sessions.lock().unwrap();
        if self.inner.stopped.load(Ordering::Acquire) {
            return Err(rejected());
        }
        if let Some(binding) = sessions.get(&native_id) {
            if binding.conversation != conversation || binding.workspace != workspace {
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
                    conversation,
                    workspace,
                    active: Mutex::new(None),
                }),
            );
        }
        Ok(ProviderSession {
            provider: ProviderId::Devin,
            native_id,
            native_group_id: None,
        })
    }

    fn binding(&self, session: &ProviderSession) -> Result<Arc<Binding>, ProviderError> {
        if session.provider != ProviderId::Devin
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

fn workspace(path: &std::path::Path) -> Result<PathBuf, ProviderError> {
    let workspace = path.canonicalize().map_err(|_| rejected())?;
    if !workspace.is_dir() {
        return Err(rejected());
    }
    Ok(workspace)
}

#[async_trait]
impl ProviderAdapter for DevinAdapter {
    fn id(&self) -> ProviderId {
        ProviderId::Devin
    }

    fn capabilities(&self) -> ProviderCapabilities {
        [
            ProviderCapability::Streaming,
            ProviderCapability::DeferredApproval,
            ProviderCapability::Interruption,
            ProviderCapability::Resume,
        ]
        .into()
    }

    async fn health(&self) -> Result<ProviderHealth, ProviderError> {
        let unavailable = |category: &str| {
            Ok(ProviderHealth::Unavailable {
                category: category.into(),
            })
        };
        // `devin --version` prints "devin 3000.11.234 (92c83011d113)".
        let version = match inspect(&self.inner.binary, &["--version"]).await {
            Ok((bytes, true)) => String::from_utf8_lossy(&bytes)
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned(),
            _ => return unavailable("devin-not-installed-or-inspection-failed"),
        };
        if version.is_empty() {
            return unavailable("devin-not-installed-or-inspection-failed");
        }
        match inspect(&self.inner.binary, &["auth", "status"]).await {
            Ok((bytes, _)) => {
                let text = String::from_utf8_lossy(&bytes);
                if text.contains("Not logged in") {
                    unavailable("devin-login-required-run-devin-auth-login")
                } else if text.contains("Logged in") {
                    Ok(ProviderHealth::Healthy { version })
                } else {
                    unavailable("devin-auth-status-unavailable-run-devin-auth-login")
                }
            }
            Err(_) => unavailable("devin-auth-status-unavailable-run-devin-auth-login"),
        }
    }

    async fn start_session(&self, request: StartSession) -> Result<ProviderSession, ProviderError> {
        request
            .context_budget
            .validate()
            .map_err(|_| unsupported_context_budget())?;
        let workspace = workspace(&request.working_directory)?;
        let cwd = workspace.to_str().ok_or_else(rejected)?.to_owned();
        let mut process = JsonLineProcess::spawn(self.command(&workspace))?;
        let sender = process.sender();
        let deadline = Instant::now() + SETUP_TIMEOUT;
        let created = async {
            initialize(&mut process, &sender, deadline).await?;
            let result = request_response(
                &mut process,
                &sender,
                "new",
                "session/new",
                json!({"cwd": cwd, "mcpServers": [], "_meta": {"cognition.ai/persistOnCreate": true}}),
                deadline,
            )
            .await?
            .map_err(|_| protocol_error("session-new-rejected"))?;
            result["sessionId"]
                .as_str()
                .filter(|id| valid_session_id(id))
                .map(str::to_owned)
                .ok_or_else(|| protocol_error("session-new-identity"))
        }
        .await;
        let shutdown = process.shutdown().await;
        let native_id = created?;
        shutdown?;
        self.bind(native_id, request.conversation_id, workspace)
    }

    async fn resume_session(
        &self,
        native_id: &str,
        request: ResumeSession,
    ) -> Result<ProviderSession, ProviderError> {
        let workspace = workspace(&request.working_directory)?;
        self.bind(native_id.into(), request.conversation_id, workspace)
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
        if matches!(
            request.thinking.preference,
            ThinkingPreference::Manual { .. }
        ) {
            return Err(unsupported_thinking());
        }
        let prompt = json!({"jsonrpc":"2.0","id":PROMPT_ID,"method":"session/prompt",
            "params":{"sessionId":session.native_id,"prompt":[{"type":"text","text":request.prompt}]}});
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
            let process = JsonLineProcess::spawn(self.command(&binding.workspace))?;
            let (stop, _) = watch::channel(false);
            let (terminal, _) = watch::channel(None);
            let shared = Arc::new(TurnState {
                generation: Uuid::now_v7().to_string(),
                session: session.native_id.clone(),
                sender: process.sender(),
                process_shutdown: process.shutdown_handle(),
                stop,
                terminal,
                controls: Mutex::new(HashMap::new()),
                interrupt_sent: AtomicBool::new(false),
            });
            let worker = tokio::spawn(run_turn(
                process,
                Arc::clone(&shared),
                binding.workspace.clone(),
                self.inner.model.clone(),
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
                let turn = ProviderTurn::new(receiver, TurnOwner(active));
                Ok(match configuration {
                    Some(configuration) => turn.with_thinking(configuration),
                    None => turn,
                })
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
        let reply = {
            let mut controls = active.shared.controls.lock().unwrap();
            let pending = controls.get_mut(request_id).ok_or_else(rejected)?;
            if pending.claimed {
                return Err(rejected());
            }
            let option = match response {
                ApprovalResponse::Approved => pending.allow.clone(),
                ApprovalResponse::Denied => pending.reject.clone(),
                ApprovalResponse::Answer(_) | ApprovalResponse::Answers(_) => None,
            }
            .ok_or_else(rejected)?;
            // Reserve before any write. Cancellation after this point never restores pending.
            pending.claimed = true;
            json!({"jsonrpc":"2.0","id":pending.native_id,
                "result":{"outcome":{"outcome":"selected","optionId":option}}})
        };
        let mut guard = CancelOnDrop(Some(Arc::clone(&active.shared)));
        write(
            &active.shared.sender,
            &reply,
            Instant::now() + OPERATION_TIMEOUT,
        )
        .await?;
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
            // ACP: a client that cancels answers its pending permission requests as cancelled.
            let pending: Vec<Value> = active
                .shared
                .controls
                .lock()
                .unwrap()
                .values_mut()
                .filter(|control| !control.claimed)
                .map(|control| {
                    control.claimed = true;
                    json!({"jsonrpc":"2.0","id":control.native_id,"result":{"outcome":{"outcome":"cancelled"}}})
                })
                .collect();
            write(&active.shared.sender, &json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":active.shared.session}}), deadline).await?;
            for reply in pending {
                write(&active.shared.sender, &reply, deadline).await?;
            }
            loop {
                if let Some(result) = terminal.borrow().clone() {
                    return result;
                }
                timeout_at(deadline, terminal.changed())
                    .await
                    .map_err(|_| protocol_error("interrupt-terminal-timeout"))?
                    .map_err(|_| protocol_error("interrupt-owner-stopped"))?;
            }
        }
        .await;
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

/// Devin's session IDs are short slugs, such as `field-partridge`.
pub(super) fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

async fn initialize(
    process: &mut JsonLineProcess,
    sender: &JsonLineSender,
    deadline: Instant,
) -> Result<(), ProviderError> {
    request_response(
        process,
        sender,
        "initialize",
        "initialize",
        json!({"protocolVersion":1,
            "clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false},
            "clientInfo":{"name":"prompting-time","version":env!("CARGO_PKG_VERSION")}}),
        deadline,
    )
    .await?
    .map_err(|_| protocol_error("initialize-rejected"))?;
    Ok(())
}

/// Sends one request and waits for its response, discarding notifications (such as the history
/// `session/load` replays) and refusing any request Devin makes meanwhile. The inner result is
/// the response's `result`, or Err with its `error`.
async fn request_response(
    process: &mut JsonLineProcess,
    sender: &JsonLineSender,
    id: &str,
    method: &str,
    params: Value,
    deadline: Instant,
) -> Result<Result<Value, Value>, ProviderError> {
    write(
        sender,
        &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
        deadline,
    )
    .await?;
    loop {
        let value = timeout_at(deadline, process.recv())
            .await
            .map_err(|_| protocol_error("setup-timeout"))?
            .ok_or(ProviderError::StreamClosed)??;
        if value.get("method").is_some() {
            if let Some(request) = value.get("id") {
                write(sender, &unsupported_request(request), deadline).await?;
            }
            continue;
        }
        if value["id"] != id {
            return Err(protocol_error("unexpected-response"));
        }
        return Ok(match value.get("error") {
            Some(error) => Err(error.clone()),
            None => Ok(value["result"].clone()),
        });
    }
}

fn unsupported_request(id: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Not supported by Prompting Time"}})
}

/// A config option's current value in a `session/load` result, such as `model` or
/// `thought_level`. Devin splits `--model claude-opus-5-5-high-fast` into the model
/// `claude-opus-5-5-medium`, the thought level `high`, and the speed `fast`.
pub(super) fn config_value(result: &Value, id: &str) -> Option<String> {
    result["configOptions"]
        .as_array()?
        .iter()
        .find(|option| option["id"] == id)?["currentValue"]
        .as_str()
        .filter(|value| !value.is_empty() && value.len() <= 256)
        .map(str::to_owned)
}

async fn run_turn(
    mut process: JsonLineProcess,
    state: Arc<TurnState>,
    workspace: PathBuf,
    model: Option<String>,
    prompt: Value,
    events: mpsc::Sender<Result<ProviderEvent, ProviderError>>,
    ready: oneshot::Sender<Result<Option<ThinkingConfiguration>, ProviderError>>,
) -> Result<(), ProviderError> {
    let mut stop = state.stop.subscribe();
    let mut ready = Some(ready);
    let run = async {
        let deadline = Instant::now() + SETUP_TIMEOUT;
        initialize(&mut process, &state.sender, deadline).await?;
        let cwd = workspace.to_str().ok_or_else(rejected)?;
        let loaded = request_response(
            &mut process,
            &state.sender,
            "load",
            "session/load",
            json!({"sessionId":state.session,"cwd":cwd,"mcpServers":[]}),
            deadline,
        )
        .await?
        .map_err(|_| protocol_error("native-session-missing-start-new-conversation"))?;
        // The levels aren't offered: Prompting Time doesn't change Devin's thought level.
        let configuration = config_value(&loaded, "model")
            .or(model)
            .map(|model| ThinkingConfiguration {
                model,
                supported_efforts: Vec::new(),
                configured_effort: config_value(&loaded, "thought_level"),
            })
            .filter(|configuration| configuration.validate().is_ok());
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
        let mut updates = Updates::new(&state.generation);
        loop {
            let value = process.recv().await.ok_or(ProviderError::StreamClosed)??;
            match (value.get("method").and_then(Value::as_str), value.get("id")) {
                (Some("session/request_permission"), Some(native_id)) => {
                    if value["params"]["sessionId"] != state.session.as_str() {
                        return Err(protocol_error("session-mismatch"));
                    }
                    let request_id = format!("{}:{}", state.generation, native_id);
                    let (pending, event) =
                        updates.permission(native_id.clone(), &value["params"], request_id.clone());
                    {
                        let mut controls = state.controls.lock().unwrap();
                        if controls.len() >= MAX_CONTROLS || controls.contains_key(&request_id) {
                            return Err(protocol_error("control-capacity-or-duplicate"));
                        }
                        controls.insert(request_id, pending);
                    }
                    events
                        .send(Ok(event))
                        .await
                        .map_err(|_| ProviderError::StreamClosed)?;
                }
                (Some(_), Some(native_id)) => {
                    write(
                        &state.sender,
                        &unsupported_request(native_id),
                        Instant::now() + OPERATION_TIMEOUT,
                    )
                    .await?;
                }
                (Some("session/update"), None) => {
                    if value["params"]["sessionId"] != state.session.as_str() {
                        continue;
                    }
                    for event in updates.normalize(&value["params"]["update"])? {
                        events
                            .send(Ok(event))
                            .await
                            .map_err(|_| ProviderError::StreamClosed)?;
                    }
                }
                // Devin's own notifications, such as `_cognition.ai/output`.
                (Some(_), None) => {}
                (None, Some(id)) if id == PROMPT_ID => {
                    let event = match value["result"]["stopReason"].as_str() {
                        Some("end_turn") => {
                            if state
                                .controls
                                .lock()
                                .unwrap()
                                .values()
                                .any(|control| !control.claimed)
                            {
                                return Err(protocol_error("result-with-pending-control"));
                            }
                            ProviderEvent::TurnCompleted
                        }
                        Some("cancelled") => ProviderEvent::Interrupted,
                        Some("max_tokens") => return Err(protocol_error("stop-max-tokens")),
                        Some("max_turn_requests") => {
                            return Err(protocol_error("stop-max-turn-requests"));
                        }
                        Some("refusal") => return Err(protocol_error("stop-refusal")),
                        _ => return Err(protocol_error("prompt-failed")),
                    };
                    state.terminal.send_replace(Some(Ok(())));
                    events
                        .send(Ok(event))
                        .await
                        .map_err(|_| ProviderError::StreamClosed)?;
                    return Ok(());
                }
                _ => return Err(protocol_error("unexpected-envelope")),
            }
        }
    };
    let result = tokio::select! {
        biased;
        _ = async { if !*stop.borrow() { let _ = stop.changed().await; } } => Err(ProviderError::StreamClosed),
        result = run => result,
    };
    if let Err(error) = &result {
        state.terminal.send_replace(Some(Err(error.clone())));
        if let Some(ready) = ready.take() {
            let _ = ready.send(Err(error.clone()));
        }
        if !*stop.borrow() {
            tokio::select! { _ = stop.changed() => {}, _ = events.send(Err(error.clone())) => {} }
        }
    }
    drop(events);
    state.controls.lock().unwrap().clear();
    process.shutdown().await
}

/// What one turn's `session/update` notifications have shown: the tool calls by ID, and which
/// text segment the agent's message chunks belong to, so text after a tool call starts a new
/// timeline item.
struct Updates {
    generation: String,
    segment: usize,
    text_bytes: usize,
    tools: HashMap<String, Tool>,
}

struct Tool {
    kind: String,
    operation: ToolOperation,
    command: Option<String>,
    path: Option<String>,
}

impl Updates {
    fn new(generation: &str) -> Self {
        Self {
            generation: generation.into(),
            segment: 0,
            text_bytes: 0,
            tools: HashMap::new(),
        }
    }

    fn normalize(&mut self, update: &Value) -> Result<Vec<ProviderEvent>, ProviderError> {
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                let Some(text) = update["content"]["text"]
                    .as_str()
                    .filter(|_| update["content"]["type"] == "text")
                    .filter(|text| !text.is_empty())
                else {
                    return Ok(Vec::new());
                };
                self.text_bytes += text.len();
                if self.text_bytes > MAX_TEXT_BYTES {
                    return Err(protocol_error("text-capacity"));
                }
                Ok(vec![ProviderEvent::AssistantMessageDelta {
                    native_item_id: format!("{}:text:{}", self.generation, self.segment),
                    content: text.into(),
                }])
            }
            Some("tool_call") => {
                let id = tool_id(update)?;
                if !self.tools.contains_key(id) && self.tools.len() >= MAX_TOOLS {
                    return Err(protocol_error("tool-capacity"));
                }
                self.segment += 1;
                let input = &update["rawInput"];
                let command = update["rawInput"]["command"].as_str().map(str::to_owned);
                let path = update["locations"][0]["path"]
                    .as_str()
                    .or_else(|| input["file_path"].as_str())
                    .map(str::to_owned);
                let mut operation = ToolOperation::new(
                    update["title"].as_str().unwrap_or("Devin tool"),
                    status(update).unwrap_or(ToolOperationStatus::Running),
                );
                operation.input = command.clone().or_else(|| path.clone());
                self.tools.insert(
                    id.into(),
                    Tool {
                        kind: update["kind"].as_str().unwrap_or("other").into(),
                        operation,
                        command,
                        path,
                    },
                );
                Ok(vec![self.activity(id, update)])
            }
            Some("tool_call_update") => {
                let id = tool_id(update)?;
                let Some(tool) = self.tools.get_mut(id) else {
                    // An update for a call this turn never announced, such as a replayed one.
                    return Ok(Vec::new());
                };
                if let Some(title) = update["title"].as_str() {
                    tool.operation.title = title.into();
                }
                if let Some(status) = status(update) {
                    tool.operation.status = status;
                }
                let text = content_text(&update["content"]);
                if !text.is_empty() {
                    if tool.operation.status == ToolOperationStatus::Failed {
                        tool.operation.error = Some(text);
                    } else {
                        tool.operation.output = Some(text);
                    }
                }
                Ok(vec![self.activity(id, update)])
            }
            // Thoughts, plans, usage, modes, commands, titles, replayed user text, and Devin's
            // extensions don't reach the timeline.
            _ => Ok(Vec::new()),
        }
    }

    fn activity(&self, id: &str, update: &Value) -> ProviderEvent {
        let tool = &self.tools[id];
        let rejected = update["_meta"]["cognition.ai/rejected"] == true;
        let mutation = match (tool.kind.as_str(), tool.operation.status) {
            (_, ToolOperationStatus::Failed) if rejected => MutationState::NoneObserved,
            ("edit" | "delete" | "move", ToolOperationStatus::Succeeded) => MutationState::Observed,
            ("edit" | "delete" | "move" | "execute" | "other", _) => MutationState::Unknown,
            _ => MutationState::NoneObserved,
        };
        ProviderEvent::NativeItemActivity {
            native_item_id: id.into(),
            native_turn_id: None,
            native_agent_id: None,
            description: tool.operation.title.clone(),
            operation: Some(tool.operation.clone()),
            mutation,
        }
    }

    fn permission(
        &self,
        native_id: Value,
        params: &Value,
        request_id: String,
    ) -> (PendingPermission, ProviderEvent) {
        let option = |kind: &str| {
            params["options"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|option| option["kind"] == kind)
                .and_then(|option| option["optionId"].as_str())
                .map(str::to_owned)
        };
        let call = &params["toolCall"];
        let tool = call["toolCallId"]
            .as_str()
            .and_then(|id| self.tools.get(id));
        let command = call["_meta"]["cognition.ai/editableCommand"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| tool.and_then(|tool| tool.command.clone()));
        let path = tool.and_then(|tool| tool.path.clone());
        let kind = tool.map_or("other", |tool| tool.kind.as_str());
        let details = match (kind, &command, &path) {
            ("execute", Some(command), _) => Some(ApprovalRequestDetails::CommandExecution {
                command: Some(command.clone()),
                cwd: None,
            }),
            // A move's destination isn't kept, so it gets no file change rather than an update.
            (kind @ ("edit" | "delete"), _, Some(path)) => {
                Some(ApprovalRequestDetails::FileChange {
                    changes: vec![FileChangeApprovalDetail {
                        path: path.clone(),
                        change: if kind == "delete" {
                            FileChangeKind::Delete
                        } else {
                            FileChangeKind::Update { move_path: None }
                        },
                    }],
                    grant_root: None,
                    reason: None,
                })
            }
            _ => None,
        };
        let operation = call["_meta"]["cognition.ai/permissionRule"]
            .as_str()
            .or_else(|| tool.map(|tool| tool.operation.title.as_str()))
            .unwrap_or("Devin tool")
            .to_owned();
        (
            PendingPermission {
                native_id,
                allow: option("allow_once"),
                reject: option("reject_once"),
                claimed: false,
            },
            ProviderEvent::ApprovalRequested {
                request_id,
                operation,
                scope: path.unwrap_or_else(|| "Current Devin session workspace".into()),
                details,
            },
        )
    }
}

fn tool_id(update: &Value) -> Result<&str, ProviderError> {
    update["toolCallId"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 256)
        .ok_or_else(|| protocol_error("tool-identity"))
}

fn status(update: &Value) -> Option<ToolOperationStatus> {
    match update["status"].as_str()? {
        "pending" | "in_progress" => Some(ToolOperationStatus::Running),
        "completed" => Some(ToolOperationStatus::Succeeded),
        "failed" => Some(ToolOperationStatus::Failed),
        _ => Some(ToolOperationStatus::Unknown),
    }
}

/// The text of a tool call's content blocks, one per line.
fn content_text(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["content"]["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

async fn inspect(binary: &PathBuf, args: &[&str]) -> Result<(Vec<u8>, bool), ProviderError> {
    let mut child = provider_command(binary)
        .args(args)
        .env_remove("ACP_BACKEND")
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
        let status = child
            .wait()
            .await
            .map_err(|_| protocol_error("inspection-exit"))?;
        Ok((bytes, status.success()))
    };
    let result = timeout_at(Instant::now() + Duration::from_secs(10), operation)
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
        .map_err(|_| protocol_error("write-timeout"))?
}

fn protocol_error(category: &str) -> ProviderError {
    ProviderError::Protocol {
        category: format!("devin-{category}"),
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
