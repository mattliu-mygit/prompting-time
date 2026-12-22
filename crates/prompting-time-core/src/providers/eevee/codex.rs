//! Codex's chats on eevee: the model and reasoning effort a turn runs with, read as
//! `providers/codex.rs` reads them (`configure_thinking`), and eevee's events read into Prompting
//! Time's as `codex.rs` reads the app-server's notifications and requests.
//!
//! eevee's events say what happened but not every field the native adapter shows, such as a
//! question's header or which sub-agent's turn asked for an approval. The session's transcript
//! (`stream.jsonl`, every line both ways, written before eevee reads it) has each line as Codex
//! wrote it, so the mapper reads the line each event came from there ([`Tail`]) and reads it
//! with `codex.rs`'s own functions (`normalize_item_with_phase`, `parse_user_input`).

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eevee::error::{Error as EeveeError, Kind};
use eevee::events::{EndReason, Event, StepStatus};
use eevee::session::{CodexServer, ModelInfo};
use eevee::spec::Effort;
use serde_json::Value;

use super::{Asked, Pending};
use crate::providers::codex::{approval_scope, normalize_item_with_phase, parse_user_input};
use crate::providers::{
    ApprovalRequestDetails, NativeChildEvent, NativeChildTurn, ProviderError,
    ProviderErrorCategory, ProviderEvent,
};
use crate::thinking::{ThinkingConfiguration, ThinkingDecision, ThinkingPreference};

/// At most this many item lines wait in a turn's [`Tail`] for their event.
const MAX_ITEMS: usize = 4096;

/// What Codex said when it opened a session's thread (`thread/start` or `thread/resume`'s
/// result): its model, its session (the group `ProviderSession` names), and its folder.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Opened {
    pub(super) model: Option<String>,
    pub(super) group: Option<String>,
    pub(super) cwd: Option<String>,
}

/// The last thread Codex opened for `thread` in the session's transcript `raw`.
pub(super) fn opened(raw: &Path, thread: &str) -> Opened {
    let text = std::fs::read_to_string(raw).unwrap_or_default();
    let result = text
        .lines()
        .rev()
        .filter(|line| line.contains("\"thread\""))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line.get("method").is_none())
        .map(|line| line["result"].clone())
        .find(|result| result["thread"]["id"] == thread)
        .unwrap_or(Value::Null);
    let text = |value: &Value, limit: usize| {
        value
            .as_str()
            .filter(|value| !value.is_empty() && value.len() <= limit)
            .map(str::to_owned)
    };
    Opened {
        model: text(&result["model"], 256),
        group: text(&result["thread"]["sessionId"], 1024),
        cwd: text(&result["cwd"], 4096),
    }
}

/// The turn Codex named in the last `turn/start` result of the session's transcript `raw`.
pub(super) fn started_turn(raw: &Path) -> Option<String> {
    let text = std::fs::read_to_string(raw).ok()?;
    text.lines()
        .rev()
        .filter(|line| line.contains("\"turn\""))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line.get("method").is_none())
        .filter_map(|line| line["result"]["turn"]["id"].as_str().map(str::to_owned))
        .find(|id| !id.is_empty() && id.len() <= 256)
}

/// The user agent Codex's `initialize` answered in the server's transcript `raw`.
pub(super) fn user_agent(raw: &Path) -> Option<String> {
    let text = std::fs::read_to_string(raw).ok()?;
    text.lines()
        .filter(|line| line.contains("\"userAgent\""))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find_map(|line| line["result"]["userAgent"].as_str().map(str::to_owned))
}

