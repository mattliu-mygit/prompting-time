//! Devin's chats on eevee: eevee's ACP events (Devin's `session/update`s and permission
//! requests) read into Prompting Time's, how a turn's end reads, and the model and thought level
//! Devin's session says it runs.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::time::Duration;

use eevee::error::{Error as EeveeError, Kind};
use eevee::events::{
    ApprovalKind, ApprovalOption, EndReason, Event, StepStatus, ToolCall, ToolKind,
};
use serde_json::Value;

use super::{Asked, Bridged, Pending};
use crate::domain::MutationState;
use crate::providers::{ApprovalRequestDetails, ProviderError, ProviderEvent};
use crate::thinking::ThinkingConfiguration;
use crate::tool_operation::{ToolOperation, ToolOperationStatus};

/// How long a turn's start (opening the session and sending the message) waits: Devin connects
/// the user's MCP servers before it answers, which can take a while.
pub(super) const SETUP_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(10);
/// The most permission requests, tool calls, and bytes of text one turn may have.
const MAX_CONTROLS: usize = 128;
const MAX_TOOLS: usize = 1024;
const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;

/// Where a request's scope is when Devin names no file.
const WORKSPACE_SCOPE: &str = "Current Devin session workspace";
/// A request's operation when Devin names no rule and no tool.
const UNNAMED_TOOL: &str = "Devin tool";

/// A tool call as the bridge has reported it so far.
struct Tool {
    kind: ToolKind,
    operation: ToolOperation,
    /// The call's output text when last reported, so only new text changes the operation.
    output: Option<String>,
}

/// One turn's eevee events read into the runtime's.
pub(super) struct DevinMapper {
    generation: String,
    started: bool,
    /// Which text segment the message's chunks belong to: text after a tool call starts a new
    /// timeline item.
    segment: usize,
    text_bytes: usize,
    tools: HashMap<String, Tool>,
    /// The turn's requests so far, by the id the runtime knows them by.
    requests: HashSet<String>,
    /// Requests the turn's thread files for the adapter's `respond`.
    pub(super) pending: Vec<(String, Pending)>,
    /// Requests Devin doesn't make (questions), which the turn's thread cancels at once.
    pub(super) cancel: Vec<String>,
}

impl DevinMapper {
    pub(super) fn new(generation: String) -> Self {
        Self {
            generation,
            started: false,
            segment: 0,
            text_bytes: 0,
            tools: HashMap::new(),
            requests: HashSet::new(),
            pending: Vec::new(),
            cancel: Vec::new(),
        }
    }

    /// `event`'s events for the runtime. Fails past the bounds on a turn's text, tool calls,
    /// and requests, and on a tool call without a usable id.
    pub(super) fn map(&mut self, event: Event) -> Result<Vec<ProviderEvent>, ProviderError> {
        let mut events = Vec::new();
        match event {
            Event::TurnStarted { .. } if !self.started => {
                self.started = true;
                events.push(ProviderEvent::TurnStarted {
                    native_turn_id: self.generation.clone(),
                });
            }
            Event::MessageDelta { text, .. } if !text.is_empty() => {
                self.text_bytes += text.len();
                if self.text_bytes > MAX_TEXT_BYTES {
                    return Err(error("text-capacity"));
                }
                events.push(ProviderEvent::AssistantMessageDelta {
                    native_item_id: format!("{}:text:{}", self.generation, self.segment),
                    content: text,
                });
            }
            Event::ToolStep {
                step_id,
                kind,
                title,
                status,
                detail,
                call,
                ..
            } => events.push(self.tool(step_id, kind, title, status, detail, call)?),
            Event::ApprovalRequested {
                request_id,
                options,
                operation,
                scope,
                details,
                ..
            } => {
                let id = format!("{}:{request_id}", self.generation);
                if self.requests.len() >= MAX_CONTROLS || !self.requests.insert(id.clone()) {
                    return Err(error("control-capacity-or-duplicate"));
                }
                self.pending.push((
                    id.clone(),
                    Pending {
                        eevee_id: request_id,
                        owner: None,
                        asked: Asked::Permission {
                            allow: option(&options, ApprovalKind::AllowOnce),
                            reject: option(&options, ApprovalKind::RejectOnce),
                        },
                    },
                ));
                events.push(ProviderEvent::ApprovalRequested {
                    request_id: id,
                    operation: operation.unwrap_or_else(|| UNNAMED_TOOL.into()),
                    scope: scope.unwrap_or_else(|| WORKSPACE_SCOPE.into()),
                    details: serde_json::from_value::<ApprovalRequestDetails>(details).ok(),
                });
            }
            Event::QuestionAsked { request_id, .. } => self.cancel.push(request_id),
            // Messages whole, thoughts, plans, usage, Devin's own notifications, and the
            // turn's end (read by the turn's thread) don't reach the timeline.
            _ => {}
        }
        Ok(events)
    }

