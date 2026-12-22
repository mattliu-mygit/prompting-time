//! Codex's app-server lines read into Prompting Time's events, as Prompting Time's own Codex
//! adapter read them before eevee ran Codex's chats: items, questions, approvals' scopes, and
//! which Codex version takes a context budget. `codex.rs` reads the line each eevee event came
//! from in the session's transcript with these.

use serde_json::{Value, json};

use super::codex_operations;
use crate::context_compaction::{CompactionObservation, CompactionPhase};
use crate::domain::MutationState;
use crate::providers::{
    NativeAgentStatus, NativeChildStatus, NativeSubAgentActivityKind, ProviderError, ProviderEvent,
    UserInputOption, UserInputQuestion,
};

pub(super) fn parse_user_input(
    params: &Value,
) -> Result<(Vec<UserInputQuestion>, Option<u64>), ProviderError> {
    let raw_questions = params
        .get("questions")
        .and_then(Value::as_array)
        .filter(|questions| !questions.is_empty())
        .ok_or_else(|| protocol("user-input-questions"))?;
    let mut questions = Vec::with_capacity(raw_questions.len());
    for raw in raw_questions {
        let id = required_string(raw, &["id"], "user-input-question-id")?;
        if questions
            .iter()
            .any(|question: &UserInputQuestion| question.id == id)
        {
            return Err(protocol("duplicate-user-input-question-id"));
        }
        let options = match raw.get("options") {
            None | Some(Value::Null) => None,
            Some(Value::Array(options)) => Some(
                options
                    .iter()
                    .map(|option| {
                        Ok(UserInputOption {
                            label: required_string(option, &["label"], "user-input-option-label")?,
                            description: required_string(
                                option,
                                &["description"],
                                "user-input-option-description",
                            )?,
                        })
                    })
                    .collect::<Result<Vec<_>, ProviderError>>()?,
            ),
            Some(_) => return Err(protocol("user-input-options")),
        };
        let boolean = |field, default| match raw.get(field) {
            None => Ok(default),
            Some(value) => value.as_bool().ok_or_else(|| protocol("user-input-flag")),
        };
        questions.push(UserInputQuestion {
            id,
            header: required_string(raw, &["header"], "user-input-question-header")?,
            question: required_string(raw, &["question"], "user-input-question-text")?,
            options,
            is_other: boolean("isOther", false)?,
            is_secret: boolean("isSecret", false)?,
        });
    }
    let auto_resolution_ms = match params.get("autoResolutionMs") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .ok_or_else(|| protocol("user-input-auto-resolution"))?,
        ),
    };
    Ok((questions, auto_resolution_ms))
}

#[cfg(test)]
fn normalize_item(params: &Value) -> Result<Option<ProviderEvent>, ProviderError> {
    normalize_item_with_phase(params, false)
}