/// The model and effort a turn runs with, as `codex.rs`'s `configure_thinking` picks them: the
/// thread's model as Codex opened it, its efforts and default from `model/list` (it must be
/// listed once), and the effort `decision` asks for (Auto's when the model supports it, else the
/// model's default; Provider default's from Codex's config for the thread's folder, else the
/// model's default). Refused (`UnsupportedThinking`) as the native adapter refuses it, and when
/// eevee names no such effort. For a blocking thread.
pub(super) fn thinking(
    server: &Arc<CodexServer>,
    opened: &Opened,
    folder: &Path,
    decision: &ThinkingDecision,
) -> Result<(ThinkingConfiguration, Effort), ProviderError> {
    let model = opened.model.as_deref().ok_or_else(unsupported_thinking)?;
    let models = server.models().map_err(|error| catalog_error(&error))?;
    let mut listed = models.iter().filter(|info| info.id == model);
    let info: &ModelInfo = listed.next().ok_or_else(unsupported_thinking)?;
    if listed.next().is_some() {
        return Err(unsupported_thinking());
    }
    let default = info
        .default_effort
        .clone()
        .ok_or_else(unsupported_thinking)?;
    let mut configuration = ThinkingConfiguration {
        model: model.to_owned(),
        supported_efforts: info.supported_efforts.clone(),
        configured_effort: Some(default.clone()),
    };
    configuration
        .validate()
        .map_err(|_| unsupported_thinking())?;
    let effort = match &decision.preference {
        ThinkingPreference::Manual { level } => {
            decision
                .preference
                .validate()
                .map_err(|_| unsupported_thinking())?;
            if decision.requested_effort.as_ref() != Some(level) {
                return Err(unsupported_thinking());
            }
            level.clone()
        }
        ThinkingPreference::Auto => {
            let requested = decision
                .requested_effort
                .as_ref()
                .ok_or_else(unsupported_thinking)?;
            if configuration.supported_efforts.contains(requested) {
                requested.clone()
            } else {
                default
            }
        }
        ThinkingPreference::ProviderDefault => {
            let cwd = opened
                .cwd
                .as_deref()
                .map_or_else(|| folder.to_path_buf(), PathBuf::from);
            server
                .configured_effort(&cwd)
                .map_err(|error| catalog_error(&error))?
                .unwrap_or(default)
        }
    };
    if !configuration.supported_efforts.contains(&effort) {
        return Err(unsupported_thinking());
    }
    configuration.configured_effort = Some(effort.clone());
    configuration
        .validate()
        .map_err(|_| unsupported_thinking())?;
    Ok((configuration, effort_named(&effort)?))
}

/// eevee's effort for Codex's name `name`; one eevee doesn't name, such as `none`, is refused.
pub(super) fn effort_named(name: &str) -> Result<Effort, ProviderError> {
    Ok(match name {
        "minimal" => Effort::Minimal,
        "low" => Effort::Low,
        "medium" => Effort::Medium,
        "high" => Effort::High,
        "xhigh" => Effort::XHigh,
        "max" => Effort::Max,
        "ultra" => Effort::Ultra,
        _ => return Err(unsupported_thinking()),
    })
}

/// A failed `model/list` or `config/read`: a list or config that doesn't read is unsupported
/// thinking, as natively; any other failure is the request's.
fn catalog_error(error: &EeveeError) -> ProviderError {
    ProviderError::NotDispatched {
        category: match error.kind {
            Kind::Protocol => ProviderErrorCategory::UnsupportedThinking,
            Kind::Timeout => ProviderErrorCategory::TimedOut,
            _ => ProviderErrorCategory::Protocol,
        },
    }
}

fn unsupported_thinking() -> ProviderError {
    ProviderError::NotDispatched {
        category: ProviderErrorCategory::UnsupportedThinking,
    }
}

/// The lines Codex wrote to a session's transcript since a turn started, read as eevee's events
/// call for them: its requests by id, its items, and the sub-agent threads it started.
pub(super) struct Tail {
    path: PathBuf,
    offset: u64,
    partial: Vec<u8>,
    /// Codex's requests, by the id eevee names them by (`string:<id>`, `number:<id>`).
    requests: HashMap<String, (String, Value)>,
    /// `item/started` and `item/completed` params, oldest first: thread, item id, completed.
    items: VecDeque<(String, String, bool, Value)>,
    /// Each sub-agent thread's parent, as `thread/started` names it.
    parents: HashMap<String, String>,
    /// The `error` notifications not yet taken: the thread and turn each names.
    errors: VecDeque<(String, String)>,
}

impl Tail {
    /// The transcript `path` from its end now.
    pub(super) fn at_end(path: PathBuf) -> Self {
        let offset = std::fs::metadata(&path).map_or(0, |meta| meta.len());
        Self {
            path,
            offset,
            partial: Vec::new(),
            requests: HashMap::new(),
            items: VecDeque::new(),
            parents: HashMap::new(),
            errors: VecDeque::new(),
        }
    }