    /// A tool call's event, from Devin's `tool_call` or `tool_call_update`.
    fn tool(
        &mut self,
        id: String,
        kind: ToolKind,
        title: String,
        status: StepStatus,
        detail: Option<String>,
        call: Option<ToolCall>,
    ) -> Result<ProviderEvent, ProviderError> {
        if id.is_empty() || id.len() > 256 {
            return Err(error("tool-identity"));
        }
        let status = match status {
            StepStatus::Pending | StepStatus::Running => ToolOperationStatus::Running,
            StepStatus::Completed => ToolOperationStatus::Succeeded,
            StepStatus::Failed => ToolOperationStatus::Failed,
        };
        let output = call
            .and_then(|call| call.output)
            .filter(|text| !text.is_empty());
        if !self.tools.contains_key(&id) {
            if self.tools.len() >= MAX_TOOLS {
                return Err(error("tool-capacity"));
            }
            self.segment += 1;
            let mut operation = ToolOperation::new(title.clone(), status);
            operation.input = detail;
            self.tools.insert(
                id.clone(),
                Tool {
                    kind,
                    operation,
                    output: output.clone(),
                },
            );
        }
        let tool = self.tools.get_mut(&id).expect("inserted above");
        tool.operation.title = title;
        tool.operation.status = status;
        if output.is_some() && output != tool.output {
            tool.output.clone_from(&output);
            if status == ToolOperationStatus::Failed {
                tool.operation.error = output;
            } else {
                tool.operation.output = output;
            }
        }
        // By the call's kind: a finished edit changed its file; an edit, a
        // command, or another call may have changed something.
        let mutation = match (tool.kind, status) {
            (ToolKind::Edit, ToolOperationStatus::Succeeded) => MutationState::Observed,
            (ToolKind::Edit | ToolKind::Execute | ToolKind::Other, _) => MutationState::Unknown,
            _ => MutationState::NoneObserved,
        };
        Ok(ProviderEvent::NativeItemActivity {
            native_item_id: id,
            native_turn_id: None,
            native_agent_id: None,
            description: tool.operation.title.clone(),
            operation: Some(tool.operation.clone()),
            mutation,
        })
    }
}

/// The id of the option of `kind` a permission request offers.
fn option(options: &[ApprovalOption], kind: ApprovalKind) -> Option<String> {
    options
        .iter()
        .find(|option| option.kind == kind)
        .map(|option| option.option_id.clone())
}

/// How a turn ended, from eevee's `result` and the `TurnEnded` event's `error`: a turn that completed with a request unanswered fails.
pub(super) fn end(
    result: Result<EndReason, EeveeError>,
    error_text: Option<&str>,
    unanswered: bool,
) -> Result<ProviderEvent, ProviderError> {
    match result {
        Ok(EndReason::Completed) if unanswered => Err(error("result-with-pending-control")),
        Ok(EndReason::Completed) => Ok(ProviderEvent::TurnCompleted),
        Ok(EndReason::Interrupted) => Ok(ProviderEvent::Interrupted),
        // eevee says "the agent stopped its turn: <stopReason>".
        Ok(EndReason::Failed) => Err(error(
            match error_text.and_then(|text| text.rsplit(": ").next()) {
                Some("max_tokens") => "stop-max-tokens",
                Some("max_turn_requests") => "stop-max-turn-requests",
                Some("refusal") => "stop-refusal",
                _ => "prompt-failed",
            },
        )),
        // Devin exited during the turn.
        Err(error) if error.kind == Kind::Failed => Err(ProviderError::ProcessExited),
        // The session stopped: its stream closed.
        Err(error) if error.kind == Kind::Cancelled => Err(ProviderError::StreamClosed),
        Err(error) => Err(Bridged::Devin.error(&format!("eevee-{}", error.kind))),
    }
}

/// An error opening a session to load it (`Session::resume`), a failed `session/load`: Devin answering it with an error means it no longer has the session.
pub(super) fn open_error(error: &EeveeError) -> ProviderError {
    match error.kind {
        Kind::CliMissing | Kind::CliVersion | Kind::Refused => {
            super::start_error(super::Bridged::Devin, error)
        }
        Kind::Timeout => Bridged::Devin.error("setup-timeout"),
        _ if error.message.contains("session/load failed") => {
            Bridged::Devin.error("native-session-missing-start-new-conversation")
        }
        kind => Bridged::Devin.error(&format!("eevee-{kind}")),
    }
}

/// The model and thought level the session runs, as `session/load`'s result says them: from
/// the session's transcript (`transcript`, every line both ways), whose latest
/// answer with `configOptions` is the session's `session/new` or `session/load` result, or the
/// `session/set_config_option` answer when eevee switched a loaded session's model. eevee
/// keeps the session's configuration to itself. `model` (the configured one) stands in when
/// Devin names none.
pub(super) fn thinking(transcript: &Path, model: Option<String>) -> Option<ThinkingConfiguration> {
    let configuration = std::fs::File::open(transcript).ok().and_then(|file| {
        BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter(|line| line.contains("\"configOptions\""))
            .filter_map(|line| serde_json::from_str::<Value>(&line).ok())
            .filter(|line| {
                line.get("method").is_none() && line["result"]["configOptions"].is_array()
            })
            .last()
            .map(|line| line["result"].clone())
    });
    let configuration = configuration.unwrap_or(Value::Null);
    let configuration = ThinkingConfiguration {
        model: config_value(&configuration, "model").or(model)?,
        // The levels aren't offered: Prompting Time doesn't change Devin's thought level.
        supported_efforts: Vec::new(),
        configured_effort: config_value(&configuration, "thought_level"),
    };
    configuration.validate().ok().map(|()| configuration)
}

fn error(category: &str) -> ProviderError {
    Bridged::Devin.error(category)
}

/// Devin's session IDs are short slugs, such as `field-partridge`.
pub(super) fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// A config option's current value in a `session/load` result, such as `model` or
/// `thought_level`. Devin splits `--model claude-opus-5-5-high-fast` into the model
/// `claude-opus-5-5-medium`, the thought level `high`, and the speed `fast`.
fn config_value(result: &Value, id: &str) -> Option<String> {
    result["configOptions"]
        .as_array()?
        .iter()
        .find(|option| option["id"] == id)?["currentValue"]
        .as_str()
        .filter(|value| !value.is_empty() && value.len() <= 256)
        .map(str::to_owned)
}