pub(super) fn normalize_item_with_phase(
    params: &Value,
    completed: bool,
) -> Result<Option<ProviderEvent>, ProviderError> {
    let item = params.get("item").ok_or_else(|| protocol("item-missing"))?;
    let native_item_id = required_string(item, &["id"], "item-id")?;
    let item_type = required_string(item, &["type"], "item-type")?;
    if native_item_id.len() > 256 || item_type.len() > 256 {
        return Err(protocol("tool-identity-bounds"));
    }
    if item_type == "contextCompaction" {
        let native_session_id = required_string(params, &["threadId"], "compaction-thread-id")?;
        let native_turn_id = required_string(params, &["turnId"], "compaction-turn-id")?;
        if native_item_id.chars().any(char::is_control) {
            return Err(protocol("compaction-item-id"));
        }
        let observation = CompactionObservation {
            native_session_id,
            native_turn_id: Some(native_turn_id.clone()),
            native_agent_id: None,
            phase: if completed {
                CompactionPhase::Completed {
                    boundary_id: json!([native_turn_id, native_item_id]).to_string(),
                }
            } else {
                CompactionPhase::Started
            },
        };
        observation
            .validate()
            .map_err(|_| protocol("compaction-identity"))?;
        return Ok(Some(ProviderEvent::Compaction { observation }));
    }
    if item_type == "collabAgentToolCall" {
        let parent_native_thread_id =
            required_string(item, &["senderThreadId"], "child-parent-id")?;
        let outer_thread_id = required_string(params, &["threadId"], "notification-thread-id")?;
        if parent_native_thread_id != outer_thread_id {
            return Err(protocol("child-parent-owner-mismatch"));
        }
        let operation = required_string(item, &["tool"], "child-tool")?;
        let status = required_string(item, &["status"], "child-status")?;
        let raw_child_ids = item
            .get("receiverThreadIds")
            .and_then(Value::as_array)
            .ok_or_else(|| protocol("child-thread-ids"))?;
        let mut child_native_thread_ids = Vec::with_capacity(raw_child_ids.len());
        for raw_child_id in raw_child_ids {
            let child_id = raw_child_id
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| protocol("child-thread-id"))?;
            if child_native_thread_ids.iter().any(|id| id == child_id) {
                return Err(protocol("duplicate-child-thread-id"));
            }
            child_native_thread_ids.push(child_id.to_owned());
        }
        let raw_states = item
            .get("agentsStates")
            .and_then(Value::as_object)
            .ok_or_else(|| protocol("child-agent-states"))?;
        let mut child_statuses = Vec::with_capacity(raw_states.len());
        for (native_thread_id, state) in raw_states {
            if native_thread_id.is_empty() || !state.is_object() {
                return Err(protocol("child-agent-state"));
            }
            if !child_native_thread_ids
                .iter()
                .any(|receiver| receiver == native_thread_id)
            {
                return Err(protocol("child-agent-state-not-receiver"));
            }
            let status = required_string(state, &["status"], "child-agent-status")?;
            child_statuses.push(NativeChildStatus {
                native_thread_id: native_thread_id.clone(),
                status: parse_agent_status(&status),
            });
        }
        child_statuses.sort_by(|left, right| left.native_thread_id.cmp(&right.native_thread_id));
        return Ok(Some(ProviderEvent::ChildAgentActivity {
            native_item_id,
            parent_native_thread_id,
            child_native_thread_ids,
            child_statuses,
            operation,
            status,
        }));
    }
    if item_type == "subAgentActivity" {
        let activity = match required_string(item, &["kind"], "subagent-activity-kind")?.as_str() {
            "started" => NativeSubAgentActivityKind::Started,
            "interacted" => NativeSubAgentActivityKind::Interacted,
            "interrupted" => NativeSubAgentActivityKind::Interrupted,
            "completed" => NativeSubAgentActivityKind::Completed,
            _ => return Err(protocol("subagent-activity-kind")),
        };
        return Ok(Some(ProviderEvent::SubAgentActivity {
            native_item_id,
            agent_thread_id: required_string(
                item,
                &["agentThreadId"],
                "subagent-activity-thread-id",
            )?,
            agent_path: required_string(item, &["agentPath"], "subagent-activity-path")?,
            activity,
        }));
    }
    if matches!(
        item_type.as_str(),
        "agentMessage" | "userMessage" | "reasoning"
    ) {
        return Ok(None);
    }
    let mutation = match item_type.as_str() {
        "fileChange" => MutationState::Observed,
        "commandExecution" | "mcpToolCall" | "dynamicToolCall" => MutationState::Unknown,
        _ => MutationState::NoneObserved,
    };
    let native_turn_id = required_string(params, &["turnId"], "notification-turn-id")?;
    if native_turn_id.len() > 256 {
        return Err(protocol("tool-turn-identity-bounds"));
    }
    let operation = codex_operations::extract(item, completed).expect("non-message tool item");
    Ok(Some(ProviderEvent::NativeItemActivity {
        native_item_id,
        native_turn_id: Some(native_turn_id),
        native_agent_id: None,
        description: operation.title.clone(),
        operation: Some(operation),
        mutation,
    }))
}

pub(super) fn approval_scope(params: &Value, canonical_fallback: &str) -> String {
    params
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or(canonical_fallback)
        .to_owned()
}

fn parse_agent_status(status: &str) -> NativeAgentStatus {
    match status {
        "pendingInit" => NativeAgentStatus::PendingInit,
        "running" => NativeAgentStatus::Running,
        "interrupted" => NativeAgentStatus::Interrupted,
        "completed" => NativeAgentStatus::Completed,
        "errored" => NativeAgentStatus::Errored,
        "shutdown" => NativeAgentStatus::Shutdown,
        "notFound" => NativeAgentStatus::NotFound,
        other => NativeAgentStatus::Unrecognized(other.to_owned()),
    }
}

fn required_string(value: &Value, path: &[&str], category: &str) -> Result<String, ProviderError> {
    let mut current = value;
    for component in path {
        current = current.get(*component).ok_or_else(|| protocol(category))?;
    }
    current
        .as_str()
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| protocol(category))
}

fn protocol(category: &str) -> ProviderError {
    ProviderError::Protocol {
        category: category.to_owned(),
    }
}