    /// Reads what was written since the last read.
    fn read(&mut self) {
        let Ok(mut file) = std::fs::File::open(&self.path) else {
            return;
        };
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_err() {
            return;
        }
        self.offset += bytes.len() as u64;
        self.partial.extend_from_slice(&bytes);
        let Some(end) = self.partial.iter().rposition(|byte| *byte == b'\n') else {
            return;
        };
        let rest = self.partial.split_off(end + 1);
        let complete = std::mem::replace(&mut self.partial, rest);
        for line in complete.split(|byte| *byte == b'\n') {
            if let Ok(message) = serde_json::from_slice::<Value>(line) {
                self.note(message);
            }
        }
    }

    fn note(&mut self, mut message: Value) {
        let Some(method) = message["method"].as_str().map(str::to_owned) else {
            return;
        };
        let params = message["params"].take();
        if let Some(key) = request_key(&message["id"]) {
            self.requests.insert(key, (method, params));
            return;
        }
        match method.as_str() {
            "item/started" | "item/completed" => {
                let thread = params["threadId"].as_str().unwrap_or_default().to_owned();
                let id = params["item"]["id"].as_str().unwrap_or_default().to_owned();
                if self.items.len() == MAX_ITEMS {
                    self.items.pop_front();
                }
                self.items
                    .push_back((thread, id, method == "item/completed", params));
            }
            "error" => {
                if self.errors.len() == MAX_ITEMS {
                    self.errors.pop_front();
                }
                self.errors.push_back((
                    params["threadId"].as_str().unwrap_or_default().to_owned(),
                    params["turnId"].as_str().unwrap_or_default().to_owned(),
                ));
            }
            "thread/started" => {
                if let (Some(id), Some(parent)) = (
                    params["thread"]["id"].as_str(),
                    params["thread"]["parentThreadId"].as_str(),
                ) {
                    self.parents.insert(id.to_owned(), parent.to_owned());
                }
            }
            _ => {}
        }
    }

    /// The request eevee names `key`: its method and params.
    fn request(&mut self, key: &str) -> Option<(String, Value)> {
        if !self.requests.contains_key(key) {
            self.read();
        }
        self.requests.remove(key)
    }

    /// The oldest item line not yet taken that `wanted` picks (thread, item id, completed,
    /// params): whether it was `item/completed`, and its params.
    fn item(&mut self, wanted: impl Fn(&str, &str, bool, &Value) -> bool) -> Option<(bool, Value)> {
        for reread in [false, true] {
            if reread {
                self.read();
            }
            if let Some(at) = self
                .items
                .iter()
                .position(|(thread, id, completed, params)| wanted(thread, id, *completed, params))
            {
                return self
                    .items
                    .remove(at)
                    .map(|(_, _, completed, params)| (completed, params));
            }
        }
        None
    }

    /// Whether Codex sent an `error` notification for `thread`'s `turn` not yet taken; takes it.
    fn error(&mut self, thread: &str, turn: &str) -> bool {
        for reread in [false, true] {
            if reread {
                self.read();
            }
            if let Some(at) = self
                .errors
                .iter()
                .position(|(on, named)| on == thread && named == turn)
            {
                self.errors.remove(at);
                return true;
            }
        }
        false
    }

    fn parent(&mut self, thread: &str) -> Option<String> {
        if !self.parents.contains_key(thread) {
            self.read();
        }
        self.parents.get(thread).cloned()
    }
}

/// The id eevee names a Codex request by, as `codex.rs` names it too.
fn request_key(id: &Value) -> Option<String> {
    match id {
        Value::String(text) => Some(format!("string:{text}")),
        Value::Number(number) => number.as_i64().map(|n| format!("number:{n}")),
        _ => None,
    }
}

/// One Codex turn's eevee events read into the runtime's.
pub(super) struct CodexMapper {
    /// The session's thread and the turn Codex named.
    thread: String,
    turn: String,
    tail: Tail,
    /// Each sub-agent thread's running turn.
    child_turns: HashMap<String, String>,
    /// A `collabAgentToolCall` line's events still to come (eevee says one per receiver; the
    /// native adapter, one per line), by item id.
    collab: HashMap<String, usize>,
    /// Requests the turn's thread files for the adapter's `respond`.
    pub(super) pending: Vec<(String, Pending)>,
}

impl CodexMapper {
    pub(super) fn new(thread: String, turn: String, tail: Tail) -> Self {
        Self {
            thread,
            turn,
            tail,
            child_turns: HashMap::new(),
            collab: HashMap::new(),
            pending: Vec::new(),
        }
    }

    /// Codex's id for the turn.
    pub(super) fn turn(&self) -> &str {
        &self.turn
    }

    /// `event`'s events for the runtime, as `codex.rs` reads the line it came from. Fails as
    /// `codex.rs` fails a line it can't read.
    pub(super) fn map(&mut self, event: Event) -> Result<Vec<ProviderEvent>, ProviderError> {
        let mut events = Vec::new();
        match event {
            // The bridge sends `TurnStarted` first, as `codex.rs` does once Codex named the turn.
            Event::MessageDelta { message_id, text } => {
                events.push(ProviderEvent::AssistantMessageDelta {
                    native_item_id: message_id,
                    content: text,
                });
            }
            Event::ToolStep {
                step_id, status, ..
            } => {
                let thread = self.thread.clone();
                events.extend(self.item(&thread, Some(&step_id), status, None)?);
            }
            Event::Status { text } if text == "compacting" => {
                let thread = self.thread.clone();
                events.extend(self.compaction(&thread, false, None)?);
            }
            // Codex's `error` notification of the turn, which `codex.rs` passes on by its method
            // alone; eevee's own notes (such as a Codex newer than it was tested on) aren't
            // Codex's.
            Event::Status { .. } => {
                if self.tail.error(&self.thread, &self.turn) {
                    events.push(ProviderEvent::Unrecognized {
                        method: "error".into(),
                    });
                }
            }
            Event::Compacted { .. } => {
                let thread = self.thread.clone();
                events.extend(self.compaction(&thread, true, None)?);
            }
            Event::SubAgent {
                agent_id,
                native_item_id,
                call,
                ..
            } => events.extend(self.sub_agent(&agent_id, native_item_id, call.is_some())?),
            Event::SubAgentEvent { agent_id, event } => {
                events.extend(self.child(&agent_id, *event)?);
            }
            Event::ApprovalRequested {
                request_id,
                operation,
                details,
                ..
            } => {
                let (method, params) = self.request(&request_id)?;
                let operation = operation.unwrap_or_else(|| method.clone());
                let details = serde_json::from_value::<ApprovalRequestDetails>(details)
                    .map_err(|_| protocol("approval-details"))?;
                let scope = approval_scope(&params, &operation);
                self.pending.push((
                    request_id.clone(),
                    Pending {
                        eevee_id: request_id.clone(),
                        owner: self.child_owner(&params),
                        asked: Asked::CodexApproval,
                    },
                ));
                events.push(self.owned(
                    &params,
                    ProviderEvent::ApprovalRequested {
                        request_id,
                        operation,
                        scope,
                        details: Some(details),
                    },
                )?);
            }
            Event::QuestionAsked { request_id, .. } => {
                let (_, params) = self.request(&request_id)?;
                let (questions, auto_resolution_ms) = parse_user_input(&params)?;
                self.pending.push((
                    request_id.clone(),
                    Pending {
                        eevee_id: request_id.clone(),
                        owner: self.child_owner(&params),
                        asked: Asked::CodexQuestions(
                            questions
                                .iter()
                                .map(|question| question.id.clone())
                                .collect(),
                        ),
                    },
                ));
                events.push(self.owned(
                    &params,
                    ProviderEvent::UserInputRequested {
                        request_id,
                        questions,
                        auto_resolution_ms,
                    },
                )?);
            }
            // A notification of the turn's eevee doesn't read: passed on by its method, as
            // `codex.rs` passes on one it doesn't know.
            Event::Raw { value, .. } => {
                if let Some(method) = value["method"].as_str()
                    && value["params"]["threadId"] == self.thread.as_str()
                    && value["params"]["turnId"] == self.turn.as_str()
                {
                    events.push(ProviderEvent::Unrecognized {
                        method: method.to_owned(),
                    });
                }
            }
            // Messages are their deltas, and reasoning, usage, and the turn's start and end
            // aren't shown, as natively; the end is read from `Turn::wait`.
            _ => {}
        }
        Ok(events)
    }