/// Whether the app-server whose `initialize` said `user_agent` takes a context budget: only
/// Codex 0.153.4, the version it was checked on.
pub(super) fn budget_supported(user_agent: &str) -> bool {
    // initialize returns a user-agent, not just a semantic version.
    user_agent
        .strip_prefix("codex-cli ")
        .or_else(|| user_agent.strip_prefix("codex_cli_rs/"))
        .or_else(|| user_agent.strip_prefix("prompting_time/"))
        .or_else(|| user_agent.strip_prefix("Codex Desktop/"))
        .and_then(|s| s.split_whitespace().next())
        == Some("0.153.4")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::normalize_item;
    use crate::providers::ProviderEvent;

    #[test]
    fn compaction_completion_without_start_is_bounded_and_native_owned() {
        let params = json!({"threadId":"root","turnId":"turn","item":{"id":"boundary","type":"contextCompaction","private":"DO_NOT_RETAIN"}});
        let Some(ProviderEvent::Compaction { observation }) =
            super::normalize_item_with_phase(&params, true).unwrap()
        else {
            panic!("canonical completion missing")
        };
        assert_eq!(observation.native_session_id, "root");
        assert_eq!(observation.native_turn_id.as_deref(), Some("turn"));
        assert!(observation.native_agent_id.is_none());
        assert!(matches!(
            observation.phase,
            crate::context_compaction::CompactionPhase::Completed { .. }
        ));
        assert!(
            !serde_json::to_string(&observation)
                .unwrap()
                .contains("DO_NOT_RETAIN")
        );
        for (pointer, bad) in [
            ("/threadId", json!("")),
            ("/turnId", json!("bad\nturn")),
            ("/item/id", json!("bad\nitem")),
            ("/item/id", json!("x".repeat(257))),
        ] {
            let mut invalid = params.clone();
            *invalid.pointer_mut(pointer).unwrap() = bad;
            assert!(super::normalize_item_with_phase(&invalid, true).is_err());
        }
    }

    #[test]
    fn tool_operation_command_snapshot_selects_real_evidence() {
        let event = normalize_item(&json!({"threadId":"root","turnId":"turn-1","item": {
            "id":"command-1","type":"commandExecution","command":"cargo test","cwd":"/invented",
            "commandActions":[],"status":"completed","aggregatedOutput":"1 test passed\n",
            "exitCode":0,"durationMs":12,"private":"PRIVATE_REASONING_MARKER"
        }}))
        .unwrap()
        .unwrap();
        let ProviderEvent::NativeItemActivity {
            operation: Some(operation),
            native_turn_id,
            ..
        } = event
        else {
            panic!("missing operation")
        };
        assert_eq!(native_turn_id.as_deref(), Some("turn-1"));
        assert_eq!(operation.title, "Run cargo test");
        assert_eq!(operation.output.as_deref(), Some("1 test passed\n"));
        assert_eq!(
            operation.status,
            crate::tool_operation::ToolOperationStatus::Succeeded
        );
        assert_eq!(operation.exit_code, Some(0));
        assert_eq!(operation.duration_ms, Some(12));
        assert!(
            !serde_json::to_string(&operation)
                .unwrap()
                .contains("PRIVATE_REASONING_MARKER")
        );
    }

    #[test]
    fn completed_subagent_activity_is_a_known_success_observation() {
        let event = normalize_item(&json!({"threadId":"root", "item": {
            "id":"activity", "type":"subAgentActivity", "agentThreadId":"child",
            "agentPath":"child/path", "kind":"completed"
        }}))
        .expect("Codex 0.153.4 Completed kind must be supported")
        .unwrap();
        assert_eq!(
            serde_json::to_value(event).unwrap()["activity"],
            "completed"
        );
    }

    #[test]
    fn collab_items_reject_every_malformed_receiver_and_status_entry() {
        let malformed_receiver = json!({
            "threadId": "parent",
            "item": {
                "id": "item-1",
                "type": "collabAgentToolCall",
                "senderThreadId": "parent",
                "tool": "spawnAgent",
                "status": "inProgress",
                "receiverThreadIds": ["child", 42],
                "agentsStates": {"child": {"status": "running"}}
            }
        });
        assert!(normalize_item(&malformed_receiver).is_err());

        let malformed_status = json!({
            "threadId": "parent",
            "item": {
                "id": "item-1",
                "type": "collabAgentToolCall",
                "senderThreadId": "parent",
                "tool": "spawnAgent",
                "status": "inProgress",
                "receiverThreadIds": ["child"],
                "agentsStates": {"child": {"status": 42}}
            }
        });
        assert!(normalize_item(&malformed_status).is_err());

        let receiver_without_state = json!({
            "threadId": "parent",
            "item": {
                "id": "item-1",
                "type": "collabAgentToolCall",
                "senderThreadId": "parent",
                "tool": "spawnAgent",
                "status": "futureNonemptyStatus",
                "receiverThreadIds": ["child"],
                "agentsStates": {}
            }
        });
        assert!(normalize_item(&receiver_without_state).unwrap().is_some());

        for field in ["tool", "status"] {
            let mut missing = receiver_without_state.clone();
            missing["item"].as_object_mut().unwrap().remove(field);
            assert!(
                normalize_item(&missing).is_err(),
                "accepted missing {field}"
            );
        }
    }
}