    /// Codex's request `key`, which eevee has just read.
    fn request(&mut self, key: &str) -> Result<(String, Value), ProviderError> {
        self.tail
            .request(key)
            .ok_or_else(|| protocol("request-not-in-transcript"))
    }

    /// The sub-agent thread a request's `params` name, when it isn't the session's.
    fn child_owner(&self, params: &Value) -> Option<String> {
        params["threadId"]
            .as_str()
            .filter(|thread| *thread != self.thread)
            .map(str::to_owned)
    }

    /// `event` as the session's own, or as the sub-agent's turn that asked for it.
    fn owned(&self, params: &Value, event: ProviderEvent) -> Result<ProviderEvent, ProviderError> {
        let thread = params["threadId"].as_str().unwrap_or(&self.thread);
        if thread == self.thread {
            return Ok(event);
        }
        let turn = params["turnId"]
            .as_str()
            .filter(|turn| !turn.is_empty())
            .ok_or_else(|| protocol("child-request-turn-id"))?;
        let owner = NativeChildTurn {
            native_thread_id: thread.to_owned(),
            native_turn_id: turn.to_owned(),
        };
        let event = match event {
            ProviderEvent::ApprovalRequested {
                request_id,
                operation,
                scope,
                details,
            } => NativeChildEvent::ApprovalRequested {
                request_id,
                operation,
                scope,
                details,
            },
            ProviderEvent::UserInputRequested {
                request_id,
                questions,
                auto_resolution_ms,
            } => NativeChildEvent::UserInputRequested {
                request_id,
                questions,
                auto_resolution_ms,
            },
            _ => return Ok(event),
        };
        Ok(ProviderEvent::NativeChild { owner, event })
    }

    /// The item `id` on `thread` (any thread with `agent`) as `codex.rs` reads its line.
    fn item(
        &mut self,
        thread: &str,
        id: Option<&str>,
        status: StepStatus,
        agent: Option<&str>,
    ) -> Result<Option<ProviderEvent>, ProviderError> {
        let completed = !matches!(status, StepStatus::Pending | StepStatus::Running);
        let Some((_, params)) = self
            .tail
            .item(|on, item, done, _| on == thread && Some(item) == id && done == completed)
        else {
            return Ok(None);
        };
        Ok(normalize_item_with_phase(&params, completed)?.map(|event| agent_owned(event, agent)))
    }

    /// The context compaction on `thread` starting, or `completed`.
    fn compaction(
        &mut self,
        thread: &str,
        completed: bool,
        agent: Option<&str>,
    ) -> Result<Option<ProviderEvent>, ProviderError> {
        let Some((_, params)) = self.tail.item(|on, _, done, params| {
            on == thread && done == completed && params["item"]["type"] == "contextCompaction"
        }) else {
            return Ok(None);
        };
        Ok(normalize_item_with_phase(&params, completed)?.map(|event| agent_owned(event, agent)))
    }

    /// A sub-agent eevee reports: a thread Codex started for it (no item), a
    /// `collabAgentToolCall` (`call`), or a `subAgentActivity`.
    fn sub_agent(
        &mut self,
        agent: &str,
        item: Option<String>,
        call: bool,
    ) -> Result<Option<ProviderEvent>, ProviderError> {
        let Some(item) = item else {
            return Ok(self
                .tail
                .parent(agent)
                .map(|parent| ProviderEvent::NativeChildIdentity {
                    parent_native_thread_id: parent,
                    native_thread_id: agent.to_owned(),
                }));
        };
        if call && let Some(left) = self.collab.get_mut(&item).filter(|left| **left > 0) {
            *left -= 1;
            return Ok(None);
        }
        let Some((completed, params)) = self.tail.item(|_, id, _, _| id == item) else {
            return Ok(None);
        };
        if call {
            let receivers = params["item"]["receiverThreadIds"]
                .as_array()
                .map_or(0, Vec::len);
            self.collab.insert(item, receivers.saturating_sub(1));
        }
        normalize_item_with_phase(&params, completed)
    }

    /// An event from inside the sub-agent `agent`'s thread.
    fn child(&mut self, agent: &str, event: Event) -> Result<Vec<ProviderEvent>, ProviderError> {
        let mut events = Vec::new();
        match event {
            Event::TurnStarted { turn_id, .. } => {
                self.child_turns.insert(agent.to_owned(), turn_id.clone());
                events.push(ProviderEvent::NativeChild {
                    owner: NativeChildTurn {
                        native_thread_id: agent.to_owned(),
                        native_turn_id: turn_id,
                    },
                    event: NativeChildEvent::Started,
                });
            }
            Event::TurnEnded { reason, .. } => {
                if let Some(turn) = self.child_turns.remove(agent) {
                    events.push(ProviderEvent::NativeChild {
                        owner: NativeChildTurn {
                            native_thread_id: agent.to_owned(),
                            native_turn_id: turn,
                        },
                        event: match reason {
                            EndReason::Completed => NativeChildEvent::Completed,
                            EndReason::Interrupted => NativeChildEvent::Interrupted,
                            EndReason::Failed => NativeChildEvent::Failed,
                        },
                    });
                }
            }
            Event::ToolStep {
                step_id, status, ..
            } => events.extend(self.item(agent, Some(&step_id), status, Some(agent))?),
            Event::Status { text } if text == "compacting" => {
                events.extend(self.compaction(agent, false, Some(agent))?);
            }
            Event::Compacted { .. } => events.extend(self.compaction(agent, true, Some(agent))?),
            Event::SubAgent {
                agent_id,
                native_item_id,
                call,
                ..
            } => events.extend(self.sub_agent(&agent_id, native_item_id, call.is_some())?),
            Event::SubAgentEvent { agent_id, event } => {
                events.extend(self.child(&agent_id, *event)?);
            }
            // A sub-agent's messages and reasoning stay out of the chat, as natively.
            _ => {}
        }
        Ok(events)
    }
}

/// `event` as the sub-agent `agent`'s, as `codex.rs` marks a sub-agent's items and compactions.
fn agent_owned(event: ProviderEvent, agent: Option<&str>) -> ProviderEvent {
    let Some(agent) = agent else {
        return event;
    };
    match event {
        ProviderEvent::NativeItemActivity {
            native_item_id,
            native_turn_id,
            operation,
            description,
            mutation,
            ..
        } => ProviderEvent::NativeItemActivity {
            native_item_id,
            native_turn_id,
            native_agent_id: Some(agent.to_owned()),
            operation,
            description,
            mutation,
        },
        ProviderEvent::Compaction { mut observation } => {
            observation.native_agent_id = Some(agent.to_owned());
            ProviderEvent::Compaction { observation }
        }
        // A sub-agent's other items aren't shown as its, as natively.
        other => other,
    }
}

/// How a Codex turn ended, as `codex.rs` reads `turn/completed`: completed, interrupted, or
/// failed (`turn-failed`); a stop's end is a closed stream, and eevee's other failures
/// (Codex exited, broke the protocol, or didn't confirm an interrupt) are the app-server's.
pub(super) fn end(result: Result<EndReason, EeveeError>) -> Result<ProviderEvent, ProviderError> {
    match result {
        Ok(EndReason::Completed) => Ok(ProviderEvent::TurnCompleted),
        Ok(EndReason::Interrupted) => Ok(ProviderEvent::Interrupted),
        // `codex.rs`'s own category for it.
        Ok(EndReason::Failed) => Err(ProviderError::Protocol {
            category: "turn-failed".into(),
        }),
        Err(error) => Err(match error.kind {
            Kind::Cancelled => ProviderError::StreamClosed,
            Kind::Failed if error.message.contains("exited") => ProviderError::ProcessExited,
            // The sandbox the session ran in, lost.
            Kind::Sandbox(_) => protocol("sandbox-refused"),
            kind => protocol(&format!("eevee-{kind}")),
        }),
    }
}

fn protocol(category: &str) -> ProviderError {
    ProviderError::Protocol {
        category: format!("codex-{category}"),
    }
}
