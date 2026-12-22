use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use prompting_time_core::domain::ConversationId;
use prompting_time_core::providers::codex::CodexAdapter;
use prompting_time_core::providers::{
    ApprovalRequestDetails, ApprovalResponse, FileChangeApprovalDetail, FileChangeKind,
    NativeAgentStatus, NativeChildStatus, NativeSubAgentActivityKind, ProviderAdapter,
    ProviderCapabilities, ProviderError, ProviderEvent, ProviderHealth, ProviderId,
    ProviderSession, ProviderTurn, ProviderTurnOwner, RequestedNetworkPermissions,
    RequestedPermissionProfile, ResumeSession, StartSession, TurnRequest, UserInputOption,
    UserInputQuestion,
};
use prompting_time_core::router::ProviderCapability;
use std::fs;
use tempfile::TempDir;
use tokio::sync::mpsc;

#[path = "support/executable.rs"]
mod executable;
use executable::executable;

#[derive(Clone, Copy)]
enum Script {
    Approval,
    Interrupted,
    Error,
}

struct FakeAdapter {
    script: Script,
    calls: Arc<Mutex<Vec<String>>>,
    owner_shutdowns: Arc<AtomicUsize>,
    turns: AtomicUsize,
}

struct TrackingTurnOwner(Arc<AtomicUsize>);

#[async_trait]
impl ProviderTurnOwner for TrackingTurnOwner {
    async fn shutdown(self: Box<Self>) -> Result<(), ProviderError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

impl FakeAdapter {
    fn new(script: Script) -> Self {
        Self {
            script,
            calls: Arc::new(Mutex::new(Vec::new())),
            owner_shutdowns: Arc::new(AtomicUsize::new(0)),
            turns: AtomicUsize::new(0),
        }
    }

    fn turns(&self) -> usize {
        self.turns.load(Ordering::SeqCst)
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl ProviderAdapter for FakeAdapter {
    fn id(&self) -> ProviderId {
        ProviderId::Codex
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
        Ok(ProviderHealth::Healthy {
            version: "test-1".to_owned(),
        })
    }

    async fn start_session(
        &self,
        _request: StartSession,
    ) -> Result<ProviderSession, ProviderError> {
        Ok(ProviderSession {
            provider: ProviderId::Codex,
            native_id: "native-session-7".to_owned(),
            native_group_id: None,
        })
    }

    async fn resume_session(
        &self,
        native_id: &str,
        _request: ResumeSession,
    ) -> Result<ProviderSession, ProviderError> {
        Ok(ProviderSession {
            provider: ProviderId::Codex,
            native_id: native_id.to_owned(),
            native_group_id: None,
        })
    }

    async fn start_turn(
        &self,
        _session: &ProviderSession,
        _request: TurnRequest,
    ) -> Result<ProviderTurn, ProviderError> {
        self.turns.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = mpsc::channel(8);
        let script = self.script;
        tokio::spawn(async move {
            sender
                .send(Ok(ProviderEvent::TurnStarted {
                    native_turn_id: "native-turn-9".to_owned(),
                }))
                .await
                .unwrap();
            match script {
                Script::Approval => {
                    sender
                        .send(Ok(ProviderEvent::ApprovalRequested {
                            request_id: "approval-3".to_owned(),
                            operation: "write".to_owned(),
                            scope: "fixture.txt".to_owned(),
                            details: None,
                        }))
                        .await
                        .unwrap();
                    sender.send(Ok(ProviderEvent::TurnCompleted)).await.unwrap();
                }
                Script::Interrupted => {
                    sender.send(Ok(ProviderEvent::Interrupted)).await.unwrap();
                }
                Script::Error => {
                    sender
                        .send(Err(ProviderError::Protocol {
                            category: "fixture".to_owned(),
                        }))
                        .await
                        .unwrap();
                }
            }
        });
        Ok(ProviderTurn::new(
            receiver,
            TrackingTurnOwner(Arc::clone(&self.owner_shutdowns)),
        ))
    }

    async fn steer(
        &self,
        _session: &ProviderSession,
        active_turn: &str,
        text: &str,
    ) -> Result<(), ProviderError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("steer:{active_turn}:{text}"));
        Ok(())
    }

    async fn respond(
        &self,
        _session: &ProviderSession,
        request_id: &str,
        response: ApprovalResponse,
    ) -> Result<(), ProviderError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("respond:{request_id}:{response:?}"));
        Ok(())
    }

    async fn interrupt(
        &self,
        _session: &ProviderSession,
        active_turn: &str,
    ) -> Result<(), ProviderError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("interrupt:{active_turn}"));
        Ok(())
    }
}

fn start_request() -> StartSession {
    StartSession {
        context_budget: prompting_time_core::context_budget::ContextBudget::provider_default(),
        conversation_id: ConversationId::new(),
        working_directory: PathBuf::from("/tmp/invented-project"),
        remote: None,
    }
}

#[tokio::test]
async fn adapter_retains_native_ids_and_orders_one_terminal_event() {
    let adapter = FakeAdapter::new(Script::Approval);
    let session = adapter.start_session(start_request()).await.unwrap();
    assert_eq!(session.native_id, "native-session-7");

    let mut stream = adapter
        .start_turn(&session, TurnRequest::new("inspect the fixture"))
        .await
        .unwrap();
    let mut events = Vec::new();
    while let Some(event) = stream.recv().await {
        events.push(event.unwrap());
    }

    assert_eq!(
        events,
        vec![
            ProviderEvent::TurnStarted {
                native_turn_id: "native-turn-9".to_owned()
            },
            ProviderEvent::ApprovalRequested {
                request_id: "approval-3".to_owned(),
                operation: "write".to_owned(),
                scope: "fixture.txt".to_owned(),
                details: None,
            },
            ProviderEvent::TurnCompleted,
        ]
    );
    assert_eq!(events.iter().filter(|event| event.is_terminal()).count(), 1);
}

#[tokio::test]
async fn adapter_contract_supports_approval_resume_and_interruption() {
    let approval = FakeAdapter::new(Script::Approval);
    let session = approval.start_session(start_request()).await.unwrap();
    approval
        .respond(&session, "approval-3", ApprovalResponse::Approved)
        .await
        .unwrap();
    assert_eq!(approval.calls(), vec!["respond:approval-3:Approved"]);

    let interrupted = FakeAdapter::new(Script::Interrupted);
    let session = interrupted.start_session(start_request()).await.unwrap();
    interrupted
        .interrupt(&session, "native-turn-9")
        .await
        .unwrap();
    assert_eq!(interrupted.calls(), vec!["interrupt:native-turn-9"]);
}

#[tokio::test]
async fn adapter_stream_errors_remain_typed() {
    let adapter = FakeAdapter::new(Script::Error);
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut stream = adapter
        .start_turn(&session, TurnRequest::new("fail predictably"))
        .await
        .unwrap();

    assert!(matches!(
        stream.recv().await.unwrap(),
        Ok(ProviderEvent::TurnStarted { .. })
    ));
    assert!(matches!(
        stream.recv().await.unwrap(),
        Err(ProviderError::Protocol { category }) if category == "fixture"
    ));
}

#[tokio::test]
async fn adapter_turn_shutdown_awaits_its_owner_once() {
    let adapter = FakeAdapter::new(Script::Interrupted);
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("shutdown fixture"))
        .await
        .unwrap();

    turn.shutdown().await.unwrap();
    turn.shutdown().await.unwrap();

    assert_eq!(adapter.owner_shutdowns.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn codex_root_terminal_owned_shutdown_interrupts_live_native_children() {
    native_child_cleanup_fixture(false, true).await;
}

#[tokio::test]
async fn codex_dropped_completed_root_still_starts_native_child_cleanup() {
    native_child_cleanup_fixture(true, true).await;
}

#[tokio::test]
async fn codex_root_cancellation_rejects_child_control_and_awaits_child_interruption() {
    native_child_cleanup_fixture(false, false).await;
}

async fn native_child_cleanup_fixture(drop_owner: bool, root_completed: bool) {
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("interrupt.json");
    let extract_id = response_id_shell("request_id");
    let root_end = if root_completed {
        r#"printf '%s\n' '{"method":"turn/completed","params":{"threadId":"root","turn":{"id":"root-turn","status":"completed"}}}'"#.to_owned()
    } else {
        format!(
            r#"
printf '%s\n' '{{"id":"child-control","method":"item/commandExecution/requestApproval","params":{{"threadId":"child","turnId":"child-turn","itemId":"synthetic","startedAtMs":1}}}}'
IFS= read -r line
expect_line '"error"' || exit 3
expect_line '"id":"child-control"' || exit 4
IFS= read -r line
expect_line '"threadId":"root"' || exit 5
{extract_id}
printf '{{"id":%s,"result":{{}}}}\n' "$request_id"
printf '%s\n' '{{"method":"turn/completed","params":{{"threadId":"root","turn":{{"id":"root-turn","status":"interrupted"}}}}}}'
"#
        )
    };
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"root","sessionId":"session"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"turn":{{"id":"root-turn"}}}}}}\n' "$request_id"
printf '%s\n' '{{"method":"thread/started","params":{{"thread":{{"id":"child","parentThreadId":"root","source":{{"subAgent":{{"thread_spawn":{{"parent_thread_id":"root","depth":1}}}}}}}}}}}}'
printf '%s\n' '{{"method":"turn/started","params":{{"threadId":"child","turn":{{"id":"child-turn"}}}}}}'
{root_end}
IFS= read -r line
printf '%s' "$line" > '{0}.tmp'
mv '{0}.tmp' '{0}'
{extract_id}
printf '{{"id":%s,"result":{{}}}}\n' "$request_id"
printf '%s\n' '{{"method":"turn/completed","params":{{"threadId":"child","turn":{{"id":"child-turn","status":"interrupted"}}}}}}'
sleep 30
"#,
        log.display()
    );
    let (_fixture, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("invented"))
        .await
        .unwrap();
    let observed = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while let Some(event) = turn.recv().await {
            let event = event?;
            if event.is_terminal() || (!root_completed && event.control_request_id().is_some()) {
                break;
            }
        }
        Ok::<_, ProviderError>(())
    })
    .await;
    let cleanup = if drop_owner {
        drop(turn);
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while !log.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(|_| ProviderError::Protocol {
            category: "dropped-owner-child-cleanup-missing".into(),
        })
    } else {
        turn.shutdown().await
    };
    let shutdown = adapter.shutdown().await;
    observed.unwrap().unwrap();
    cleanup.unwrap();
    shutdown.unwrap();
    let request: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(log)
            .expect("child interruption must be awaited before owned shutdown returns"),
    )
    .unwrap();
    assert_eq!(request["method"], "turn/interrupt");
    assert_eq!(
        request["params"],
        serde_json::json!({"threadId":"child","turnId":"child-turn"})
    );
}

#[tokio::test]
async fn codex_adapter_shutdown_awaits_app_server_reaping() {
    let process_directory = tempfile::tempdir().unwrap();
    let pid_file = process_directory.path().join("pid");
    let pid_text = pid_file.to_string_lossy();
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
printf '%s' "$$" > '{pid_text}'
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let pid = fs::read_to_string(&pid_file).unwrap();

    adapter.shutdown().await.unwrap();

    assert!(
        !std::process::Command::new("/bin/kill")
            .args(["-0", &pid])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success()),
        "adapter shutdown returned before its app-server process was reaped"
    );
}

#[tokio::test]
async fn codex_initialization_timeout_reaps_the_provisional_app_server() {
    let process_directory = tempfile::tempdir().unwrap();
    let pid_file = process_directory.path().join("pid");
    let pid_text = pid_file.to_string_lossy();
    let script = format!(
        r#"
printf '%s' "$$" > '{pid_text}'
IFS= read -r line
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        CodexAdapter::connect_with_initialization_timeout(
            binary,
            std::time::Duration::from_secs(2),
        ),
    )
    .await
    .expect("owned initialization cleanup exceeded its outer test bound");
    let error = match result {
        Ok(_) => panic!("hung initialization unexpectedly succeeded"),
        Err(error) => error,
    };
    assert!(matches!(
        error,
        ProviderError::Transport { category }
            if category == "codex-initialization-timeout"
    ));

    let pid = fs::read_to_string(&pid_file).unwrap();
    assert!(
        !std::process::Command::new("/bin/kill")
            .args(["-0", &pid])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success()),
        "connect returned before its provisional app-server process was reaped"
    );
}

fn fake_codex(script: &str) -> (TempDir, PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("codex-fixture");
    // Protocol fixtures use invented capabilities. Dedicated thinking fixtures exercise
    // malformed metadata, pagination and effort choices without this convenience shim.
    let metadata = r#"
read_fixture_line() {
  while IFS= read -r line; do
    case "$line" in
      *'"method":"model/list"'*)
        metadata_id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
        printf '{"id":%s,"result":{"data":[{"model":"fixture-model","defaultReasoningEffort":"medium","supportedReasoningEfforts":[{"reasoningEffort":"medium"}]},{"model":"invented-model","defaultReasoningEffort":"medium","supportedReasoningEfforts":[{"reasoningEffort":"medium"}]}],"nextCursor":null}}\n' "$metadata_id"
        ;;
      *'"method":"config/read"'*)
        metadata_id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
        printf '{"id":%s,"result":{"config":{"model_reasoning_effort":null}}}\n' "$metadata_id"
        ;;
      *) return 0 ;;
    esac
  done
  return 1
}
# Fails the script unless the line read last contains $1, without starting grep: a fixture
# under load must still answer within the adapter's 1 s for an interrupt.
expect_line() {
  case "$line" in *"$1"*) return 0 ;; esac
  return 1
}
"#;
    let script = script
        .replace("IFS= read -r line", "read_fixture_line")
        .replace(
            "\"result\":{\"thread\":",
            "\"result\":{\"model\":\"fixture-model\",\"thread\":",
        );
    executable(
        &binary,
        &format!("#!/bin/sh\nset -eu\n{metadata}\n{script}\n"),
    );
    (directory, binary)
}

/// Shell that sets `variable` to the line's request id: the digits after its first `"id":`, the
/// top-level id since serde_json writes keys in order. It uses no subprocess, as `expect_line`.
fn response_id_shell(variable: &str) -> String {
    format!("{variable}=${{line#*\\\"id\\\":}}; {variable}=${{{variable}%%[!0-9]*}}")
}

#[tokio::test]
async fn codex_adapter_handshakes_and_uses_explicit_safe_session_policy() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
[ "$1" = "app-server" ]
IFS= read -r line
expect_line '"method":"initialize"'
expect_line '"name":"prompting_time"'
expect_line '"title":"Prompting Time"'
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
expect_line '"method":"initialized"'
IFS= read -r line
expect_line '"method":"thread/start"'
expect_line '"cwd":"/tmp/invented-project"'
expect_line '"approvalPolicy":"on-request"'
expect_line '"sandbox":"workspace-write"'
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-7","sessionId":"session-3"}}}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);

    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();

    assert_eq!(session.provider, ProviderId::Codex);
    assert_eq!(session.native_id, "thread-7");
    assert_eq!(session.native_group_id.as_deref(), Some("session-3"));
}

#[tokio::test]
async fn codex_adapter_correlates_out_of_order_responses_by_request_id() {
    let extract_first = response_id_shell("first_id");
    let extract_second = response_id_shell("second_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_first}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$first_id"
IFS= read -r line
IFS= read -r line
{extract_first}
IFS= read -r line
{extract_second}
[ "$second_id" -gt "$first_id" ]
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-second","sessionId":"session-second"}}}}}}\n' "$second_id"
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-first","sessionId":"session-first"}}}}}}\n' "$first_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();

    let (first, second) = tokio::join!(
        adapter.start_session(start_request()),
        adapter.start_session(start_request())
    );

    assert!(first.unwrap().native_id.contains("thread-first"));
    assert!(second.unwrap().native_id.contains("thread-second"));
}

#[tokio::test]
async fn abandoned_codex_requests_release_pending_capacity_and_late_replies_are_harmless() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
i=1
while [ "$i" -le 130 ]; do
  IFS= read -r line
  i=$((i + 1))
done
i=1
while [ "$i" -le 130 ]; do
  printf '{{"id":%s,"result":{{"thread":{{"id":"thread-late","sessionId":"session-late"}}}}}}\n' "$i"
  i=$((i + 1))
done
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-responsive","sessionId":"session-responsive"}}}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();

    for _ in 0..130 {
        let abandoned_adapter = adapter.clone();
        let request =
            tokio::spawn(async move { abandoned_adapter.start_session(start_request()).await });
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        request.abort();
        let _ = request.await;
    }

    let session = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        adapter.start_session(start_request()),
    )
    .await
    .expect("abandoned requests permanently consumed pending capacity")
    .unwrap();
    assert_eq!(session.native_id, "thread-responsive");
}

#[tokio::test]
async fn numeric_and_string_codex_server_request_ids_remain_distinct() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-7","sessionId":"session-3"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-7","turn":{{"id":"turn-9","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-9","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"method":"item/commandExecution/requestApproval","id":5,"params":{{"threadId":"thread-7","turnId":"turn-9","itemId":"command-5","startedAtMs":1,"reason":"numeric"}}}}\n'
printf '{{"method":"item/commandExecution/requestApproval","id":"number:5","params":{{"threadId":"thread-7","turnId":"turn-9","itemId":"command-string-5","startedAtMs":2,"reason":"string"}}}}\n'
IFS= read -r line
IFS= read -r line
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("request colliding ids"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    let first = turn.recv().await.unwrap().unwrap();
    let second = turn.recv().await.unwrap().unwrap();
    let ProviderEvent::ApprovalRequested {
        request_id: first_id,
        ..
    } = first
    else {
        panic!("expected first approval");
    };
    let ProviderEvent::ApprovalRequested {
        request_id: second_id,
        ..
    } = second
    else {
        panic!("expected second approval");
    };
    assert_ne!(first_id, second_id);
    adapter
        .respond(&session, &first_id, ApprovalResponse::Denied)
        .await
        .unwrap();
    adapter
        .respond(&session, &second_id, ApprovalResponse::Denied)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_same_raw_id_is_independent_in_client_and_server_directions() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-opposite-id","sessionId":"session-opposite-id"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-opposite-id","turn":{{"id":"turn-opposite-id","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-opposite-id","turnId":"turn-opposite-id","itemId":"command-opposite-id","startedAtMs":1,"command":"printf invented","cwd":"/invented/project"}}}}\n' "$request_id"
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-opposite-id","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line "\"id\":$request_id"
expect_line '"decision":"decline"'
printf '{{"method":"turn/completed","params":{{"threadId":"thread-opposite-id","turn":{{"id":"turn-opposite-id","items":[],"status":"completed"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("same ID in opposite directions"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    let request_id = match turn.recv().await.unwrap().unwrap() {
        ProviderEvent::ApprovalRequested { request_id, .. } => request_id,
        event => panic!("expected approval, got {event:?}"),
    };
    assert!(request_id.starts_with("number:"));
    adapter
        .respond(&session, &request_id, ApprovalResponse::Denied)
        .await
        .unwrap();
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnCompleted
    );
}

#[tokio::test]
async fn malformed_client_response_id_is_connection_fatal() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
printf '{{"id":null,"result":{{"thread":{{"id":"thread-invalid-response"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();

    assert!(adapter.start_session(start_request()).await.is_err());
    wait_for_unavailable(&adapter).await;
}

#[tokio::test]
async fn codex_approval_response_must_match_its_active_session_and_turn() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-a","sessionId":"session-a"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-a","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"method":"item/commandExecution/requestApproval","id":"approval-a","params":{{"threadId":"thread-a","turnId":"turn-a","itemId":"command-a","startedAtMs":1}}}}\n'
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-b","sessionId":"session-b"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line '"id":"approval-a"'
expect_line '"decision":"accept"'
printf '{{"method":"turn/completed","params":{{"threadId":"thread-a","turn":{{"id":"turn-a","items":[],"status":"completed"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session_a = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session_a, TurnRequest::new("request invented approval"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    let request_id = match turn.recv().await.unwrap().unwrap() {
        ProviderEvent::ApprovalRequested { request_id, .. } => request_id,
        event => panic!("expected approval, got {event:?}"),
    };
    let session_b = adapter.start_session(start_request()).await.unwrap();
    assert!(matches!(
        adapter
            .respond(&session_b, &request_id, ApprovalResponse::Approved)
            .await,
        Err(ProviderError::Protocol { category }) if category == "server-request-owner-mismatch"
    ));
    adapter
        .respond(&session_a, &request_id, ApprovalResponse::Approved)
        .await
        .unwrap();
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnCompleted
    );
    turn.shutdown().await.unwrap();
}

#[tokio::test]
async fn terminal_codex_turn_rejects_and_forgets_every_outstanding_request() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-terminal","sessionId":"session-terminal"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-terminal","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"method":"item/commandExecution/requestApproval","id":"approval-terminal","params":{{"threadId":"thread-terminal","turnId":"turn-terminal","itemId":"command-terminal","startedAtMs":1000}}}}\n'
printf '{{"method":"item/fileChange/patchUpdated","params":{{"threadId":"thread-terminal","turnId":"turn-terminal","itemId":"file-terminal","changes":[{{"path":"/invented/project/file.txt","kind":{{"type":"add"}},"diff":""}}]}}}}\n'
printf '{{"method":"item/fileChange/requestApproval","id":"file-terminal","params":{{"threadId":"thread-terminal","turnId":"turn-terminal","itemId":"file-terminal","startedAtMs":1002}}}}\n'
printf '{{"method":"turn/completed","params":{{"threadId":"thread-terminal","turn":{{"id":"turn-terminal","items":[],"status":"completed"}}}}}}\n'
IFS= read -r line
IFS= read -r second
printf '%s\n%s' "$line" "$second" | grep -q '"id":"approval-terminal"'
printf '%s\n%s' "$line" "$second" | grep -q '"id":"file-terminal"'
printf '%s\n%s' "$line" "$second" | grep -q '"code":-32004'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("finish before approval"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    let mut request_ids = Vec::new();
    for _ in 0..2 {
        match turn.recv().await.unwrap().unwrap() {
            ProviderEvent::ApprovalRequested { request_id, .. } => request_ids.push(request_id),
            event => panic!("expected approval, got {event:?}"),
        }
    }
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnCompleted
    );
    for request_id in request_ids {
        assert!(matches!(
            adapter
                .respond(&session, &request_id, ApprovalResponse::Approved)
                .await,
            Err(ProviderError::Protocol { category }) if category == "unknown-server-request"
        ));
    }
    turn.shutdown().await.unwrap();
}

#[tokio::test]
async fn delayed_completion_from_a_prior_turn_cannot_complete_the_current_turn() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-7","sessionId":"session-3"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-7","turn":{{"id":"turn-old","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-old","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"method":"turn/completed","params":{{"threadId":"thread-7","turn":{{"id":"turn-old","items":[],"status":"completed"}}}}}}\n'
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-7","turn":{{"id":"turn-new","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-new","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"method":"turn/completed","params":{{"threadId":"thread-7","turn":{{"id":"turn-old","items":[],"status":"completed"}}}}}}\n'
printf '{{"method":"item/commandExecution/requestApproval","id":"approval-old","params":{{"threadId":"thread-7","turnId":"turn-old","itemId":"command-old"}}}}\n'
IFS= read -r line
expect_line '"id":"approval-old"'
expect_line '"code":-32003'
printf '{{"method":"item/agentMessage/delta","params":{{"threadId":"thread-7","turnId":"turn-new","itemId":"message-new","delta":"NEW"}}}}\n'
printf '{{"method":"turn/completed","params":{{"threadId":"thread-7","turn":{{"id":"turn-new","items":[],"status":"completed"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut first = adapter
        .start_turn(&session, TurnRequest::new("first"))
        .await
        .unwrap();
    assert!(matches!(
        first.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert_eq!(
        first.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnCompleted
    );
    first.shutdown().await.unwrap();

    let mut second = adapter
        .start_turn(&session, TurnRequest::new("second"))
        .await
        .unwrap();
    assert!(
        matches!(second.recv().await.unwrap().unwrap(), ProviderEvent::TurnStarted { native_turn_id } if native_turn_id == "turn-new")
    );
    assert!(
        matches!(second.recv().await.unwrap().unwrap(), ProviderEvent::AssistantMessageDelta { content, .. } if content == "NEW")
    );
    assert_eq!(
        second.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnCompleted
    );
}

#[tokio::test]
async fn codex_health_becomes_unavailable_when_the_dispatcher_process_exits() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
exit 0
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();

    let health = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let health = adapter.health().await.unwrap();
            if matches!(health, ProviderHealth::Unavailable { .. }) {
                break health;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("dead Codex app-server remained healthy");
    assert!(matches!(health, ProviderHealth::Unavailable { .. }));
}

#[tokio::test]
async fn codex_first_subagent_resolves_metadata_before_activity_and_root_terminal() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"invented-root","sessionId":"invented-session"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"turn":{{"id":"invented-turn"}}}}}}\n' "$request_id"
printf '{{"method":"item/started","params":{{"threadId":"invented-root","turnId":"invented-turn","item":{{"type":"subAgentActivity","id":"invented-activity","agentThreadId":"invented-child","agentPath":"invented/path","kind":"started"}}}}}}\n'
printf '{{"method":"item/completed","params":{{"threadId":"invented-root","turnId":"invented-turn","item":{{"type":"subAgentActivity","id":"invented-activity","agentThreadId":"invented-child","agentPath":"invented/path","kind":"started"}}}}}}\n'
printf '{{"method":"turn/completed","params":{{"threadId":"invented-root","turn":{{"id":"invented-turn","status":"completed"}}}}}}\n'
IFS= read -r line
expect_line '"method":"thread/read"' || exit 3
expect_line '"includeTurns":false' || exit 4
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"invented-child","parentThreadId":"invented-root","source":{{"subAgent":{{"thread_spawn":{{"parent_thread_id":"invented-root","depth":1,"agent_path":"invented/path"}}}}}}}}}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("invented recursion"))
        .await
        .unwrap();
    let events = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let mut events = Vec::new();
        while let Some(event) = turn.recv().await {
            let terminal = event.as_ref().is_ok_and(ProviderEvent::is_terminal);
            events.push(event);
            if terminal {
                break;
            }
        }
        events
    })
    .await;
    let shutdown = turn.shutdown().await;
    adapter.shutdown().await.unwrap();
    shutdown.unwrap();
    let events = events
        .unwrap()
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        matches!(events.get(1), Some(ProviderEvent::ChildAgentActivity {
        parent_native_thread_id, child_native_thread_ids, ..
    }) if parent_native_thread_id == "invented-root" && child_native_thread_ids == &["invented-child"]),
        "metadata must declare the first child before its activity: {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, ProviderEvent::SubAgentActivity { .. }))
            .count(),
        1
    );
    assert!(matches!(events.last(), Some(ProviderEvent::TurnCompleted)));
}

fn invented_activity(observer: &str, target: &str, id: &str, kind: &str) -> serde_json::Value {
    serde_json::json!({"method":"item/started", "params":{"threadId":observer,"turnId":"invented-turn",
        "item":{"type":"subAgentActivity","id":id,"agentThreadId":target,"agentPath":format!("path/{target}"),"kind":kind}}})
}

fn invented_metadata(id: &str, parent: &str, depth: u64) -> serde_json::Value {
    serde_json::json!({"thread":{"id":id,"parentThreadId":parent,"source":{"subAgent":{"thread_spawn":{
        "parent_thread_id":parent,"depth":depth,"agent_path":format!("path/{id}")}}}}})
}

async fn lineage_fixture(
    messages: Vec<serde_json::Value>,
    metadata: Vec<serde_json::Value>,
) -> Vec<Result<ProviderEvent, ProviderError>> {
    let extract_id = response_id_shell("request_id");
    let mut script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"invented-root","sessionId":"invented-session"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"turn":{{"id":"invented-turn"}}}}}}\n' "$request_id"
"#
    );
    for message in messages.into_iter().chain([serde_json::json!({"method":"turn/completed","params":{"threadId":"invented-root","turn":{"id":"invented-turn","status":"completed"}}})]) {
        script.push_str(&format!("printf '%s\\n' '{message}'\n"));
    }
    for result in metadata {
        script.push_str(&format!("IFS= read -r line\nexpect_line '\"includeTurns\":false' || exit 3\n{extract_id}\nprintf '{{\"id\":%s,\"result\":{result}}}\\n' \"$request_id\"\n"));
    }
    script.push_str("sleep 30\n");
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("invented recursion"))
        .await
        .unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let mut events = Vec::new();
        while let Some(event) = turn.recv().await {
            let terminal = event.as_ref().is_ok_and(ProviderEvent::is_terminal) || event.is_err();
            events.push(event);
            if terminal {
                break;
            }
        }
        events
    })
    .await;
    let _ = turn.shutdown().await;
    let _ = adapter.shutdown().await;
    result.expect("lineage fixture must terminate within its bound")
}

#[tokio::test]
async fn codex_root_observes_grandchild_with_authoritative_depth_and_completed_status() {
    use prompting_time_core::store::{NewConversation, ProviderEventRecord, Store};
    let events = lineage_fixture(
        vec![
            invented_activity("invented-root", "grandchild", "grandchild-start", "started"),
            invented_activity(
                "invented-root",
                "grandchild",
                "grandchild-done",
                "completed",
            ),
            invented_activity("invented-root", "child", "child-done", "completed"),
        ],
        vec![
            invented_metadata("grandchild", "child", 2),
            invented_metadata("child", "invented-root", 1),
        ],
    )
    .await;
    let store = Store::open_in_memory().await.unwrap();
    let conversation = store
        .create_conversation(NewConversation::projectless("invented lineage"))
        .await
        .unwrap();
    let (run, root) = store
        .create_run(conversation.id, ProviderId::Codex)
        .await
        .unwrap();
    store
        .bind_native_session(run.id, "invented-root")
        .await
        .unwrap();
    for event in events.into_iter().collect::<Result<Vec<_>, _>>().unwrap() {
        let record = match event {
            ProviderEvent::TurnStarted { .. } => ProviderEventRecord::started(),
            ProviderEvent::ChildAgentActivity {
                native_item_id,
                parent_native_thread_id,
                child_native_thread_ids,
                child_statuses,
                operation,
                status,
            } => ProviderEventRecord::child_agent(
                native_item_id,
                parent_native_thread_id,
                child_native_thread_ids,
                child_statuses,
                operation,
                status,
            ),
            ProviderEvent::SubAgentActivity {
                native_item_id,
                agent_thread_id,
                agent_path,
                activity,
            } => ProviderEventRecord::sub_agent(
                native_item_id,
                agent_thread_id,
                agent_path,
                activity,
            ),
            ProviderEvent::TurnCompleted => ProviderEventRecord::completed(),
            _ => panic!("unexpected event"),
        };
        store
            .append_run_event(run.id, root.id, record)
            .await
            .unwrap();
    }
    let tree = store
        .load_agent_page(conversation.id, None, 10)
        .await
        .unwrap();
    assert_eq!(tree.items.len(), 3);
    for depth in 0..=2 {
        let node = tree.items.iter().find(|item| item.depth == depth).unwrap();
        assert_eq!(
            node.agent.status,
            prompting_time_core::domain::AgentStatus::Completed
        );
        if depth > 0 {
            assert_eq!(
                node.agent.parent_id,
                Some(
                    tree.items
                        .iter()
                        .find(|item| item.depth == depth - 1)
                        .unwrap()
                        .agent
                        .id
                )
            );
        }
    }
}

#[tokio::test]
async fn codex_descendant_activity_waits_for_verified_observer_then_resolves_its_child() {
    let events = lineage_fixture(
        vec![
            invented_activity("invented-root", "child", "child-start", "started"),
            invented_activity("child", "grandchild", "grandchild-start", "started"),
            invented_activity("child", "grandchild", "grandchild-done", "completed"),
            invented_activity("invented-root", "child", "child-done", "completed"),
        ],
        vec![
            invented_metadata("child", "invented-root", 1),
            invented_metadata("grandchild", "child", 2),
        ],
    )
    .await;
    let events = events.into_iter().collect::<Result<Vec<_>, _>>().unwrap();
    let relationships = events
        .iter()
        .filter_map(|event| {
            if let ProviderEvent::ChildAgentActivity {
                parent_native_thread_id,
                child_native_thread_ids,
                ..
            } = event
            {
                Some((
                    parent_native_thread_id.as_str(),
                    child_native_thread_ids[0].as_str(),
                ))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(
        relationships,
        [("invented-root", "child"), ("child", "grandchild")]
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                ProviderEvent::SubAgentActivity {
                    activity: NativeSubAgentActivityKind::Completed,
                    ..
                }
            ))
            .count(),
        2
    );
    assert!(matches!(events.last(), Some(ProviderEvent::TurnCompleted)));
}

#[tokio::test]
async fn codex_rejects_conflicting_and_foreign_child_metadata_before_identity_delivery() {
    let mut cases = Vec::new();
    let mut mismatch = invented_metadata("wrong-id", "invented-root", 1);
    cases.push(vec![mismatch.clone()]);
    mismatch = invented_metadata("child", "invented-root", 1);
    mismatch["thread"]["source"]["subAgent"]["thread_spawn"]["parent_thread_id"] =
        "foreign-parent".into();
    cases.push(vec![mismatch]);
    mismatch = invented_metadata("child", "invented-root", 1);
    mismatch["thread"]["source"]["subAgent"]["thread_spawn"]["agent_path"] = "wrong/path".into();
    cases.push(vec![mismatch]);
    cases.push(vec![invented_metadata("child", "child", 1)]);
    cases.push(vec![
        invented_metadata("child", "parent", 2),
        invented_metadata("parent", "child", 1),
    ]);
    cases.push(vec![invented_metadata("child", "invented-root", 2)]);
    cases.push(vec![
        invented_metadata("child", "foreign-root", 1),
        serde_json::json!({"thread":{"id":"foreign-root","source":"cli","parentThreadId":null}}),
    ]);
    for metadata in cases {
        let events = lineage_fixture(
            vec![invented_activity(
                "invented-root",
                "child",
                "start",
                "started",
            )],
            metadata,
        )
        .await;
        assert!(
            events.iter().any(Result::is_err),
            "invalid lineage must fail explicitly"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Ok(ProviderEvent::ChildAgentActivity { .. }))),
            "invalid chain must never publish a partial identity"
        );
    }
}

#[tokio::test]
async fn codex_unknown_activity_kind_never_proves_child_completion() {
    let events = lineage_fixture(
        vec![invented_activity(
            "invented-root",
            "child",
            "future",
            "future-completion",
        )],
        vec![],
    )
    .await;
    assert!(events.iter().any(|event| matches!(event, Err(ProviderError::Protocol { category }) if category == "subagent-activity-kind")));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Ok(ProviderEvent::TurnCompleted)))
    );
}

#[tokio::test]
async fn codex_adapter_streams_schema_valid_fixture_events() {
    let fixture = include_str!("fixtures/codex/session.jsonl");
    let mut script = String::new();
    for line in fixture.lines() {
        let envelope: serde_json::Value = serde_json::from_str(line).unwrap();
        if envelope["direction"] == "client" {
            script.push_str("IFS= read -r line || exit 1\n");
        } else {
            let message = serde_json::to_string(&envelope["message"]).unwrap();
            assert!(!message.contains('\''));
            if envelope["message"]["id"].is_number() && envelope["message"].get("method").is_none()
            {
                let id = envelope["message"]["id"].to_string();
                let message = message.replacen(&format!("\"id\":{id}"), "\"id\":%s", 1);
                script.push_str(&response_id_shell("fixture_response_id"));
                script.push_str(&format!(
                    "\nprintf '{message}\\n' \"$fixture_response_id\"\n"
                ));
            } else {
                script.push_str(&format!("printf '%s\\n' '{message}'\n"));
            }
        }
    }
    script.push_str("sleep 30\n");
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    assert_eq!(session.native_id, "thread-invented-1");
    assert_eq!(
        session.native_group_id.as_deref(),
        Some("session-invented-1")
    );
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("Inspect the invented fixture."))
        .await
        .unwrap();
    let mut saw_message = false;
    let mut saw_child = false;
    let mut saw_subagent = false;
    loop {
        match turn.recv().await.unwrap().unwrap() {
            ProviderEvent::AssistantMessageDelta { content, .. } => {
                saw_message |= content == "READY"
            }
            ProviderEvent::ChildAgentActivity { .. } => saw_child = true,
            ProviderEvent::SubAgentActivity { .. } => saw_subagent = true,
            ProviderEvent::ApprovalRequested { request_id, .. } => {
                adapter
                    .respond(&session, &request_id, ApprovalResponse::Approved)
                    .await
                    .unwrap();
            }
            ProviderEvent::UserInputRequested { request_id, .. } => {
                adapter
                    .respond(
                        &session,
                        &request_id,
                        ApprovalResponse::Answers(BTreeMap::from([
                            ("question-a".to_owned(), vec!["alpha".to_owned()]),
                            ("question-b".to_owned(), vec!["invented".to_owned()]),
                        ])),
                    )
                    .await
                    .unwrap();
            }
            ProviderEvent::TurnCompleted => break,
            _ => {}
        }
    }
    assert!(saw_message && saw_child && saw_subagent);
    turn.shutdown().await.unwrap();
    assert!(fixture.contains("\"decision\":\"accept\""));
    assert!(!fixture.contains(concat!("/", "Users/")));
}

#[tokio::test]
async fn codex_adapter_normalizes_streamed_native_items_children_and_approval() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-7","sessionId":"session-3"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-7","turn":{{"id":"turn-9","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-9","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"method":"item/agentMessage/delta","params":{{"threadId":"thread-7","turnId":"turn-9","itemId":"message-item-2","delta":"READY"}}}}\n'
printf '{{"method":"item/started","params":{{"threadId":"thread-7","turnId":"turn-9","startedAtMs":1000,"item":{{"type":"commandExecution","id":"command-item-3","command":"printf READY","commandActions":[],"cwd":"/invented/project","status":"inProgress"}}}}}}\n'
printf '{{"method":"item/started","params":{{"threadId":"thread-7","turnId":"turn-9","startedAtMs":1001,"item":{{"type":"collabAgentToolCall","id":"child-item-4","tool":"spawnAgent","status":"inProgress","senderThreadId":"thread-7","receiverThreadIds":["thread-child-8"],"agentsStates":{{"thread-child-8":{{"status":"running"}}}}}}}}}}\n'
printf '{{"method":"item/started","params":{{"threadId":"thread-7","turnId":"turn-9","startedAtMs":1001,"item":{{"type":"subAgentActivity","id":"subagent-item-5","agentThreadId":"thread-child-8","agentPath":"researcher","kind":"interacted"}}}}}}\n'
printf '{{"method":"item/commandExecution/requestApproval","id":"approval-5","params":{{"threadId":"thread-7","turnId":"turn-9","itemId":"command-item-3","startedAtMs":1002,"command":"printf READY","cwd":"/invented/project","reason":"Run the invented command."}}}}\n'
printf '{{"method":"future/inventedNotification","params":{{"threadId":"thread-7","turnId":"turn-9"}}}}\n'
IFS= read -r line
expect_line '"id":"approval-5"'
expect_line '"decision":"accept"'
printf '{{"method":"item/tool/requestUserInput","id":"input-6","params":{{"threadId":"thread-7","turnId":"turn-9","itemId":"input-item-6","autoResolutionMs":5000,"questions":[{{"id":"question-a","header":"Choice","question":"Which invented option?","options":[{{"label":"Alpha","description":"First invented option"}}],"isOther":true,"isSecret":false}},{{"id":"question-b","header":"Token","question":"Supply an invented token?","options":null,"isOther":false,"isSecret":true}}]}}}}\n'
IFS= read -r line
expect_line '"id":"input-6"'
expect_line '"question-a":{{"answers":["alpha"]}}'
expect_line '"question-b":{{"answers":["invented-token","second"]}}'
printf '{{"method":"item/completed","params":{{"threadId":"thread-7","turnId":"turn-9","item":{{"type":"commandExecution","id":"command-item-3","command":"printf READY","cwd":"/invented/project","status":"completed","aggregatedOutput":"READY","exitCode":0,"durationMs":12}}}}}}\n'
printf '{{"method":"item/completed","params":{{"threadId":"thread-7","turnId":"turn-9","item":{{"type":"reasoning","id":"reasoning-item","content":"PRIVATE_REASONING_MARKER"}}}}}}\n'
printf '{{"method":"turn/completed","params":{{"threadId":"thread-7","turn":{{"id":"turn-9","items":[],"status":"completed"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("inspect invented data"))
        .await
        .unwrap();

    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted {
            native_turn_id: "turn-9".to_owned(),
        }
    );
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::AssistantMessageDelta {
            native_item_id: "message-item-2".to_owned(),
            content: "READY".to_owned(),
        }
    );
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::NativeItemActivity { native_item_id, native_turn_id, operation: Some(operation), mutation: prompting_time_core::domain::MutationState::Unknown, .. }
            if native_item_id == "command-item-3" && native_turn_id.as_deref() == Some("turn-9")
                && operation.title == "Run printf READY" && operation.input.as_deref() == Some("printf READY")
                && operation.context.as_deref() == Some("/invented/project") && operation.status == prompting_time_core::tool_operation::ToolOperationStatus::Running
    ));
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::ChildAgentActivity { native_item_id, parent_native_thread_id, child_native_thread_ids, child_statuses, .. }
            if native_item_id == "child-item-4"
                && parent_native_thread_id == "thread-7"
                && child_native_thread_ids == vec!["thread-child-8"]
                && child_statuses == vec![NativeChildStatus {
                    native_thread_id: "thread-child-8".to_owned(),
                    status: NativeAgentStatus::Running,
                }]
    ));
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::SubAgentActivity {
            native_item_id: "subagent-item-5".to_owned(),
            agent_thread_id: "thread-child-8".to_owned(),
            agent_path: "researcher".to_owned(),
            activity: NativeSubAgentActivityKind::Interacted,
        }
    );
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::ApprovalRequested { request_id, details, .. }
            if request_id == "string:approval-5"
                && details == Some(ApprovalRequestDetails::CommandExecution {
                    command: Some("printf READY".to_owned()),
                    cwd: Some("/invented/project".to_owned()),
                })
    ));
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::Unrecognized {
            method: "future/inventedNotification".to_owned(),
        }
    );

    adapter
        .respond(&session, "string:approval-5", ApprovalResponse::Approved)
        .await
        .unwrap();
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::UserInputRequested {
            request_id: "string:input-6".to_owned(),
            questions: vec![
                UserInputQuestion {
                    id: "question-a".to_owned(),
                    header: "Choice".to_owned(),
                    question: "Which invented option?".to_owned(),
                    options: Some(vec![UserInputOption {
                        label: "Alpha".to_owned(),
                        description: "First invented option".to_owned(),
                    }]),
                    is_other: true,
                    is_secret: false,
                },
                UserInputQuestion {
                    id: "question-b".to_owned(),
                    header: "Token".to_owned(),
                    question: "Supply an invented token?".to_owned(),
                    options: None,
                    is_other: false,
                    is_secret: true,
                },
            ],
            auto_resolution_ms: Some(5000),
        }
    );
    assert!(matches!(
        adapter
            .respond(
                &session,
                "string:input-6",
                ApprovalResponse::Answer("must not be copied".to_owned()),
            )
            .await,
        Err(ProviderError::Protocol { category }) if category == "response-kind-mismatch"
    ));
    assert!(matches!(
        adapter
            .respond(
                &session,
                "string:input-6",
                ApprovalResponse::Answers(BTreeMap::from([(
                    "question-a".to_owned(),
                    vec!["alpha".to_owned()],
                )])),
            )
            .await,
        Err(ProviderError::Protocol { category }) if category == "user-input-answer-shape"
    ));
    adapter
        .respond(
            &session,
            "string:input-6",
            ApprovalResponse::Answers(BTreeMap::from([
                ("question-a".to_owned(), vec!["alpha".to_owned()]),
                (
                    "question-b".to_owned(),
                    vec!["invented-token".to_owned(), "second".to_owned()],
                ),
            ])),
        )
        .await
        .unwrap();
    let completed = turn.recv().await.unwrap().unwrap();
    assert!(
        matches!(&completed, ProviderEvent::NativeItemActivity { native_item_id, native_turn_id, operation: Some(operation), .. }
        if native_item_id == "command-item-3" && native_turn_id.as_deref() == Some("turn-9") && operation.output.as_deref() == Some("READY")
            && operation.status == prompting_time_core::tool_operation::ToolOperationStatus::Succeeded && operation.exit_code == Some(0) && operation.duration_ms == Some(12))
    );
    assert!(
        !serde_json::to_string(&completed)
            .unwrap()
            .contains("PRIVATE_REASONING_MARKER")
    );
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnCompleted
    );
    turn.shutdown().await.unwrap();
}

#[tokio::test]
async fn codex_adapter_resumes_steers_and_interrupts_with_native_ids() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
expect_line '"method":"thread/resume"'
expect_line '"threadId":"thread-existing"'
expect_line '"approvalPolicy":"on-request"'
expect_line '"sandbox":"workspace-write"'
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-existing","sessionId":"session-existing"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-existing","turn":{{"id":"turn-active","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-active","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line '"method":"turn/steer"'
expect_line '"expectedTurnId":"turn-active"'
{extract_id}
printf '{{"id":%s,"result":{{"turnId":"turn-active"}}}}\n' "$request_id"
IFS= read -r line
expect_line '"method":"turn/interrupt"'
expect_line '"turnId":"turn-active"'
{extract_id}
printf '{{"id":%s,"result":{{}}}}\n' "$request_id"
printf '{{"method":"turn/completed","params":{{"threadId":"thread-existing","turn":{{"id":"turn-active","items":[],"status":"interrupted"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter
        .resume_session(
            "thread-existing",
            ResumeSession {
                context_budget:
                    prompting_time_core::context_budget::ContextBudget::provider_default(),
                conversation_id: ConversationId::new(),
                working_directory: PathBuf::from("/tmp/invented-project"),
                remote: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(session.native_group_id.as_deref(), Some("session-existing"));
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("begin"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { native_turn_id } if native_turn_id == "turn-active"
    ));

    adapter
        .steer(&session, "turn-active", "add this")
        .await
        .unwrap();
    adapter.interrupt(&session, "turn-active").await.unwrap();
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::Interrupted
    );
    turn.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelling_codex_turn_start_interrupts_the_native_turn() {
    let marker_directory = tempfile::tempdir().unwrap();
    let request_read = marker_directory.path().join("turn-start-read");
    let marker = marker_directory.path().join("interrupted");
    let request_read_text = request_read.to_string_lossy();
    let marker_text = marker.to_string_lossy();
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-7","sessionId":"session-3"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line '"method":"turn/start"'
: > '{request_read_text}'
printf '{{"method":"turn/started","params":{{"threadId":"thread-7","turn":{{"id":"turn-cancelled","items":[],"status":"inProgress"}}}}}}\n'
IFS= read -r line
expect_line '"method":"thread/start"'
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-barrier","sessionId":"session-barrier"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line '"method":"turn/interrupt"'
expect_line '"turnId":"turn-cancelled"'
{extract_id}
: > '{marker_text}'
printf '{{"id":%s,"result":{{}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let adapter_for_turn = adapter.clone();
    let mut turn = tokio::spawn(async move {
        adapter_for_turn
            .start_turn(&session, TurnRequest::new("cancel this start"))
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !request_read.exists() {
            tokio::select! {
                result = &mut turn => panic!("turn completed before cancellation: {result:?}"),
                _ = tokio::time::sleep(std::time::Duration::from_millis(10)) => {}
            }
        }
    })
    .await
    .expect("fixture never observed turn/start");
    // The barrier's answer follows turn/started on the same stream, so once it arrives the
    // adapter has read the native turn's id: the start is cancelled after the announcement.
    let _barrier_session = adapter.start_session(start_request()).await.unwrap();
    turn.abort();
    let _ = turn.await;

    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !marker.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cancelled turn start did not interrupt the native turn");
}

#[tokio::test]
async fn cancelling_turn_start_before_announcement_interrupts_when_id_arrives() {
    let marker_directory = tempfile::tempdir().unwrap();
    let request_read = marker_directory.path().join("turn-start-read");
    let release_announcement = marker_directory.path().join("release-turn-announcement");
    let marker = marker_directory
        .path()
        .join("interrupted-after-announcement");
    let request_read_text = request_read.to_string_lossy();
    let release_announcement_text = release_announcement.to_string_lossy();
    let marker_text = marker.to_string_lossy();
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-late-id","sessionId":"session-late-id"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line '"method":"turn/start"'
: > '{request_read_text}'
IFS= read -r line
expect_line '"method":"thread/start"'
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-barrier","sessionId":"session-barrier"}}}}}}\n' "$request_id"
while [ ! -e '{release_announcement_text}' ]; do sleep 0.01; done
printf '{{"method":"turn/started","params":{{"threadId":"thread-late-id","turn":{{"id":"turn-late-id","items":[],"status":"inProgress"}}}}}}\n'
IFS= read -r line
expect_line '"method":"turn/interrupt"'
expect_line '"turnId":"turn-late-id"'
{extract_id}
: > '{marker_text}'
printf '{{"id":%s,"result":{{}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let turn_adapter = adapter.clone();
    let mut start = tokio::spawn(async move {
        turn_adapter
            .start_turn(&session, TurnRequest::new("cancel before ID"))
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !request_read.exists() {
            tokio::select! {
                result = &mut start => panic!("turn completed before cancellation gate: {result:?}"),
                _ = tokio::time::sleep(std::time::Duration::from_millis(10)) => {}
            }
        }
    })
    .await
    .expect("fixture never observed turn/start");
    // Completing a later request proves the dispatcher advanced turn/start to awaiting-response.
    let _barrier_session = adapter.start_session(start_request()).await.unwrap();
    start.abort();
    let _ = start.await;
    fs::write(release_announcement, b"release").unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !marker.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cancelled provisional turn was never interrupted");
}

#[tokio::test]
async fn cancelling_turn_start_with_only_a_late_response_terminates_the_connection() {
    let marker_directory = tempfile::tempdir().unwrap();
    let request_read = marker_directory.path().join("turn-start-read");
    let release_response = marker_directory.path().join("release-turn-response");
    let request_read_text = request_read.to_string_lossy();
    let release_response_text = release_response.to_string_lossy();
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-response-only","sessionId":"session-response-only"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line '"method":"turn/start"'
{extract_id}
turn_request_id="$request_id"
: > '{request_read_text}'
IFS= read -r line
expect_line '"method":"thread/start"'
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-barrier","sessionId":"session-barrier"}}}}}}\n' "$request_id"
while [ ! -e '{release_response_text}' ]; do sleep 0.01; done
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-response-only","items":[],"status":"inProgress"}}}}}}\n' "$turn_request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let turn_adapter = adapter.clone();
    let mut start = tokio::spawn(async move {
        turn_adapter
            .start_turn(&session, TurnRequest::new("cancel before response"))
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !request_read.exists() {
            tokio::select! {
                result = &mut start => panic!("turn completed before cancellation: {result:?}"),
                _ = tokio::time::sleep(std::time::Duration::from_millis(10)) => {}
            }
        }
    })
    .await
    .expect("fixture never observed turn/start");
    // Completing a later request proves the dispatcher advanced turn/start to awaiting-response.
    let _barrier_session = adapter.start_session(start_request()).await.unwrap();
    start.abort();
    let _ = start.await;
    // The turn's id arrives only in the late response, after the start was cancelled.
    fs::write(release_response, b"release").unwrap();

    wait_for_unavailable(&adapter).await;
}

#[tokio::test]
async fn unconfirmed_cleanup_interrupt_terminates_the_connection() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-no-ack","sessionId":"session-no-ack"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-no-ack","turn":{{"id":"turn-no-ack","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-no-ack","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line '"method":"turn/interrupt"'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let turn = adapter
        .start_turn(&session, TurnRequest::new("drop without ack"))
        .await
        .unwrap();
    drop(turn);

    wait_for_unavailable(&adapter).await;
}

#[tokio::test]
async fn failed_turn_completion_closes_the_turn_without_interrupting_it() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-failed","sessionId":"session-failed"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-failed","turn":{{"id":"turn-failed","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-failed","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"method":"turn/completed","params":{{"threadId":"thread-failed","turn":{{"id":"turn-failed","items":[],"status":"failed"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("fail terminally"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert!(
        matches!(turn.recv().await.unwrap(), Err(ProviderError::Protocol { category }) if category == "turn-failed")
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(1), turn.recv())
            .await
            .expect("failed terminal retained its turn sink")
            .is_none()
    );
    turn.shutdown().await.unwrap();
}

#[tokio::test]
async fn recognized_notification_without_turn_identity_is_connection_fatal() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-bad-note","sessionId":"session-bad-note"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-bad-note","turn":{{"id":"turn-bad-note","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-bad-note","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"method":"item/agentMessage/delta","params":{{"threadId":"thread-bad-note","itemId":"message-bad-note","delta":"lost"}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("malformed notification"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        tokio::time::timeout(std::time::Duration::from_secs(1), turn.recv())
            .await
            .expect("malformed recognized notification was silently dropped")
            .unwrap(),
        Err(ProviderError::Protocol { .. })
    ));
    wait_for_unavailable(&adapter).await;
}

#[tokio::test]
async fn dropping_last_codex_adapter_reaps_its_app_server_process() {
    let process_directory = tempfile::tempdir().unwrap();
    let pid_file = process_directory.path().join("pid");
    let pid_text = pid_file.to_string_lossy();
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
printf '%s' "$$" > '{pid_text}'
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let pid = fs::read_to_string(&pid_file).unwrap();

    drop(adapter);

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let alive = std::process::Command::new("/bin/kill")
                .args(["-0", &pid])
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !alive {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("dropping the adapter left the app-server process alive");
}

#[tokio::test]
async fn dropping_codex_adapter_reaps_a_child_blocked_on_a_large_stdin_write() {
    let process_directory = tempfile::tempdir().unwrap();
    let pid_file = process_directory.path().join("pid");
    let pid_text = pid_file.to_string_lossy();
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
printf '%s' "$$" > '{pid_text}'
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-blocked","sessionId":"session-blocked"}}}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let writer_adapter = adapter.clone();
    let writer = tokio::spawn(async move {
        writer_adapter
            .steer(&session, "turn-blocked", &"x".repeat(4 * 1024 * 1024))
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    writer.abort();
    let _ = writer.await;
    drop(adapter);

    let pid = fs::read_to_string(&pid_file).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let alive = std::process::Command::new("/bin/kill")
                .args(["-0", &pid])
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !alive {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("dropping the adapter did not reap the stdin-blocked app-server");
}

async fn wait_for_unavailable(adapter: &CodexAdapter) {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            if matches!(
                adapter.health().await.unwrap(),
                ProviderHealth::Unavailable { .. }
            ) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Codex adapter remained healthy after a fatal connection error");
}

#[tokio::test]
async fn codex_buffers_turn_events_and_requests_until_turn_start_is_correlated() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-early","sessionId":"session-early"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-early","turn":{{"id":"turn-early","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"method":"item/agentMessage/delta","params":{{"threadId":"thread-early","turnId":"turn-early","itemId":"message-early","delta":"EARLY"}}}}\n'
printf '{{"id":"approval-early","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-early","turnId":"turn-early","itemId":"command-early","startedAtMs":1,"reason":"fixture"}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-early","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line '"id":"approval-early"'
expect_line '"decision":"accept"'
printf '{{"method":"turn/completed","params":{{"threadId":"thread-early","turn":{{"id":"turn-early","items":[],"status":"completed"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("begin"))
        .await
        .unwrap();

    assert!(
        matches!(turn.recv().await.unwrap().unwrap(), ProviderEvent::TurnStarted { native_turn_id } if native_turn_id == "turn-early")
    );
    assert!(
        matches!(turn.recv().await.unwrap().unwrap(), ProviderEvent::AssistantMessageDelta { native_item_id, content } if native_item_id == "message-early" && content == "EARLY")
    );
    let request_id = match turn.recv().await.unwrap().unwrap() {
        ProviderEvent::ApprovalRequested { request_id, .. } => request_id,
        other => panic!("expected buffered approval request, got {other:?}"),
    };
    adapter
        .respond(&session, &request_id, ApprovalResponse::Approved)
        .await
        .unwrap();
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnCompleted
    );
}

#[tokio::test]
async fn codex_preserves_fast_completion_before_turn_start_response() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-fast","sessionId":"session-fast"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-fast","turn":{{"id":"turn-fast","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"method":"item/agentMessage/delta","params":{{"threadId":"thread-fast","turnId":"turn-fast","itemId":"message-fast","delta":"DONE"}}}}\n'
printf '{{"method":"turn/completed","params":{{"threadId":"thread-fast","turn":{{"id":"turn-fast","items":[],"status":"completed"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-fast","items":[],"status":"completed"}}}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("finish quickly"))
        .await
        .unwrap();

    assert!(
        matches!(turn.recv().await.unwrap().unwrap(), ProviderEvent::TurnStarted { native_turn_id } if native_turn_id == "turn-fast")
    );
    assert!(
        matches!(turn.recv().await.unwrap().unwrap(), ProviderEvent::AssistantMessageDelta { content, .. } if content == "DONE")
    );
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnCompleted
    );
}

#[tokio::test]
async fn provisional_terminal_never_replays_an_already_rejected_request() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-early-terminal","sessionId":"session-early-terminal"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-early-terminal","turn":{{"id":"turn-early-terminal","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":"approval-early-terminal","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-early-terminal","turnId":"turn-early-terminal","itemId":"command-early-terminal","startedAtMs":1,"reason":"fixture"}}}}\n'
printf '{{"method":"turn/completed","params":{{"threadId":"thread-early-terminal","turn":{{"id":"turn-early-terminal","items":[],"status":"completed"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-early-terminal","items":[],"status":"completed"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line '"id":"approval-early-terminal"'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("terminal before response"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnCompleted
    );
    assert!(turn.recv().await.is_none());
}

#[tokio::test]
async fn cancelling_a_queued_request_does_not_kill_an_acceptably_delayed_connection() {
    let marker_directory = tempfile::tempdir().unwrap();
    let recovered = marker_directory.path().join("delayed-write-recovered");
    let recovered_text = recovered.to_string_lossy();
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-delay","sessionId":"session-delay"}}}}}}\n' "$request_id"
sleep 1
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{}}}}\n' "$request_id"
: > '{recovered_text}'
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-after-delay","sessionId":"session-after-delay"}}}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let writer_adapter = adapter.clone();
    let writer = tokio::spawn(async move {
        writer_adapter
            .steer(&session, "turn-delay", &"x".repeat(4 * 1024 * 1024))
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let queued_adapter = adapter.clone();
    let queued = tokio::spawn(async move { queued_adapter.start_session(start_request()).await });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    queued.abort();
    let _ = queued.await;

    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !recovered.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fixture never observed the delayed write");
    tokio::time::timeout(std::time::Duration::from_secs(2), writer)
        .await
        .expect("acceptably delayed write never recovered")
        .unwrap()
        .unwrap();
    assert!(matches!(
        adapter.health().await.unwrap(),
        ProviderHealth::Healthy { .. }
    ));
    let session = adapter.start_session(start_request()).await.unwrap();
    assert_eq!(session.native_id, "thread-after-delay");
}

#[tokio::test]
async fn abandoning_a_request_blocked_on_stdin_terminates_the_connection() {
    let marker_directory = tempfile::tempdir().unwrap();
    let marker = marker_directory.path().join("stopped-reading");
    let marker_text = marker.to_string_lossy();
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-blocked","sessionId":"session-blocked"}}}}}}\n' "$request_id"
: > '{marker_text}'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !marker.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fake Codex process did not stop reading stdin");
    let writer_adapter = adapter.clone();
    let writer = tokio::spawn(async move {
        writer_adapter
            .steer(&session, "turn-blocked", &"x".repeat(4 * 1024 * 1024))
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    writer.abort();
    let _ = writer.await;

    wait_for_unavailable(&adapter).await;
    assert!(adapter.start_session(start_request()).await.is_err());
}

#[tokio::test]
async fn failed_owner_interrupt_terminates_connection_without_claiming_completion() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-owner","sessionId":"session-owner"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-owner","turn":{{"id":"turn-owner","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-owner","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"error":{{"code":-32000,"message":"interrupt failed"}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("keep mutating"))
        .await
        .unwrap();

    assert!(turn.shutdown().await.is_err());
    wait_for_unavailable(&adapter).await;
}

#[tokio::test]
async fn malformed_or_mismatched_turn_start_response_is_connection_fatal() {
    for result in [
        r#"{"turn":{"items":[],"status":"inProgress"}}"#,
        r#"{"turn":{"id":"turn-other","items":[],"status":"inProgress"}}"#,
    ] {
        let extract_id = response_id_shell("request_id");
        let script = format!(
            r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-malformed","sessionId":"session-malformed"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-malformed","turn":{{"id":"turn-announced","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{result}}}\n' "$request_id"
sleep 30
"#
        );
        let (_directory, binary) = fake_codex(&script);
        let adapter = CodexAdapter::connect(binary).await.unwrap();
        let session = adapter.start_session(start_request()).await.unwrap();

        assert!(
            adapter
                .start_turn(&session, TurnRequest::new("malformed"))
                .await
                .is_err()
        );
        wait_for_unavailable(&adapter).await;
    }
}

#[tokio::test]
async fn failed_server_request_rejection_is_connection_fatal_before_completion() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-reject","sessionId":"session-reject"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-reject","turn":{{"id":"turn-reject","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-reject","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"id":"approval-reject","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-reject","turnId":"turn-reject","itemId":"command-reject","startedAtMs":1,"reason":"fixture"}}}}\n'
sleep 1
exec 0<&-
printf '{{"method":"turn/completed","params":{{"threadId":"thread-reject","turn":{{"id":"turn-reject","items":[],"status":"completed"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("request approval"))
        .await
        .unwrap();

    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::ApprovalRequested { .. }
    ));
    assert!(matches!(
        turn.recv().await.unwrap(),
        Err(ProviderError::Transport { .. })
    ));
    wait_for_unavailable(&adapter).await;
}

#[tokio::test]
async fn codex_adapter_errors_preserve_code_and_message_but_drop_data_payload() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"error":{{"code":-32042,"message":"invented rejection","data":{{"secret":"must-not-leak"}}}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();

    let error = adapter.start_session(start_request()).await.unwrap_err();
    let diagnostic = error.to_string();
    assert!(diagnostic.contains("-32042"));
    assert!(diagnostic.contains("invented rejection"));
    assert!(!diagnostic.contains("must-not-leak"));
}

#[tokio::test]
async fn codex_permission_responses_never_broaden_the_requested_profile() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-7","sessionId":"session-3"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-7","turn":{{"id":"turn-9","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-9","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"method":"item/permissions/requestApproval","id":"permission-6","params":{{"threadId":"thread-7","turnId":"turn-9","itemId":"permission-item-1","startedAtMs":1000,"cwd":"/invented/project","reason":"Allow one host","permissions":{{"network":{{"enabled":true}}}}}}}}\n'
IFS= read -r line
expect_line '"id":"permission-6"'
expect_line '"permissions":{{"network":{{"enabled":true}}}}'
if expect_line 'danger'; then exit 71; fi
printf '{{"method":"item/permissions/requestApproval","id":"permission-7","params":{{"threadId":"thread-7","turnId":"turn-9","itemId":"permission-item-2","startedAtMs":1001,"cwd":"/invented/project","reason":"Allow one host again","permissions":{{"network":{{"enabled":true}}}}}}}}\n'
IFS= read -r line
expect_line '"id":"permission-7"'
expect_line '"permissions":{{}}'
if expect_line 'enabled'; then exit 72; fi
printf '{{"method":"turn/completed","params":{{"threadId":"thread-7","turn":{{"id":"turn-9","items":[],"status":"completed"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("request one permission"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::ApprovalRequested { request_id, operation, details, .. }
            if request_id == "string:permission-6"
                && operation == "permission request"
                && details == Some(ApprovalRequestDetails::PermissionProfile {
                    cwd: "/invented/project".to_owned(),
                    profile: RequestedPermissionProfile {
                        file_system: None,
                        network: Some(RequestedNetworkPermissions { enabled: Some(true) }),
                    },
                })
    ));

    adapter
        .respond(&session, "string:permission-6", ApprovalResponse::Approved)
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::ApprovalRequested { request_id, operation, .. }
            if request_id == "string:permission-7" && operation == "permission request"
    ));
    adapter
        .respond(&session, "string:permission-7", ApprovalResponse::Denied)
        .await
        .unwrap();
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnCompleted
    );
}

#[tokio::test]
async fn codex_file_approval_retains_paths_but_not_patch_contents() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-file","sessionId":"session-file"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-file","turn":{{"id":"turn-file","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-file","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"method":"item/started","params":{{"threadId":"thread-file","turnId":"turn-file","startedAtMs":1000,"item":{{"type":"fileChange","id":"file-item","status":"inProgress","changes":[{{"path":"/invented/project/old.txt","kind":{{"type":"update","move_path":"/invented/project/new.txt"}},"diff":"PRIVATE PATCH BODY"}}]}}}}}}\n'
printf '{{"method":"item/fileChange/requestApproval","id":"file-approval","params":{{"threadId":"thread-file","turnId":"turn-file","itemId":"file-item","startedAtMs":1001,"grantRoot":"/invented/project","reason":"Move the invented file"}}}}\n'
IFS= read -r line
expect_line '"id":"file-approval"'
printf '{{"method":"turn/completed","params":{{"threadId":"thread-file","turn":{{"id":"turn-file","items":[],"status":"completed"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("request a file move"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::NativeItemActivity { native_item_id, .. } if native_item_id == "file-item"
    ));
    let approval = turn.recv().await.unwrap().unwrap();
    assert!(matches!(
        approval,
        ProviderEvent::ApprovalRequested { ref details, .. }
            if details == &Some(ApprovalRequestDetails::FileChange {
                changes: vec![FileChangeApprovalDetail {
                    path: "/invented/project/old.txt".to_owned(),
                    change: FileChangeKind::Update {
                        move_path: Some("/invented/project/new.txt".to_owned()),
                    },
                }],
                grant_root: Some("/invented/project".to_owned()),
                reason: Some("Move the invented file".to_owned()),
            })
    ));
    assert!(!format!("{approval:?}").contains("PRIVATE PATCH BODY"));

    adapter
        .respond(&session, "string:file-approval", ApprovalResponse::Approved)
        .await
        .unwrap();
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnCompleted
    );
}

#[tokio::test]
async fn codex_rejects_a_stale_explicit_interrupt_without_mutating_the_active_turn() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-stale-interrupt","sessionId":"session-stale-interrupt"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-stale-interrupt","turn":{{"id":"turn-current","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-current","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line '"method":"turn/interrupt"'
expect_line '"turnId":"turn-current"'
{extract_id}
printf '{{"id":%s,"result":{{}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("keep the active turn intact"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { native_turn_id } if native_turn_id == "turn-current"
    ));

    assert!(adapter.interrupt(&session, "turn-stale").await.is_err());
    adapter.interrupt(&session, "turn-current").await.unwrap();
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::Interrupted
    );
}

#[tokio::test]
async fn provisional_terminal_seals_the_turn_against_later_activity_and_requests() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-sealed","sessionId":"session-sealed"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-sealed","turn":{{"id":"turn-sealed","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"method":"turn/completed","params":{{"threadId":"thread-sealed","turn":{{"id":"turn-sealed","items":[],"status":"completed"}}}}}}\n'
printf '{{"method":"item/agentMessage/delta","params":{{"threadId":"thread-sealed","turnId":"turn-sealed","itemId":"message-too-late","delta":"MUST NOT REPLAY"}}}}\n'
printf '{{"id":"approval-too-late","method":"item/fileChange/requestApproval","params":{{"threadId":"thread-sealed","turnId":"turn-sealed","itemId":"file-too-late","startedAtMs":1000,"grantRoot":"/invented/too-late"}}}}\n'
printf '{{"method":"turn/completed","params":{{"threadId":"thread-sealed","turn":{{"id":"turn-sealed","items":[],"status":"completed"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-sealed","items":[],"status":"completed"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line '"id":"approval-too-late"'
expect_line '"error"'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("seal at first terminal"))
        .await
        .unwrap();

    let mut events = Vec::new();
    while let Some(event) = turn.recv().await {
        events.push(event.unwrap());
    }
    assert_eq!(
        events,
        vec![
            ProviderEvent::TurnStarted {
                native_turn_id: "turn-sealed".to_owned(),
            },
            ProviderEvent::TurnCompleted,
        ]
    );
}

#[tokio::test]
async fn terminal_event_uses_reserved_capacity_when_the_consumer_is_slow() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-full","sessionId":"session-full"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-full","turn":{{"id":"turn-full","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-full","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
i=0
while [ "$i" -lt 255 ]; do
  printf '{{"method":"item/agentMessage/delta","params":{{"threadId":"thread-full","turnId":"turn-full","itemId":"message-full","delta":"x"}}}}\n'
  i=$((i + 1))
done
printf '{{"method":"turn/completed","params":{{"threadId":"thread-full","turn":{{"id":"turn-full","items":[],"status":"completed"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("fill the stream before reading"))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let mut terminal_count = 0;
    while let Some(event) = turn.recv().await {
        if event.unwrap().is_terminal() {
            terminal_count += 1;
        }
    }
    assert_eq!(terminal_count, 1);
}

#[tokio::test]
async fn interrupt_rejects_existing_and_new_requests_before_completing_the_turn() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-cancel-requests","sessionId":"session-cancel-requests"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-cancel-requests","turn":{{"id":"turn-cancel-requests","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-cancel-requests","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"id":"approval-before","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-cancel-requests","turnId":"turn-cancel-requests","itemId":"command-before","startedAtMs":1000,"command":"printf before","cwd":"/invented/project"}}}}\n'
IFS= read -r line
expect_line '"method":"turn/interrupt"'
{extract_id}
printf '{{"id":"approval-after","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-cancel-requests","turnId":"turn-cancel-requests","itemId":"command-after","startedAtMs":1001,"command":"printf after","cwd":"/invented/project"}}}}\n'
IFS= read -r line
expect_line '"id":"approval-after"'
expect_line '"error"'
printf '{{"id":%s,"result":{{}}}}\n' "$request_id"
IFS= read -r line
expect_line '"id":"approval-before"'
expect_line '"error"'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("interrupt approvals"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::ApprovalRequested { request_id, .. } if request_id == "string:approval-before"
    ));

    adapter
        .interrupt(&session, "turn-cancel-requests")
        .await
        .unwrap();
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::Interrupted
    );
    assert!(turn.recv().await.is_none());
    assert!(
        adapter
            .respond(&session, "string:approval-before", ApprovalResponse::Denied,)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn concurrent_interrupt_callers_share_one_native_confirmation() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-coalesce","sessionId":"session-coalesce"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-coalesce","turn":{{"id":"turn-coalesce","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-coalesce","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line '"method":"turn/interrupt"'
{extract_id}
sleep 0.2
printf '{{"id":%s,"result":{{}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("coalesce interruption"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));

    let (first, second) = tokio::join!(
        adapter.interrupt(&session, "turn-coalesce"),
        adapter.interrupt(&session, "turn-coalesce"),
    );
    assert_eq!(first, second);
    assert!(first.is_ok());
    assert!(matches!(
        adapter.health().await.unwrap(),
        ProviderHealth::Healthy { .. }
    ));
}

#[tokio::test]
async fn turn_completion_confirms_an_interrupt_before_its_late_rpc_response() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-complete-race","sessionId":"session-complete-race"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-complete-race","turn":{{"id":"turn-complete-race","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-complete-race","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line '"method":"turn/interrupt"'
{extract_id}
printf '{{"method":"turn/completed","params":{{"threadId":"thread-complete-race","turn":{{"id":"turn-complete-race","items":[],"status":"completed"}}}}}}\n'
sleep 0.05
printf '{{"id":%s,"result":{{}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("completion interrupt race"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));

    adapter
        .interrupt(&session, "turn-complete-race")
        .await
        .unwrap();
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnCompleted
    );
    tokio::time::sleep(std::time::Duration::from_millis(75)).await;
    assert!(matches!(
        adapter.health().await.unwrap(),
        ProviderHealth::Healthy { .. }
    ));
}

#[tokio::test]
async fn dropping_a_direct_interrupt_after_write_still_confirms_the_turn() {
    let marker_directory = tempfile::tempdir().unwrap();
    let admitted = marker_directory.path().join("interrupt-admitted");
    let release = marker_directory.path().join("release-interrupt");
    let admitted_text = admitted.to_string_lossy();
    let release_text = release.to_string_lossy();
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-drop-interrupt","sessionId":"session-drop-interrupt"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-drop-interrupt","turn":{{"id":"turn-drop-interrupt","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-drop-interrupt","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
IFS= read -r line
expect_line '"method":"turn/interrupt"'
{extract_id}
: > '{admitted_text}'
while [ ! -e '{release_text}' ]; do sleep 0.01; done
printf '{{"id":%s,"result":{{}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("drop written interrupt"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));

    let interrupt_adapter = adapter.clone();
    let interrupt_session = session.clone();
    let interrupt = tokio::spawn(async move {
        interrupt_adapter
            .interrupt(&interrupt_session, "turn-drop-interrupt")
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !admitted.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    interrupt.abort();
    fs::write(release, b"release").unwrap();

    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::Interrupted
    );
    assert!(matches!(
        adapter.health().await.unwrap(),
        ProviderHealth::Healthy { .. }
    ));
}

#[tokio::test]
async fn a_direct_interrupt_retries_after_pending_capacity_is_released() {
    let marker_directory = tempfile::tempdir().unwrap();
    let full = marker_directory.path().join("pending-full");
    let full_text = full.to_string_lossy();
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-capacity-interrupt","sessionId":"session-capacity-interrupt"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-capacity-interrupt","turn":{{"id":"turn-capacity-interrupt","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-capacity-interrupt","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
i=0
while [ "$i" -lt 128 ]; do
  IFS= read -r line
  # A case, not grep: 128 grep processes took most of the test's 3-second wait on a loaded Mac.
  case "$line" in *'"method":"thread/start"'*) ;; *) exit 1 ;; esac
  i=$((i + 1))
done
: > '{full_text}'
IFS= read -r line
expect_line '"method":"turn/interrupt"'
{extract_id}
printf '{{"id":%s,"result":{{}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("capacity then interrupt"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));

    let mut pending = Vec::new();
    for _ in 0..128 {
        let pending_adapter = adapter.clone();
        pending.push(tokio::spawn(async move {
            pending_adapter.start_session(start_request()).await
        }));
    }
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !full.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    assert!(matches!(
        adapter.interrupt(&session, "turn-capacity-interrupt").await,
        Err(ProviderError::NotDispatched { .. })
    ));
    pending.pop().unwrap().abort();
    let retry = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            match adapter.interrupt(&session, "turn-capacity-interrupt").await {
                Ok(()) => break,
                Err(ProviderError::NotDispatched { .. }) => tokio::task::yield_now().await,
                Err(error) => panic!("unexpected retry error: {error:?}"),
            }
        }
    })
    .await;
    assert!(retry.is_ok(), "interrupt did not become retryable");
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::Interrupted
    );
    for task in pending {
        task.abort();
    }
}

#[tokio::test]
async fn dropping_a_response_ready_turn_start_interrupts_its_exact_generation() {
    let marker_directory = tempfile::tempdir().unwrap();
    let request_read = marker_directory.path().join("turn-request-read");
    let release = marker_directory.path().join("release-turn-response");
    let response_sent = marker_directory.path().join("turn-response-sent");
    let interrupted = marker_directory.path().join("turn-interrupted");
    let request_read_text = request_read.to_string_lossy();
    let release_text = release.to_string_lossy();
    let response_sent_text = response_sent.to_string_lossy();
    let interrupted_text = interrupted.to_string_lossy();
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-ready-drop","sessionId":"session-ready-drop"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
turn_request_id="$request_id"
: > '{request_read_text}'
while [ ! -e '{release_text}' ]; do sleep 0.01; done
printf '{{"method":"turn/started","params":{{"threadId":"thread-ready-drop","turn":{{"id":"turn-ready-drop","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-ready-drop","items":[],"status":"inProgress"}}}}}}\n' "$turn_request_id"
: > '{response_sent_text}'
IFS= read -r line
expect_line '"method":"turn/interrupt"'
{extract_id}
printf '{{"id":%s,"result":{{}}}}\n' "$request_id"
: > '{interrupted_text}'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut pending_turn =
        Box::pin(adapter.start_turn(&session, TurnRequest::new("drop response-ready turn start")));
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !request_read.exists() {
            tokio::select! {
                result = &mut pending_turn => panic!("turn completed before gate: {result:?}"),
                _ = tokio::time::sleep(std::time::Duration::from_millis(10)) => {}
            }
        }
    })
    .await
    .unwrap();
    fs::write(release, b"release").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !response_sent.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    drop(pending_turn);
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !interrupted.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        adapter.health().await.unwrap(),
        ProviderHealth::Healthy { .. }
    ));
}

#[tokio::test]
async fn malformed_recognized_approval_is_rejected_before_connection_teardown() {
    let marker_directory = tempfile::tempdir().unwrap();
    let marker = marker_directory.path().join("malformed-rejected");
    let marker_text = marker.to_string_lossy();
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-malformed","sessionId":"session-malformed"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-malformed","turn":{{"id":"turn-malformed","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-malformed","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"id":"approval-malformed","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-malformed","turnId":"turn-malformed","itemId":"command-malformed","startedAtMs":1000,"command":42,"cwd":"/invented/project"}}}}\n'
IFS= read -r line
expect_line '"id":"approval-malformed"'
expect_line '"code":-32602'
: > '{marker_text}'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("reject malformed approval"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert!(turn.recv().await.unwrap().is_err());
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !marker.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("malformed approval was not explicitly rejected");
}

#[tokio::test]
async fn unseen_file_change_item_cannot_produce_an_empty_approval() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-unseen-file","sessionId":"session-unseen-file"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-unseen-file","turn":{{"id":"turn-unseen-file","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-unseen-file","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"id":"file-unseen","method":"item/fileChange/requestApproval","params":{{"threadId":"thread-unseen-file","turnId":"turn-unseen-file","itemId":"never-seen","startedAtMs":1000,"grantRoot":"/invented/project"}}}}\n'
IFS= read -r line
expect_line '"id":"file-unseen"'
expect_line '"code":-32602'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("reject unseen file item"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert!(turn.recv().await.unwrap().is_err());
}

#[tokio::test]
async fn known_server_requests_with_invalid_ids_receive_one_null_id_error_each() {
    let extract_id = response_id_shell("request_id");
    let mut script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-invalid-ids","sessionId":"session-invalid-ids"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-invalid-ids","turn":{{"id":"turn-invalid-ids","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-invalid-ids","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
"#
    );
    for id_fragment in [
        "",
        ",\"id\":null",
        ",\"id\":{}",
        ",\"id\":1.5",
        ",\"id\":true",
        ",\"id\":[]",
        ",\"id\":9223372036854775808",
    ] {
        script.push_str(&format!(
            "printf '%s\\n' '{{\"method\":\"item/commandExecution/requestApproval\"{id_fragment},\"params\":{{\"threadId\":\"thread-invalid-ids\",\"turnId\":\"turn-invalid-ids\",\"itemId\":\"command-invalid\",\"startedAtMs\":1}}}}'\n"
        ));
        script.push_str("IFS= read -r line\n");
        script.push_str("expect_line '\"id\":null'\n");
        script.push_str("expect_line '\"code\":-32600'\n");
    }
    script.push_str("printf '%s\\n' '{\"method\":\"turn/completed\",\"params\":{\"threadId\":\"thread-invalid-ids\",\"turn\":{\"id\":\"turn-invalid-ids\",\"items\":[],\"status\":\"completed\"}}}'\n");
    script.push_str("sleep 30\n");

    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("reject invalid ids"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(2), turn.recv())
            .await
            .expect("invalid server request did not receive a response")
            .unwrap()
            .unwrap(),
        ProviderEvent::TurnCompleted
    );
}

#[tokio::test]
async fn permission_approval_rejects_unknown_nested_fields() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-hidden-permission","sessionId":"session-hidden-permission"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-hidden-permission","turn":{{"id":"turn-hidden-permission","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-hidden-permission","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"id":"permission-hidden","method":"item/permissions/requestApproval","params":{{"threadId":"thread-hidden-permission","turnId":"turn-hidden-permission","itemId":"permission-hidden","startedAtMs":1,"cwd":"/invented/project","permissions":{{"network":{{"enabled":true,"hidden":true}}}}}}}}\n'
IFS= read -r line
expect_line '"id":"permission-hidden"'
expect_line '"code":-32602'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("reject hidden permission"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert!(turn.recv().await.unwrap().is_err());
}

#[tokio::test]
async fn approval_requests_missing_schema_required_fields_are_rejected_before_ui_admission() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-required-fields","sessionId":"session-required-fields"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-required-fields","turn":{{"id":"turn-required-fields","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-required-fields","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"method":"item/started","params":{{"threadId":"thread-required-fields","turnId":"turn-required-fields","startedAtMs":1,"item":{{"type":"fileChange","id":"file-required","status":"inProgress","changes":[{{"path":"/invented/project/file.txt","kind":{{"type":"add"}},"diff":""}}]}}}}}}\n'
check_rejection() {{
  IFS= read -r line
  expect_line "\"id\":\"$1\""
  expect_line '"code":-32602'
}}
printf '{{"id":"missing-item","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-required-fields","turnId":"turn-required-fields","startedAtMs":1}}}}\n'
check_rejection missing-item
printf '{{"id":"missing-started","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-required-fields","turnId":"turn-required-fields","itemId":"command-required"}}}}\n'
check_rejection missing-started
printf '{{"id":"float-started","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-required-fields","turnId":"turn-required-fields","itemId":"command-required","startedAtMs":1.5}}}}\n'
check_rejection float-started
printf '{{"id":"range-started","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-required-fields","turnId":"turn-required-fields","itemId":"command-required","startedAtMs":9223372036854775808}}}}\n'
check_rejection range-started
printf '{{"id":"file-missing-started","method":"item/fileChange/requestApproval","params":{{"threadId":"thread-required-fields","turnId":"turn-required-fields","itemId":"file-required"}}}}\n'
check_rejection file-missing-started
printf '{{"id":"input-missing-item","method":"item/tool/requestUserInput","params":{{"threadId":"thread-required-fields","turnId":"turn-required-fields","questions":[{{"id":"question","header":"Choice","question":"Choose?"}}]}}}}\n'
check_rejection input-missing-item
printf '{{"id":"permission-missing-item","method":"item/permissions/requestApproval","params":{{"threadId":"thread-required-fields","turnId":"turn-required-fields","startedAtMs":1,"cwd":"/invented/project","permissions":{{}}}}}}\n'
check_rejection permission-missing-item
printf '{{"id":"permission-missing-started","method":"item/permissions/requestApproval","params":{{"threadId":"thread-required-fields","turnId":"turn-required-fields","itemId":"permission-required","cwd":"/invented/project","permissions":{{}}}}}}\n'
check_rejection permission-missing-started
printf '{{"id":"permission-zero-depth","method":"item/permissions/requestApproval","params":{{"threadId":"thread-required-fields","turnId":"turn-required-fields","itemId":"permission-required","startedAtMs":1,"cwd":"/invented/project","permissions":{{"fileSystem":{{"globScanMaxDepth":0}}}}}}}}\n'
check_rejection permission-zero-depth
printf '{{"method":"turn/completed","params":{{"threadId":"thread-required-fields","turn":{{"id":"turn-required-fields","items":[],"status":"completed"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(
            &session,
            TurnRequest::new("validate required approval fields"),
        )
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::NativeItemActivity { .. }
    ));
    for _ in 0..9 {
        let event = turn.recv().await.unwrap();
        assert!(event.is_err(), "invalid request reached the UI: {event:?}");
    }
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnCompleted
    );
}

#[tokio::test]
async fn collab_activity_rejects_mismatched_parent_and_unlisted_agent_state() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-collab-owner","sessionId":"session-collab-owner"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-collab-owner","turn":{{"id":"turn-collab-owner","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-collab-owner","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"method":"item/started","params":{{"threadId":"thread-collab-owner","turnId":"turn-collab-owner","startedAtMs":1,"item":{{"type":"collabAgentToolCall","id":"collab-owner","tool":"spawnAgent","status":"inProgress","senderThreadId":"other-thread","receiverThreadIds":["child-listed"],"agentsStates":{{"child-unlisted":{{"status":"running"}}}}}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("validate collab owner"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert!(turn.recv().await.unwrap().is_err());
}

#[tokio::test]
async fn discovery_request_id_collisions_close_the_shared_connection() {
    for case in ["root", "candidate", "completed"] {
        let extract_id = response_id_shell("request_id");
        let root_request = if case != "candidate" {
            r#"printf '%s\n' '{"id":"collision","method":"item/commandExecution/requestApproval","params":{"threadId":"root","turnId":"root-turn","itemId":"control","startedAtMs":1}}'"#
        } else {
            ""
        };
        let await_response = if case == "completed" {
            "IFS= read -r line"
        } else {
            ""
        };
        let candidate_request = r#"printf '%s\n' '{"id":"collision","method":"item/commandExecution/requestApproval","params":{"threadId":"candidate","turnId":"candidate-turn","itemId":"control","startedAtMs":1}}'"#;
        let first_candidate = if case == "candidate" {
            candidate_request
        } else {
            ""
        };
        let script = format!(
            r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"root","sessionId":"session"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '%s\n' '{{"method":"turn/started","params":{{"threadId":"root","turn":{{"id":"root-turn","items":[],"status":"inProgress"}}}}}}'
printf '{{"id":%s,"result":{{"turn":{{"id":"root-turn","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
{root_request}
{await_response}
printf '%s\n' '{{"method":"turn/started","params":{{"threadId":"candidate","turn":{{"id":"candidate-turn"}}}}}}'
IFS= read -r line
{first_candidate}
{candidate_request}
sleep 30
"#
        );
        let (_directory, binary) = fake_codex(&script);
        let adapter = CodexAdapter::connect(binary).await.unwrap();
        let session = adapter.start_session(start_request()).await.unwrap();
        let mut turn = adapter
            .start_turn(&session, TurnRequest::new("discovery collision"))
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                match turn.recv().await.expect("fatal error must reach the root") {
                    Err(_) => break,
                    Ok(ProviderEvent::ApprovalRequested { request_id, .. })
                        if case == "completed" =>
                    {
                        adapter
                            .respond(&session, &request_id, ApprovalResponse::Denied)
                            .await
                            .unwrap();
                    }
                    Ok(_) => {}
                }
            }
        })
        .await
        .expect("discovery collision did not fail the root");
        wait_for_unavailable(&adapter).await;
        assert!(
            adapter
                .respond(&session, "string:collision", ApprovalResponse::Denied)
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn duplicate_pending_server_request_id_is_answered_once_and_is_connection_fatal() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-duplicate-pending","sessionId":"session-duplicate-pending"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-duplicate-pending","turn":{{"id":"turn-duplicate-pending","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-duplicate-pending","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"id":"duplicate-pending","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-duplicate-pending","turnId":"turn-duplicate-pending","itemId":"command-1","startedAtMs":1}}}}\n'
printf '{{"id":"duplicate-pending","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-duplicate-pending","turnId":"turn-duplicate-pending","itemId":"command-2","startedAtMs":2}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("duplicate pending"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::ApprovalRequested { .. }
    ));
    assert!(turn.recv().await.unwrap().is_err());
    wait_for_unavailable(&adapter).await;
    assert!(
        adapter
            .respond(
                &session,
                "string:duplicate-pending",
                ApprovalResponse::Denied,
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn duplicate_server_request_after_success_closes_without_a_second_response() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-duplicate-done","sessionId":"session-duplicate-done"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-duplicate-done","turn":{{"id":"turn-duplicate-done","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-duplicate-done","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"id":"duplicate-done","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-duplicate-done","turnId":"turn-duplicate-done","itemId":"command-1","startedAtMs":1}}}}\n'
IFS= read -r line
expect_line '"id":"duplicate-done"'
expect_line '"result"'
printf '{{"id":"duplicate-done","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-duplicate-done","turnId":"turn-duplicate-done","itemId":"command-2","startedAtMs":2}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("duplicate completed"))
        .await
        .unwrap();
    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    let request_id = match turn.recv().await.unwrap().unwrap() {
        ProviderEvent::ApprovalRequested { request_id, .. } => request_id,
        event => panic!("expected approval, got {event:?}"),
    };
    adapter
        .respond(&session, &request_id, ApprovalResponse::Approved)
        .await
        .unwrap();
    assert!(turn.recv().await.unwrap().is_err());
    wait_for_unavailable(&adapter).await;
}

#[tokio::test]
async fn full_provisional_buffer_rejects_a_request_without_retaining_it() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-provisional-full","sessionId":"session-provisional-full"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
turn_request_id="$request_id"
printf '{{"method":"turn/started","params":{{"threadId":"thread-provisional-full","turn":{{"id":"turn-provisional-full","items":[],"status":"inProgress"}}}}}}\n'
i=0
while [ "$i" -lt 128 ]; do
  printf '{{"method":"item/agentMessage/delta","params":{{"threadId":"thread-provisional-full","turnId":"turn-provisional-full","itemId":"message-full","delta":"x"}}}}\n'
  i=$((i + 1))
done
printf '{{"id":"approval-full","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread-provisional-full","turnId":"turn-provisional-full","itemId":"command-full","startedAtMs":1}}}}\n'
IFS= read -r line
expect_line '"id":"approval-full"'
expect_line '"code":-32001'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-provisional-full","items":[],"status":"inProgress"}}}}}}\n' "$turn_request_id"
printf '{{"method":"turn/completed","params":{{"threadId":"thread-provisional-full","turn":{{"id":"turn-provisional-full","items":[],"status":"completed"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("fill provisional buffer"))
        .await
        .unwrap();
    let mut deltas = 0;
    while let Some(event) = turn.recv().await {
        match event.unwrap() {
            ProviderEvent::AssistantMessageDelta { .. } => deltas += 1,
            ProviderEvent::ApprovalRequested { .. } => panic!("overflow request was retained"),
            ProviderEvent::TurnCompleted => break,
            _ => {}
        }
    }
    assert_eq!(deltas, 128);
    assert!(
        adapter
            .respond(&session, "string:approval-full", ApprovalResponse::Denied)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn duplicate_codex_response_id_does_not_poison_the_active_turn() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-7","sessionId":"session-3"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-7","turn":{{"id":"turn-9","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-9","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-9","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"method":"item/agentMessage/delta","params":{{"threadId":"thread-7","turnId":"turn-9","itemId":"message-9","delta":"READY"}}}}\n'
printf '{{"method":"turn/completed","params":{{"threadId":"thread-7","turn":{{"id":"turn-9","items":[],"status":"completed"}}}}}}\n'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("duplicate response"))
        .await
        .unwrap();

    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::AssistantMessageDelta {
            native_item_id: "message-9".to_owned(),
            content: "READY".to_owned(),
        }
    );
    assert_eq!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnCompleted
    );
    turn.shutdown().await.unwrap();
}

#[tokio::test]
async fn unsupported_codex_server_requests_fail_explicitly() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-7","sessionId":"session-3"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-7","turn":{{"id":"turn-9","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-9","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
printf '{{"method":"future/requestApproval","id":"unknown-request-1","params":{{"threadId":"thread-7","turnId":"turn-9"}}}}\n'
IFS= read -r line
expect_line '"id":"unknown-request-1"'
expect_line '"code":-32601'
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("send an unsupported request"))
        .await
        .unwrap();

    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        turn.recv().await.unwrap(),
        Err(ProviderError::Protocol { category }) if category == "unsupported-server-request"
    ));
}

#[tokio::test]
async fn codex_server_requests_without_an_active_owner_are_rejected_explicitly() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"method":"item/commandExecution/requestApproval","id":"missing-owner","params":{{"itemId":"command-missing"}}}}\n'
IFS= read -r line
expect_line '"id":"missing-owner"'
expect_line '"code":-32602'
printf '{{"method":"item/fileChange/requestApproval","id":"inactive-owner","params":{{"threadId":"thread-inactive","turnId":"turn-inactive","itemId":"file-inactive"}}}}\n'
IFS= read -r line
expect_line '"id":"inactive-owner"'
expect_line '"code":-32003'
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-after-rejection","sessionId":"session-after-rejection"}}}}}}\n' "$request_id"
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    assert_eq!(session.native_id, "thread-after-rejection");
}

#[tokio::test]
async fn codex_process_closure_ends_each_active_turn_with_a_typed_error() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-7","sessionId":"session-3"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-7","turn":{{"id":"turn-9","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-9","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
exit 0
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let session = adapter.start_session(start_request()).await.unwrap();
    let mut turn = adapter
        .start_turn(&session, TurnRequest::new("observe process closure"))
        .await
        .unwrap();

    assert!(matches!(
        turn.recv().await.unwrap().unwrap(),
        ProviderEvent::TurnStarted { .. }
    ));
    assert_eq!(turn.recv().await.unwrap(), Err(ProviderError::StreamClosed));
    assert!(turn.recv().await.is_none());
}

#[tokio::test]
async fn an_unread_turn_does_not_block_other_codex_sessions() {
    let extract_id = response_id_shell("request_id");
    let script = format!(
        r#"
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"userAgent":"codex-cli 0.test","platformFamily":"unix","platformOs":"macos","codexHome":"/invented/codex-home"}}}}\n' "$request_id"
IFS= read -r line
IFS= read -r line
{extract_id}
printf '{{"id":%s,"result":{{"thread":{{"id":"thread-busy","sessionId":"session-busy"}}}}}}\n' "$request_id"
IFS= read -r line
{extract_id}
printf '{{"method":"turn/started","params":{{"threadId":"thread-busy","turn":{{"id":"turn-busy","items":[],"status":"inProgress"}}}}}}\n'
printf '{{"id":%s,"result":{{"turn":{{"id":"turn-busy","items":[],"status":"inProgress"}}}}}}\n' "$request_id"
i=0
while [ "$i" -lt 300 ]; do
  printf '{{"method":"item/agentMessage/delta","params":{{"threadId":"thread-busy","turnId":"turn-busy","itemId":"message-busy","delta":"x"}}}}\n'
  i=$((i + 1))
done
while IFS= read -r line; do
  if expect_line '"method":"thread/start"'; then
    {extract_id}
    printf '{{"id":%s,"result":{{"thread":{{"id":"thread-responsive","sessionId":"session-responsive"}}}}}}\n' "$request_id"
    break
  fi
done
sleep 30
"#
    );
    let (_directory, binary) = fake_codex(&script);
    let adapter = CodexAdapter::connect(binary).await.unwrap();
    let first_session = adapter.start_session(start_request()).await.unwrap();
    let _unread_turn = adapter
        .start_turn(&first_session, TurnRequest::new("fill the bounded stream"))
        .await
        .unwrap();

    let second_session = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        adapter.start_session(start_request()),
    )
    .await
    .expect("one unread turn blocked the shared Codex dispatcher")
    .unwrap();

    assert_eq!(second_session.native_id, "thread-responsive");
}

#[test]
fn unknown_notification_fixture_is_explicitly_separate_from_the_typed_recording() {
    let envelope: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/codex/unknown_notification.jsonl")).unwrap();
    assert_eq!(envelope["message"]["method"], "future/inventedNotification");
    assert!(!include_str!("fixtures/codex/session.jsonl").contains("future/inventedNotification"));
}

#[test]
#[ignore = "generates schemas from the installed Codex CLI 0.144.1"]
fn codex_fixture_matches_the_generated_0_144_1_protocol_schema() {
    if std::env::var("PROMPTING_TIME_CODEX_SCHEMA").as_deref() != Ok("1") {
        return;
    }
    let version = std::process::Command::new("codex")
        .arg("--version")
        .output()
        .expect("installed Codex CLI must be executable");
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8(version.stdout).unwrap().trim(),
        "codex-cli 0.144.1"
    );

    let schemas = tempfile::tempdir().unwrap();
    let generated = std::process::Command::new("codex")
        .args(["app-server", "generate-json-schema", "--out"])
        .arg(schemas.path())
        .output()
        .expect("Codex schema generation must run");
    assert!(
        generated.status.success(),
        "schema generation failed: {}",
        String::from_utf8_lossy(&generated.stderr)
    );

    fn validator(schema_root: &std::path::Path, relative: &str) -> jsonschema::Validator {
        let schema: serde_json::Value =
            serde_json::from_slice(&fs::read(schema_root.join(relative)).unwrap()).unwrap();
        jsonschema::draft7::new(&schema)
            .unwrap_or_else(|error| panic!("failed to compile {relative}: {error}"))
    }

    fn assert_valid(
        schema_root: &std::path::Path,
        relative: &str,
        value: &serde_json::Value,
        line: usize,
    ) {
        if let Err(error) = validator(schema_root, relative).validate(value) {
            panic!("fixture line {line} failed {relative}: {error}");
        }
    }

    let mut requests = BTreeMap::<String, String>::new();
    for (index, line) in include_str!("fixtures/codex/session.jsonl")
        .lines()
        .enumerate()
    {
        let line_number = index + 1;
        let envelope: serde_json::Value = serde_json::from_str(line).unwrap();
        let direction = envelope["direction"].as_str().unwrap();
        let message = &envelope["message"];
        assert_valid(schemas.path(), "JSONRPCMessage.json", message, line_number);
        match (message.get("method"), message.get("id")) {
            (Some(method), Some(id)) => {
                let typed = if direction == "client" {
                    "ClientRequest.json"
                } else {
                    "ServerRequest.json"
                };
                assert_valid(schemas.path(), typed, message, line_number);
                requests.insert(id.to_string(), method.as_str().unwrap().to_owned());
            }
            (Some(_), None) => {
                let typed = if direction == "client" {
                    "ClientNotification.json"
                } else {
                    "ServerNotification.json"
                };
                assert_valid(schemas.path(), typed, message, line_number);
            }
            (None, Some(id)) => {
                assert_valid(schemas.path(), "JSONRPCResponse.json", message, line_number);
                let method = requests
                    .remove(&id.to_string())
                    .unwrap_or_else(|| panic!("fixture line {line_number} has no request"));
                let response_schema = match method.as_str() {
                    "initialize" => "v1/InitializeResponse.json",
                    "thread/start" => "v2/ThreadStartResponse.json",
                    "turn/start" => "v2/TurnStartResponse.json",
                    "item/commandExecution/requestApproval" => {
                        "CommandExecutionRequestApprovalResponse.json"
                    }
                    "item/fileChange/requestApproval" => "FileChangeRequestApprovalResponse.json",
                    "item/permissions/requestApproval" => "PermissionsRequestApprovalResponse.json",
                    "item/tool/requestUserInput" => "ToolRequestUserInputResponse.json",
                    other => panic!("fixture response has unmapped method {other}"),
                };
                assert_valid(
                    schemas.path(),
                    response_schema,
                    &message["result"],
                    line_number,
                );
            }
            (None, None) => panic!("fixture line {line_number} is not JSON-RPC"),
        }
    }
    assert!(
        requests.is_empty(),
        "fixture has requests without responses"
    );

    let unknown: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/codex/unknown_notification.jsonl")).unwrap();
    assert_valid(
        schemas.path(),
        "JSONRPCMessage.json",
        &unknown["message"],
        1,
    );
    assert!(
        validator(schemas.path(), "ServerNotification.json")
            .validate(&unknown["message"])
            .is_err()
    );
}

#[tokio::test]
#[ignore = "uses the installed Codex CLI and authenticated account"]
async fn live_codex_smoke_uses_an_empty_temporary_git_repository() {
    if std::env::var("PROMPTING_TIME_LIVE_CODEX").as_deref() != Ok("1") {
        return;
    }
    let repository = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(repository.path())
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(fs::read_dir(repository.path()).unwrap().count(), 1);

    let adapter = CodexAdapter::connect(PathBuf::from("codex")).await.unwrap();
    let session = adapter
        .start_session(StartSession {
            context_budget: prompting_time_core::context_budget::ContextBudget::provider_default(),
            conversation_id: ConversationId::new(),
            working_directory: repository.path().to_owned(),
            remote: None,
        })
        .await
        .unwrap();
    let mut turn = adapter
        .start_turn(
            &session,
            TurnRequest::new("Reply READY without using tools."),
        )
        .await
        .unwrap();
    let mut assistant = String::new();
    let mut completed = false;
    tokio::time::timeout(std::time::Duration::from_secs(120), async {
        while let Some(event) = turn.recv().await {
            match event.unwrap() {
                ProviderEvent::AssistantMessage { content }
                | ProviderEvent::AssistantMessageDelta { content, .. } => {
                    assistant.push_str(&content);
                }
                ProviderEvent::TurnCompleted => {
                    completed = true;
                    break;
                }
                ProviderEvent::ApprovalRequested { request_id, .. } => {
                    adapter
                        .respond(&session, &request_id, ApprovalResponse::Denied)
                        .await
                        .unwrap();
                }
                _ => {}
            }
        }
    })
    .await
    .expect("live Codex turn timed out");
    turn.shutdown().await.unwrap();
    adapter.archive_session(&session).await.unwrap();

    assert!(assistant.contains("READY"));
    assert!(completed);
}

// Claude's contracts, on both engines: Prompting Time's own adapter and eevee's Session
// (`engine.claude` in config.json). A difference between them is a bug in the bridge, or one the
// chats-on-eevee design writes down; each such assertion names it.
mod claude_engines {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use prompting_time_core::app::{ConversationRequest, PromptingTime, SubmitRequest};
    use prompting_time_core::context_budget::ContextBudget;
    use prompting_time_core::context_compaction::CompactionPhase;
    use prompting_time_core::domain::{ConversationId, MutationState, RunStatus};
    use prompting_time_core::providers::claude::ClaudeAdapter;
    use prompting_time_core::providers::eevee::EeveeAdapter;
    use prompting_time_core::providers::{
        ApprovalRequestDetails, ApprovalResponse, DispatchCertainty, NativeAgentStatus,
        ProviderAdapter, ProviderError, ProviderErrorCategory, ProviderEvent, ProviderHealth,
        ProviderId, ProviderSession, ProviderTurn, ResumeSession, StartSession, TurnRequest,
    };
    use prompting_time_core::router::Router;
    use prompting_time_core::runtime::MAX_CONCURRENT_ROOT_RUNS;
    use prompting_time_core::store::Store;
    use prompting_time_core::thinking::{ThinkingDecision, ThinkingPreference};
    use prompting_time_core::workspace::WorkspaceManager;
    use serde_json::{Value, json};
    use tempfile::TempDir;
    use tokio::time::timeout;

    use super::executable;

    const STAND_IN: &str = include_str!("fixtures/claude_stand_in.py");

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Engine {
        Native,
        Eevee,
    }

    const ENGINES: [Engine; 2] = [Engine::Native, Engine::Eevee];

    /// A stand-in `claude` in a folder of its own, with the workspace beside it.
    struct Claude {
        directory: TempDir,
        adapter: Arc<dyn ProviderAdapter>,
        conversation: ConversationId,
    }

    impl Claude {
        fn new(engine: Engine, body: &str) -> Self {
            let directory = tempfile::tempdir().unwrap();
            fs::create_dir(directory.path().join("work")).unwrap();
            let binary = directory.path().join("claude");
            executable(&binary, &format!("{STAND_IN}\n{body}\n"));
            let adapter = adapter(engine, directory.path());
            Self {
                directory,
                adapter,
                conversation: ConversationId::new(),
            }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.directory.path().join(name)
        }

        fn write(&self, name: &str, value: impl AsRef<[u8]>) {
            fs::write(self.path(name), value).unwrap();
        }

        fn read(&self, name: &str) -> Value {
            serde_json::from_slice(&fs::read(self.path(name)).unwrap()).unwrap()
        }

        /// Each line the stand-in appended to `name`.
        fn lines(&self, name: &str) -> Vec<Value> {
            fs::read_to_string(self.path(name))
                .unwrap_or_default()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }

        async fn session(&self) -> ProviderSession {
            self.adapter
                .start_session(StartSession {
                    context_budget: ContextBudget::provider_default(),
                    conversation_id: self.conversation,
                    working_directory: self.path("work"),
                    remote: None,
                })
                .await
                .unwrap()
        }

        async fn resume_on(
            &self,
            adapter: &dyn ProviderAdapter,
            native_id: &str,
        ) -> Result<ProviderSession, ProviderError> {
            adapter
                .resume_session(
                    native_id,
                    ResumeSession {
                        context_budget: ContextBudget::provider_default(),
                        conversation_id: self.conversation,
                        working_directory: self.path("work"),
                        remote: None,
                    },
                )
                .await
        }

        async fn turn(&self, session: &ProviderSession, request: TurnRequest) -> ProviderTurn {
            self.adapter.start_turn(session, request).await.unwrap()
        }
    }

    fn adapter(engine: Engine, folder: &Path) -> Arc<dyn ProviderAdapter> {
        let binary = folder.join("claude");
        match engine {
            Engine::Native => Arc::new(ClaudeAdapter::new(binary)),
            Engine::Eevee => Arc::new(EeveeAdapter::claude(
                binary,
                None,
                folder.join("transcripts"),
            )),
        }
    }

    async fn next(turn: &mut ProviderTurn) -> Result<ProviderEvent, ProviderError> {
        timeout(Duration::from_secs(10), turn.recv())
            .await
            .expect("bounded event wait")
            .expect("event")
    }

    /// The turn's events through its end, then its owner shut down.
    async fn collect(turn: &mut ProviderTurn) -> Vec<Result<ProviderEvent, ProviderError>> {
        let mut events = Vec::new();
        while let Some(value) = timeout(Duration::from_secs(10), turn.recv()).await.unwrap() {
            events.push(value);
        }
        turn.shutdown().await.unwrap();
        events
    }

    fn ok(events: &[Result<ProviderEvent, ProviderError>]) -> Vec<ProviderEvent> {
        events
            .iter()
            .filter_map(|event| event.clone().ok())
            .collect()
    }

    fn text(events: &[ProviderEvent]) -> String {
        events
            .iter()
            .filter_map(|event| match event {
                ProviderEvent::AssistantMessageDelta { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect()
    }

    fn thinking(preference: ThinkingPreference) -> TurnRequest {
        TurnRequest::new("Review this code")
            .with_thinking(ThinkingDecision::resolve(preference, "Review this code").unwrap())
    }

    fn manual(level: &str) -> ThinkingPreference {
        ThinkingPreference::Manual {
            level: level.into(),
        }
    }

    #[tokio::test]
    async fn claude_turn_streams_text_ends_once_and_reports_applied_thinking() {
        for engine in ENGINES {
            let claude = Claude::new(
                engine,
                "assistant([{'type':'text','text':'INVENTED-ANSWER'}])\nresult()",
            );
            let session = claude.session().await;
            let mut turn = claude.turn(&session, TurnRequest::new("Hello?")).await;
            let configuration = turn.thinking().cloned().unwrap();
            assert_eq!(configuration.model, "invented-model", "{engine:?}");
            assert_eq!(configuration.configured_effort.as_deref(), Some("high"));
            assert_eq!(
                configuration.supported_efforts,
                ["low", "medium", "high", "xhigh", "max"]
            );
            let events = collect(&mut turn).await;
            assert!(events.iter().all(Result::is_ok), "{engine:?}: {events:?}");
            let events = ok(&events);
            assert!(
                matches!(events.first(), Some(ProviderEvent::TurnStarted { .. })),
                "{engine:?}: {events:?}"
            );
            assert_eq!(events.last(), Some(&ProviderEvent::TurnCompleted));
            assert_eq!(events.iter().filter(|event| event.is_terminal()).count(), 1);
            assert_eq!(text(&events), "INVENTED-ANSWER", "{engine:?}");
            let prompt = claude.read("prompt");
            assert_eq!(prompt["message"]["content"], "Hello?");
            assert_eq!(prompt["session_id"], session.native_id);
            let args = claude.read("args");
            let args: Vec<&str> = args
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| arg.as_str().unwrap())
                .collect();
            assert!(args.contains(&format!("--session-id={}", session.native_id).as_str()));
            for flag in [
                "--print",
                "--include-partial-messages",
                "--permission-prompt-tool",
                "stdio",
            ] {
                assert!(args.contains(&flag), "{engine:?}: {args:?}");
            }
        }
    }

    /// The flags that say which settings Claude loads, each with its JSON value.
    fn settings_flags(args: &Value) -> Vec<(String, Value)> {
        let args: Vec<&str> = args
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap())
            .collect();
        let mut flags = Vec::new();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            if arg.starts_with("--setting-sources") || arg == "--strict-mcp-config" {
                flags.push((arg.to_owned(), Value::Null));
            } else if ["--mcp-config", "--settings"].contains(&arg) {
                let value = serde_json::from_str(args.next().unwrap()).unwrap();
                flags.push((arg.to_owned(), value));
            }
        }
        flags
    }

    /// Both engines start Claude with its settings off, by the same flags: no settings files, so
    /// no hooks or plugins, and no MCP servers. A context budget adds only its own `--settings`.
    #[tokio::test]
    async fn claude_starts_with_the_same_settings_on_both_engines() {
        let budget = ContextBudget::Tokens { tokens: 300_000 };
        let mut started = Vec::new();
        for engine in ENGINES {
            let claude = Claude::new(engine, "result()");
            // The native adapter sets a budget only on the Claude versions it was checked on.
            if engine == Engine::Native {
                claude.write("version", "2.1.286 (Claude Code)");
            }
            let session = claude.session().await;
            for request in [
                TurnRequest::new("Go"),
                TurnRequest::new("Go").with_context_budget(budget),
            ] {
                let mut turn = claude.turn(&session, request).await;
                collect(&mut turn).await;
                started.push((engine, settings_flags(&claude.read("args"))));
            }
        }
        let off = vec![
            ("--setting-sources=".to_owned(), Value::Null),
            ("--strict-mcp-config".to_owned(), Value::Null),
            ("--mcp-config".to_owned(), json!({"mcpServers": {}})),
        ];
        let mut budgeted = off.clone();
        budgeted.push((
            "--settings".to_owned(),
            json!({"autoCompactEnabled": true, "autoCompactWindow": 300_000, "env": {
                "DISABLE_COMPACT": "0", "DISABLE_AUTO_COMPACT": "0",
                "CLAUDE_CODE_AUTO_COMPACT_WINDOW": ""}}),
        ));
        assert_eq!(
            started,
            [
                (Engine::Native, off.clone()),
                (Engine::Native, budgeted.clone()),
                (Engine::Eevee, off),
                (Engine::Eevee, budgeted),
            ]
        );
    }

    /// Claude runs with Prompting Time's own environment on both engines, less CLAUDECODE, which
    /// a Claude Code terminal sets, and with Prompting Time's entrypoint. A test can't safely set
    /// a variable in its own process while other tests run, so this one runs itself again with
    /// the variables set.
    #[tokio::test]
    async fn claude_runs_with_the_apps_environment_less_claudecode() {
        if std::env::var_os("CLAUDECODE").is_none() {
            let run = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "claude_engines::claude_runs_with_the_apps_environment_less_claudecode",
                ])
                .env("CLAUDECODE", "1")
                .env("INVENTED_VARIABLE", "kept")
                .output()
                .await
                .unwrap();
            let output = String::from_utf8_lossy(&run.stdout);
            assert!(
                run.status.success(),
                "the run with CLAUDECODE set failed:\n{output}"
            );
            assert!(output.contains("1 passed"), "{output}");
            return;
        }
        for engine in ENGINES {
            let claude = Claude::new(engine, "result()");
            let session = claude.session().await;
            let mut turn = claude.turn(&session, TurnRequest::new("Go")).await;
            collect(&mut turn).await;
            assert_eq!(
                claude.read("env"),
                json!({"INVENTED_VARIABLE": "kept", "CLAUDECODE": null,
                       "CLAUDE_CODE_ENTRYPOINT": "prompting-time"}),
                "{engine:?}"
            );
        }
    }

    /// The adapter for `engine` and a clone of it, sharing its sessions, whose turn start waits
    /// `limit` for Claude rather than `OPERATION_TIMEOUT`'s 30 s.
    fn adapters_with_start_timeout(
        engine: Engine,
        folder: &Path,
        limit: Duration,
    ) -> (Arc<dyn ProviderAdapter>, Arc<dyn ProviderAdapter>) {
        let binary = folder.join("claude");
        match engine {
            Engine::Native => {
                let adapter = ClaudeAdapter::new(binary);
                let quick = adapter.clone().with_start_timeout(limit);
                (Arc::new(adapter), Arc::new(quick))
            }
            Engine::Eevee => {
                let adapter = EeveeAdapter::claude(binary, None, folder.join("transcripts"));
                let quick = adapter.clone().with_start_timeout(limit);
                (Arc::new(adapter), Arc::new(quick))
            }
        }
    }

    /// A turn's start waits its limit (30 s in the app) for Claude to initialize on both engines,
    /// then fails, its Claude killed; the session's next turn starts. The limit is shortened to 3 s
    /// here, which still leaves the stand-in time to start and hold `initialize` on a loaded Mac.
    #[tokio::test]
    async fn a_start_claude_never_answers_fails_after_its_limit() {
        const LIMIT: Duration = Duration::from_secs(3);
        let wait = |engine| async move {
            let mut claude = Claude::new(engine, "result()");
            let (adapter, quick) =
                adapters_with_start_timeout(engine, claude.directory.path(), LIMIT);
            claude.adapter = adapter;
            claude.write("hold-initialize", "");
            let session = claude.session().await;
            let began = std::time::Instant::now();
            let error = quick
                .start_turn(&session, TurnRequest::new("first"))
                .await
                .unwrap_err();
            let waited = began.elapsed();
            assert_eq!(
                error,
                ProviderError::Protocol {
                    category: "claude-initialize-timeout".into()
                },
                "{engine:?}"
            );
            assert!(
                (LIMIT..LIMIT + Duration::from_secs(10)).contains(&waited),
                "{engine:?}: {waited:?}"
            );
            assert!(
                claude.path("initialize.ready").exists(),
                "{engine:?}: Claude was holding initialize"
            );
            let pid = claude.read("pid").as_u64().unwrap();
            timeout(Duration::from_secs(10), async {
                while !gone(pid) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{engine:?}: Claude still runs"));
            fs::remove_file(claude.path("hold-initialize")).unwrap();
            let mut turn = claude.turn(&session, TurnRequest::new("second")).await;
            collect(&mut turn).await;
            assert_eq!(claude.lines("prompts"), [json!("second")], "{engine:?}");
        };
        tokio::join!(wait(Engine::Native), wait(Engine::Eevee));
    }

    #[tokio::test]
    async fn claude_approval_carries_its_details_and_the_answer_reaches_claude() {
        for engine in ENGINES {
            for (response, behavior) in [
                (ApprovalResponse::Approved, "allow"),
                (ApprovalResponse::Denied, "deny"),
            ] {
                let claude = Claude::new(
                    engine,
                    "permission()\nrecord('answer', answer_to('request-1'))\nresult()",
                );
                let session = claude.session().await;
                let mut turn = claude.turn(&session, TurnRequest::new("Write it")).await;
                let request_id = loop {
                    match next(&mut turn).await.unwrap() {
                        ProviderEvent::ApprovalRequested {
                            request_id,
                            operation,
                            scope,
                            details,
                        } => {
                            assert_eq!(operation, "Write", "{engine:?}");
                            assert_eq!(scope, "invented.txt");
                            let Some(ApprovalRequestDetails::FileChange { changes, .. }) = details
                            else {
                                panic!("{engine:?}: no file change detail");
                            };
                            assert_eq!(changes[0].path, "invented.txt");
                            break request_id;
                        }
                        _ => continue,
                    }
                };
                let wrong = claude
                    .adapter
                    .respond(&session, "invented-request", ApprovalResponse::Approved)
                    .await
                    .unwrap_err();
                assert_eq!(wrong.dispatch_certainty(), DispatchCertainty::NotDispatched);
                claude
                    .adapter
                    .respond(&session, &request_id, response.clone())
                    .await
                    .unwrap();
                // A request is answered once.
                assert!(
                    claude
                        .adapter
                        .respond(&session, &request_id, response)
                        .await
                        .is_err()
                );
                let events = ok(&collect(&mut turn).await);
                assert_eq!(events.last(), Some(&ProviderEvent::TurnCompleted));
                let answer = claude.read("answer");
                assert_eq!(answer["response"]["behavior"], behavior, "{engine:?}");
                if behavior == "allow" {
                    assert_eq!(
                        answer["response"]["updatedInput"]["file_path"],
                        "invented.txt"
                    );
                }
            }
        }
    }

    const QUESTION: &str = r#"
emit(dict(type='control_request', request_id='question-1', request=dict(subtype='can_use_tool',
     tool_name='AskUserQuestion', tool_use_id='tool-question-1', input={'questions':[
     {'question':'Which color?','header':'Color','multiSelect':MULTI,
      'options':[{'label':'RED','description':'warm'},{'label':'GREEN','description':'calm'}]}]})))
record('answer', answer_to('question-1'))
result()
"#;

    #[tokio::test]
    async fn claude_questions_are_answered_by_question_and_multi_select_is_declined() {
        for engine in ENGINES {
            let claude = Claude::new(engine, &QUESTION.replace("MULTI", "False"));
            let session = claude.session().await;
            let mut turn = claude.turn(&session, TurnRequest::new("Ask me")).await;
            let (request_id, questions) = loop {
                if let ProviderEvent::UserInputRequested {
                    request_id,
                    questions,
                    ..
                } = next(&mut turn).await.unwrap()
                {
                    break (request_id, questions);
                }
            };
            assert_eq!(questions.len(), 1);
            assert_eq!(questions[0].question, "Which color?");
            let labels: Vec<_> = questions[0]
                .options
                .as_ref()
                .unwrap()
                .iter()
                .map(|option| option.label.as_str())
                .collect();
            assert_eq!(labels, ["RED", "GREEN"]);
            claude
                .adapter
                .respond(
                    &session,
                    &request_id,
                    ApprovalResponse::Answers(BTreeMap::from([(
                        questions[0].id.clone(),
                        vec!["GREEN".to_owned()],
                    )])),
                )
                .await
                .unwrap();
            assert_eq!(
                ok(&collect(&mut turn).await).last(),
                Some(&ProviderEvent::TurnCompleted)
            );
            assert_eq!(
                claude.read("answer")["response"]["updatedInput"]["answers"],
                json!({"Which color?": "GREEN"}),
                "{engine:?}"
            );

            // A multi-select question is declined at once; the chat never sees it.
            let claude = Claude::new(engine, &QUESTION.replace("MULTI", "True"));
            let session = claude.session().await;
            let mut turn = claude.turn(&session, TurnRequest::new("Ask me")).await;
            let events = ok(&collect(&mut turn).await);
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event, ProviderEvent::UserInputRequested { .. })),
                "{engine:?}: {events:?}"
            );
            assert_eq!(events.last(), Some(&ProviderEvent::TurnCompleted));
            assert_eq!(
                claude.read("answer")["response"]["behavior"],
                "deny",
                "{engine:?}"
            );
        }
    }

    const CONTINUITY: &str = r#"
if any(arg.startswith('--resume=') for arg in sys.argv):
    assistant([{'type':'text','text':(root / 'context').read_text()}])
else:
    (root / 'context').write_text('INVENTED-CONTINUITY')
    assistant([{'type':'text','text':'STORED'}])
result()
"#;

    /// Review Focus 1: a chat started on one engine resumes the same Claude session on the other.
    #[tokio::test]
    async fn claude_session_resumes_across_engines_and_restarts() {
        for first in ENGINES {
            for second in ENGINES {
                let claude = Claude::new(first, CONTINUITY);
                let session = claude.session().await;
                let mut turn = claude.turn(&session, TurnRequest::new("Remember")).await;
                assert_eq!(text(&ok(&collect(&mut turn).await)), "STORED");
                assert!(
                    claude.lines("argvs")[0]
                        .as_array()
                        .unwrap()
                        .contains(&json!(format!("--session-id={}", session.native_id)))
                );

                // The app restarts on `second`: a new adapter resumes the stored id.
                let restarted = adapter(second, claude.directory.path());
                let resumed = claude
                    .resume_on(restarted.as_ref(), &session.native_id)
                    .await
                    .unwrap();
                assert_eq!(resumed, session, "{first:?} then {second:?}");
                let mut turn = restarted
                    .start_turn(&resumed, TurnRequest::new("Recall"))
                    .await
                    .unwrap();
                assert_eq!(
                    text(&ok(&collect(&mut turn).await)),
                    "INVENTED-CONTINUITY",
                    "{first:?} then {second:?}"
                );
                assert!(
                    claude
                        .read("args")
                        .as_array()
                        .unwrap()
                        .contains(&json!(format!("--resume={}", session.native_id))),
                    "{first:?} then {second:?}"
                );
                assert_eq!(claude.read("prompt")["session_id"], session.native_id);
            }
        }
    }

    /// Review Focus 1, in the app: the engine changes between app runs (config.json is read at
    /// start), and the chat's next turn resumes its stored Claude session.
    #[tokio::test]
    async fn switching_engines_between_app_runs_resumes_the_chats_claude_session() {
        for first in ENGINES {
            for second in ENGINES {
                let claude = Claude::new(first, CONTINUITY);
                let database = claude.path("app.sqlite");
                let app = |engine: Engine, store: Store| {
                    PromptingTime::new(
                        store,
                        Router::default(),
                        WorkspaceManager::new(claude.path("work")),
                        vec![adapter(engine, claude.directory.path())],
                        MAX_CONCURRENT_ROOT_RUNS,
                    )
                    .unwrap()
                };
                let store = Store::open(&database).await.unwrap();
                let running = app(first, store.clone());
                let conversation = running
                    .create_conversation(ConversationRequest::projectless("Switch"))
                    .await
                    .unwrap();
                let mut request = submit(conversation.id, "Remember");
                request.provider_override = Some(ProviderId::Claude);
                let submission = running.submit(request).await.unwrap();
                let outcome = submission.handle.wait();
                assert_eq!(
                    timeout(Duration::from_secs(10), outcome)
                        .await
                        .unwrap()
                        .unwrap()
                        .status,
                    RunStatus::Completed
                );
                let native = store
                    .load_provider_session(conversation.id, ProviderId::Claude)
                    .await
                    .unwrap()
                    .unwrap();
                running.shutdown().await.unwrap();
                drop(running);
                drop(store);

                let store = Store::open(&database).await.unwrap();
                let running = app(second, store.clone());
                assert_eq!(running.reconcile_startup().await.unwrap(), 0);
                let mut request = submit(conversation.id, "Recall");
                request.provider_override = Some(ProviderId::Claude);
                let submission = running.submit(request).await.unwrap();
                let outcome = submission.handle.wait();
                assert_eq!(
                    timeout(Duration::from_secs(10), outcome)
                        .await
                        .unwrap()
                        .unwrap()
                        .status,
                    RunStatus::Completed,
                    "{first:?} then {second:?}"
                );
                assert_eq!(
                    store
                        .load_provider_session(conversation.id, ProviderId::Claude)
                        .await
                        .unwrap()
                        .unwrap(),
                    native
                );
                assert!(
                    claude
                        .read("args")
                        .as_array()
                        .unwrap()
                        .contains(&json!(format!("--resume={}", native.native_id))),
                    "{first:?} then {second:?}"
                );
                let timeline = running
                    .load_timeline_snapshot(conversation.id, None, 80)
                    .await
                    .unwrap();
                assert!(
                    timeline
                        .events
                        .items
                        .iter()
                        .any(|record| record.event.content == "INVENTED-CONTINUITY"),
                    "{first:?} then {second:?}"
                );
                running.shutdown().await.unwrap();
            }
        }
    }

    #[tokio::test]
    async fn claude_interrupt_ends_the_turn_interrupted() {
        for engine in ENGINES {
            let claude = Claude::new(engine, "wait_for_interrupt()");
            let session = claude.session().await;
            let mut turn = claude
                .turn(&session, TurnRequest::new("Take it slow"))
                .await;
            let ProviderEvent::TurnStarted { native_turn_id } = next(&mut turn).await.unwrap()
            else {
                panic!("{engine:?}: the turn's first event names it");
            };
            let stale = claude
                .adapter
                .interrupt(&session, "invented-turn")
                .await
                .unwrap_err();
            assert_eq!(stale.dispatch_certainty(), DispatchCertainty::NotDispatched);
            claude
                .adapter
                .interrupt(&session, &native_turn_id)
                .await
                .unwrap();
            let events = ok(&collect(&mut turn).await);
            assert_eq!(
                events.last(),
                Some(&ProviderEvent::Interrupted),
                "{engine:?}"
            );
        }
    }

    #[tokio::test]
    async fn claude_effort_claude_caps_is_refused_on_manual_and_reported_on_auto() {
        for engine in ENGINES {
            let claude = Claude::new(engine, "result()");
            claude.write(
                "thinking-metadata",
                json!({"applied": {"model": "invented-model", "effort": "medium"}}).to_string(),
            );
            let session = claude.session().await;
            let error = claude
                .adapter
                .start_turn(&session, thinking(manual("high")))
                .await
                .unwrap_err();
            assert_eq!(
                error,
                ProviderError::NotDispatched {
                    category: ProviderErrorCategory::UnsupportedThinking
                },
                "{engine:?}"
            );
            assert!(claude.lines("prompts").is_empty(), "{engine:?}");

            let mut turn = claude
                .turn(&session, thinking(ThinkingPreference::Auto))
                .await;
            assert_eq!(
                turn.thinking().unwrap().configured_effort.as_deref(),
                Some("medium"),
                "{engine:?}"
            );
            collect(&mut turn).await;
            assert_eq!(claude.lines("prompts").len(), 1);
            // Decided difference: the native adapter starts Claude with the effort Auto chose
            // and Claude caps it; eevee refuses that before the message, so the bridge asks
            // again with the effort Claude applies.
            assert_eq!(
                claude.read("effort-env"),
                match engine {
                    Engine::Native => json!("high"),
                    Engine::Eevee => json!("medium"),
                }
            );
        }
    }

    #[tokio::test]
    async fn claude_context_budget_runs_only_when_claudes_settings_apply_it() {
        let budget = ContextBudget::Tokens { tokens: 300_000 };
        for engine in ENGINES {
            let claude = Claude::new(engine, "result()");
            // Decided difference: the native adapter sets a budget only on the Claude versions
            // its settings were checked on; eevee on any it runs, by Claude's settings readback.
            if engine == Engine::Native {
                claude.write("version", "2.1.286 (Claude Code)");
            }
            let session = claude.session().await;
            let mut turn = claude
                .turn(&session, TurnRequest::new("Go").with_context_budget(budget))
                .await;
            collect(&mut turn).await;
            assert_eq!(
                claude.read("compaction-env"),
                json!({"DISABLE_COMPACT":"0","DISABLE_AUTO_COMPACT":"0","CLAUDE_CODE_AUTO_COMPACT_WINDOW":""}),
                "{engine:?}"
            );
            // Settings that don't apply it refuse the turn before its message.
            claude.write(
                "thinking-metadata",
                json!({"effective": {"autoCompactEnabled": false}}).to_string(),
            );
            let error = claude
                .adapter
                .start_turn(&session, TurnRequest::new("Go").with_context_budget(budget))
                .await
                .unwrap_err();
            assert_eq!(
                error,
                ProviderError::NotDispatched {
                    category: ProviderErrorCategory::UnsupportedContextBudget
                },
                "{engine:?}"
            );
            assert_eq!(claude.lines("prompts").len(), 1);
        }
    }

    #[tokio::test]
    async fn claude_compaction_keeps_its_native_session_and_boundary() {
        for engine in ENGINES {
            let claude = Claude::new(
                engine,
                r#"
system('status', status='compacting', uuid='status-1')
system('compact_boundary', uuid='boundary-1', compact_metadata={'trigger':'auto','pre_tokens':1})
system('status', status=None, uuid='status-2')
result()
"#,
            );
            let session = claude.session().await;
            let mut turn = claude.turn(&session, TurnRequest::new("Go")).await;
            let phases: Vec<_> = ok(&collect(&mut turn).await)
                .into_iter()
                .filter_map(|event| match event {
                    ProviderEvent::Compaction { observation } => {
                        assert_eq!(observation.native_session_id, session.native_id);
                        Some(observation.phase)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                phases,
                [
                    CompactionPhase::Started,
                    CompactionPhase::Completed {
                        boundary_id: "boundary-1".into()
                    },
                    CompactionPhase::Cleared,
                ],
                "{engine:?}"
            );
        }
    }

    #[tokio::test]
    async fn claude_sub_agents_and_file_changes_keep_their_native_ids() {
        for engine in ENGINES {
            let claude = Claude::new(
                engine,
                r#"
assistant([{'type':'tool_use','id':'agent-1','name':'Agent','input':{'description':'Invented','prompt':'Go'}}])
task('task_started', 'task-1', 'agent-1', description='Invented')
assistant([{'type':'tool_use','id':'write-1','name':'Write','input':{'file_path':'invented.txt','content':'x'}}], parent='agent-1', mid='message-2')
tool_result('write-1', parent='agent-1')
task('task_notification', 'task-1', 'agent-1', status='completed', summary='done', output_file='')
tool_result('agent-1')
assistant([{'type':'text','text':'Done.'}], mid='message-3')
result()
"#,
            );
            let session = claude.session().await;
            let mut turn = claude.turn(&session, TurnRequest::new("Go")).await;
            let events = collect(&mut turn).await;
            assert!(events.iter().all(Result::is_ok), "{engine:?}: {events:?}");
            let events = ok(&events);
            let children: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    ProviderEvent::ChildAgentActivity {
                        native_item_id,
                        parent_native_thread_id,
                        child_statuses,
                        ..
                    } => Some((
                        native_item_id.clone(),
                        parent_native_thread_id.clone(),
                        child_statuses[0].native_thread_id.clone(),
                        child_statuses[0].status.clone(),
                    )),
                    _ => None,
                })
                .collect();
            assert_eq!(
                children,
                [
                    (
                        "agent-1".to_owned(),
                        session.native_id.clone(),
                        "task-1".to_owned(),
                        NativeAgentStatus::Running
                    ),
                    (
                        "agent-1".to_owned(),
                        session.native_id.clone(),
                        "task-1".to_owned(),
                        NativeAgentStatus::Completed
                    ),
                ],
                "{engine:?}"
            );
            let write = events
                .iter()
                .rev()
                .find_map(|event| match event {
                    ProviderEvent::NativeItemActivity {
                        native_item_id,
                        native_agent_id,
                        mutation,
                        ..
                    } if native_item_id == "write-1" => Some((native_agent_id.clone(), *mutation)),
                    _ => None,
                })
                .unwrap();
            assert_eq!(
                write,
                (Some("task-1".to_owned()), MutationState::Observed),
                "{engine:?}"
            );
            assert!(events.contains(&ProviderEvent::MutationEvidence {
                mutation: MutationState::Observed
            }));
            assert_eq!(text(&events), "Done.");
            assert_eq!(events.last(), Some(&ProviderEvent::TurnCompleted));
        }
    }

    /// Review Focus 2, at the adapter: what fails after Claude may have the message is
    /// `MayHaveDispatched`; a refusal before it is `NotDispatched`.
    #[tokio::test]
    async fn claude_failures_say_whether_claude_may_have_the_message() {
        for engine in ENGINES {
            let claude = Claude::new(engine, "sys.exit(1)");
            let session = claude.session().await;
            let mut turn = claude.turn(&session, TurnRequest::new("Go")).await;
            let events = collect(&mut turn).await;
            let error = events
                .iter()
                .find_map(|event| event.as_ref().err())
                .unwrap_or_else(|| panic!("{engine:?}: {events:?}"));
            assert_eq!(
                error.dispatch_certainty(),
                DispatchCertainty::MayHaveDispatched,
                "{engine:?}"
            );
            assert_eq!(claude.lines("prompts").len(), 1);

            // A session Claude doesn't have fails, saying so, as one that may have run.
            let claude = Claude::new(engine, "result()");
            claude.write("missing-resume", "");
            let session = claude
                .resume_on(
                    claude.adapter.as_ref(),
                    "00000000-0000-4000-8000-000000000000",
                )
                .await
                .unwrap();
            let error = claude
                .adapter
                .start_turn(&session, TurnRequest::new("Go"))
                .await
                .unwrap_err();
            assert_eq!(
                error,
                ProviderError::Protocol {
                    category: "claude-native-session-missing-start-new-conversation".into()
                },
                "{engine:?}"
            );
            assert_eq!(
                error.dispatch_certainty(),
                DispatchCertainty::MayHaveDispatched
            );
        }
    }

    fn gone(pid: u64) -> bool {
        // Signal 0 checks that the process exists; a zombie counts as gone once reaped.
        !std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    async fn wait_for(path: PathBuf) {
        timeout(Duration::from_secs(10), async {
            while !path.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }

    /// A stop kills a Claude that ignores its turn's end at once, rather than after the 5 s each
    /// adapter gives Claude to honor an interrupt, and Claude is gone when the stop returns; the
    /// next turn starts and resumes the session. Claude's end is timed by a lock it holds until it
    /// exits, not by the stop's return, since eevee's stop goes on to read the process table, nor
    /// is the next turn's start timed, which starts Python: a loaded machine slows both.
    #[tokio::test]
    async fn stopping_a_turn_kills_claude_and_the_next_turn_resumes() {
        for engine in ENGINES {
            let claude = Claude::new(
                engine,
                r#"
import fcntl
alive = open(root / 'alive', 'w')
fcntl.flock(alive, fcntl.LOCK_EX)
record('alive.ready', True)
time.sleep(120)
"#,
            );
            let session = claude.session().await;
            let mut turn = claude.turn(&session, TurnRequest::new("first")).await;
            assert!(matches!(
                next(&mut turn).await,
                Ok(ProviderEvent::TurnStarted { .. })
            ));
            wait_for(claude.path("alive.ready")).await;
            let pid = claude.read("pid").as_u64().unwrap();
            let alive = fs::File::open(claude.path("alive")).unwrap();
            let since = std::time::Instant::now();
            let ended = tokio::task::spawn_blocking(move || alive.lock().map(|()| since.elapsed()));
            turn.shutdown().await.unwrap();
            let ended = ended.await.unwrap().unwrap();
            assert!(ended < Duration::from_secs(5), "{engine:?}: {ended:?}");
            assert!(gone(pid), "{engine:?}: Claude still runs");
            drop(turn);

            executable(&claude.path("claude"), &format!("{STAND_IN}\nresult()\n"));
            let mut turn = claude.turn(&session, TurnRequest::new("second")).await;
            assert_eq!(
                ok(&collect(&mut turn).await).last(),
                Some(&ProviderEvent::TurnCompleted),
                "{engine:?}"
            );
            assert!(
                claude
                    .read("args")
                    .as_array()
                    .unwrap()
                    .contains(&json!(format!("--resume={}", session.native_id))),
                "{engine:?}"
            );
        }
    }

    /// A start cancelled, or stopped by the adapter's shutdown, before Claude has the message
    /// sends it none; the session's next turn opens it again under its id.
    #[tokio::test]
    async fn a_start_stopped_before_the_message_sends_none() {
        for engine in ENGINES {
            for shutdown in [false, true] {
                let claude = Claude::new(engine, "result()");
                claude.write("hold-initialize", "");
                let session = claude.session().await;
                let adapter = Arc::clone(&claude.adapter);
                let starting = tokio::spawn({
                    let session = session.clone();
                    async move {
                        adapter
                            .start_turn(&session, TurnRequest::new("first"))
                            .await
                    }
                });
                wait_for(claude.path("initialize.ready")).await;
                let pid = claude.read("pid").as_u64().unwrap();
                let mut next = None;
                if shutdown {
                    claude.adapter.shutdown().await.unwrap();
                    assert!(starting.await.unwrap().is_err(), "{engine:?}");
                } else {
                    starting.abort();
                    let _ = starting.await;
                    // A turn started right after the cancelled one starts.
                    fs::remove_file(claude.path("hold-initialize")).unwrap();
                    next = Some(claude.turn(&session, TurnRequest::new("second")).await);
                }
                timeout(Duration::from_secs(15), async {
                    while !gone(pid) {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap_or_else(|_| panic!("{engine:?}: Claude still runs"));
                claude.write("initialize.release", "");
                let Some(mut turn) = next else {
                    assert!(claude.lines("prompts").is_empty(), "{engine:?}");
                    continue;
                };
                collect(&mut turn).await;
                assert_eq!(claude.lines("prompts"), [json!("second")], "{engine:?}");
                assert!(
                    claude
                        .read("args")
                        .as_array()
                        .unwrap()
                        .contains(&json!(format!("--session-id={}", session.native_id))),
                    "{engine:?}: {:?}",
                    claude.read("args")
                );
            }
        }
    }

    #[tokio::test]
    async fn a_message_that_contradicts_its_streamed_text_fails_the_turn() {
        for engine in ENGINES {
            let claude = Claude::new(
                engine,
                r#"
emit(dict(type='stream_event', session_id=session, parent_tool_use_id=None, event=dict(type='message_start', message=dict(id='message-1'))))
emit(dict(type='stream_event', session_id=session, parent_tool_use_id=None, event=dict(type='content_block_start', index=0, content_block=dict(type='text', text=''))))
emit(dict(type='stream_event', session_id=session, parent_tool_use_id=None, event=dict(type='content_block_delta', index=0, delta=dict(type='text_delta', text='WRONG'))))
assistant([{'type':'text','text':'RIGHT ANSWER'}])
result()
"#,
            );
            let session = claude.session().await;
            let mut turn = claude.turn(&session, TurnRequest::new("Hello")).await;
            let events = collect(&mut turn).await;
            assert!(
                matches!(events.last(), Some(Err(ProviderError::Protocol { .. }))),
                "{engine:?}: {events:?}"
            );
            assert!(!ok(&events).contains(&ProviderEvent::TurnCompleted));
        }
    }

    #[tokio::test]
    async fn a_resume_that_crashes_for_another_reason_isnt_a_missing_session() {
        for engine in ENGINES {
            let claude = Claude::new(engine, "result()");
            let crash = "if any(arg.startswith('--resume=') for arg in sys.argv):\n    print('thread panic at invented-hook', file=sys.stderr, flush=True)\n    sys.exit(3)\n";
            let script = STAND_IN.replace(
                "record('pid', os.getpid())\n",
                &format!("{crash}record('pid', os.getpid())\n"),
            );
            executable(&claude.path("claude"), &format!("{script}\nresult()\n"));
            let session = claude
                .resume_on(
                    claude.adapter.as_ref(),
                    "00000000-0000-4000-8000-000000000000",
                )
                .await
                .unwrap();
            let error = match claude
                .adapter
                .start_turn(&session, TurnRequest::new("Go"))
                .await
            {
                Err(error) => error,
                Ok(mut turn) => collect(&mut turn)
                    .await
                    .into_iter()
                    .find_map(Result::err)
                    .unwrap(),
            };
            assert_ne!(
                error,
                ProviderError::Protocol {
                    category: "claude-native-session-missing-start-new-conversation".into()
                },
                "{engine:?}"
            );
            assert_eq!(
                error.dispatch_certainty(),
                DispatchCertainty::MayHaveDispatched
            );
        }
    }

    #[tokio::test]
    async fn health_names_a_claude_older_than_the_engine_runs() {
        for engine in ENGINES {
            let claude = Claude::new(engine, "result()");
            claude.write("version", "2.1.286 (Claude Code)");
            let health = claude.adapter.health().await.unwrap();
            match engine {
                Engine::Native => assert!(matches!(health, ProviderHealth::Healthy { .. })),
                Engine::Eevee => assert_eq!(
                    health,
                    ProviderHealth::Unavailable {
                        category: prompting_time_core::providers::eevee::EEVEE_VERSION_CATEGORY
                            .into()
                    }
                ),
            }
        }
    }

    fn submit(conversation: ConversationId, content: &str) -> SubmitRequest {
        SubmitRequest {
            context_budget: None,
            thinking: None,
            command_id: uuid::Uuid::now_v7().to_string(),
            conversation_id: conversation,
            content: content.into(),
            provider_override: None,
        }
    }

    /// Review Focus 2, in the app: a Claude turn that failed after its message is never sent
    /// again, to Claude or to a fallback provider; one refused before it falls back.
    #[tokio::test]
    async fn a_claude_turn_that_failed_after_dispatch_is_never_retried() {
        for engine in ENGINES {
            for (body, dispatched) in [("sys.exit(1)", true), ("result()", false)] {
                let claude = Claude::new(engine, body);
                let mut request = submit(ConversationId::new(), "Go");
                if !dispatched {
                    // Claude caps the effort the chat asks for: refused before its message.
                    claude.write(
                        "thinking-metadata",
                        json!({"applied": {"model": "invented-model", "effort": "medium"}})
                            .to_string(),
                    );
                    request.thinking = Some(manual("high"));
                }
                let codex = Arc::new(super::FakeAdapter::new(super::Script::Approval));
                let store = Store::open_in_memory().await.unwrap();
                let app = PromptingTime::new(
                    store.clone(),
                    Router::with_default_provider(Some(ProviderId::Claude)),
                    WorkspaceManager::new(claude.path("work")),
                    vec![Arc::clone(&claude.adapter), codex.clone()],
                    MAX_CONCURRENT_ROOT_RUNS,
                )
                .unwrap();
                let conversation = app
                    .create_conversation(ConversationRequest::projectless("Dispatch"))
                    .await
                    .unwrap();
                let outcome = timeout(
                    Duration::from_secs(20),
                    app.submit(SubmitRequest {
                        conversation_id: conversation.id,
                        ..request
                    })
                    .await
                    .unwrap()
                    .handle
                    .wait(),
                )
                .await
                .unwrap()
                .unwrap();
                let run = store.load_run(outcome.primary_run_id).await.unwrap();
                if dispatched {
                    assert_eq!(outcome.status, RunStatus::Failed, "{engine:?}");
                    assert!(outcome.fallback_run_id.is_none(), "{engine:?}");
                    assert_eq!(
                        run.dispatch_certainty,
                        Some(DispatchCertainty::MayHaveDispatched)
                    );
                    assert_eq!(claude.lines("prompts").len(), 1, "{engine:?}");
                    assert_eq!(codex.turns(), 0, "{engine:?}");
                } else {
                    assert!(outcome.fallback_run_id.is_some(), "{engine:?}: {outcome:?}");
                    assert!(claude.lines("prompts").is_empty(), "{engine:?}");
                    assert_eq!(codex.turns(), 1, "{engine:?}");
                }
                app.shutdown().await.unwrap();
            }
        }
    }

    /// A stopped run ends interrupted even when Claude ignores SIGTERM: eevee kills it only after
    /// its 2 s grace, and the run waits for that rather than calling the stop failed.
    #[tokio::test]
    async fn stopping_a_claude_that_ignores_sigterm_ends_its_run_interrupted() {
        for engine in ENGINES {
            let claude = Claude::new(
                engine,
                r#"
import signal
signal.signal(signal.SIGTERM, signal.SIG_IGN)
record('ignoring', True)
time.sleep(120)
"#,
            );
            let store = Store::open_in_memory().await.unwrap();
            let app = PromptingTime::new(
                store,
                Router::with_default_provider(Some(ProviderId::Claude)),
                WorkspaceManager::new(claude.path("work")),
                vec![Arc::clone(&claude.adapter)],
                MAX_CONCURRENT_ROOT_RUNS,
            )
            .unwrap();
            let conversation = app
                .create_conversation(ConversationRequest::projectless("Stop"))
                .await
                .unwrap();
            let handle = app
                .submit(submit(conversation.id, "Go"))
                .await
                .unwrap()
                .handle;
            wait_for(claude.path("ignoring")).await;
            app.interrupt_conversation(conversation.id, handle.run_id())
                .await
                .unwrap();
            let outcome = timeout(Duration::from_secs(20), handle.wait())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(outcome.status, RunStatus::Interrupted, "{engine:?}");
            assert!(gone(claude.read("pid").as_u64().unwrap()), "{engine:?}");
            app.shutdown().await.unwrap();
        }
    }
}

/// Every Devin contract, run on both of Prompting Time's Devin engines: the native adapter
/// (`providers/devin.rs`) and eevee's Session (`providers/eevee.rs`), against one stand-in `devin`
/// (`fixtures/devin_stand_in.py`).
mod devin_engines {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use prompting_time_core::app::{ConversationRequest, PromptingTime, SubmitRequest};
    use prompting_time_core::context_budget::ContextBudget;
    use prompting_time_core::domain::{ConversationId, MutationState, RunStatus};
    use prompting_time_core::providers::devin::DevinAdapter;
    use prompting_time_core::providers::eevee::{EEVEE_DEVIN_VERSION_CATEGORY, EeveeAdapter};
    use prompting_time_core::providers::{
        ApprovalRequestDetails, ApprovalResponse, DispatchCertainty, FileChangeApprovalDetail,
        FileChangeKind, ProviderAdapter, ProviderError, ProviderEvent, ProviderHealth, ProviderId,
        ProviderSession, ProviderTurn, ResumeSession, StartSession, TurnRequest,
    };
    use prompting_time_core::router::{Router, RoutingReason};
    use prompting_time_core::runtime::MAX_CONCURRENT_ROOT_RUNS;
    use prompting_time_core::store::Store;
    use prompting_time_core::thinking::{ThinkingDecision, ThinkingPreference};
    use prompting_time_core::tool_operation::ToolOperationStatus;
    use prompting_time_core::workspace::WorkspaceManager;
    use serde_json::{Value, json};
    use tempfile::TempDir;
    use tokio::time::timeout;

    use super::executable;

    const STAND_IN: &str = include_str!("fixtures/devin_stand_in.py");

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Engine {
        Native,
        Eevee,
    }

    const ENGINES: [Engine; 2] = [Engine::Native, Engine::Eevee];

    /// A stand-in `devin` in a folder of its own, with the workspace beside it.
    struct Devin {
        directory: TempDir,
        adapter: Arc<dyn ProviderAdapter>,
        conversation: ConversationId,
    }

    impl Devin {
        fn new(engine: Engine, body: &str) -> Self {
            Self::with_model(engine, body, None)
        }

        fn with_model(engine: Engine, body: &str, model: Option<&str>) -> Self {
            let directory = tempfile::tempdir().unwrap();
            fs::create_dir(directory.path().join("work")).unwrap();
            write_stand_in(directory.path(), body);
            let adapter = adapter(engine, directory.path(), model);
            Self {
                directory,
                adapter,
                conversation: ConversationId::new(),
            }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.directory.path().join(name)
        }

        fn write(&self, name: &str, value: impl AsRef<[u8]>) {
            fs::write(self.path(name), value).unwrap();
        }

        fn read(&self, name: &str) -> Value {
            serde_json::from_slice(&fs::read(self.path(name)).unwrap()).unwrap()
        }

        /// Each line the stand-in appended to `name`.
        fn lines(&self, name: &str) -> Vec<Value> {
            fs::read_to_string(self.path(name))
                .unwrap_or_default()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }

        async fn session(&self) -> ProviderSession {
            self.adapter
                .start_session(StartSession {
                    context_budget: ContextBudget::default(),
                    conversation_id: self.conversation,
                    working_directory: self.path("work"),
                    remote: None,
                })
                .await
                .unwrap()
        }

        async fn resume_on(
            &self,
            adapter: &dyn ProviderAdapter,
            native_id: &str,
        ) -> Result<ProviderSession, ProviderError> {
            adapter
                .resume_session(
                    native_id,
                    ResumeSession {
                        context_budget: ContextBudget::provider_default(),
                        conversation_id: self.conversation,
                        working_directory: self.path("work"),
                        remote: None,
                    },
                )
                .await
        }

        async fn turn(&self, session: &ProviderSession, prompt: &str) -> ProviderTurn {
            self.adapter
                .start_turn(session, TurnRequest::new(prompt))
                .await
                .unwrap()
        }
    }

    fn write_stand_in(folder: &Path, body: &str) {
        executable(&folder.join("devin"), &format!("{STAND_IN}\n{body}\n"));
    }

    fn adapter(engine: Engine, folder: &Path, model: Option<&str>) -> Arc<dyn ProviderAdapter> {
        let binary = folder.join("devin");
        let model = model.map(str::to_owned);
        match engine {
            Engine::Native => Arc::new(DevinAdapter::new(binary, model)),
            Engine::Eevee => Arc::new(EeveeAdapter::devin(
                binary,
                model,
                folder.join("transcripts"),
            )),
        }
    }

    async fn next(turn: &mut ProviderTurn) -> ProviderEvent {
        timeout(Duration::from_secs(10), turn.recv())
            .await
            .expect("bounded event wait")
            .expect("event")
            .expect("no error")
    }

    /// The turn's events through its end, then its owner shut down.
    async fn collect(turn: &mut ProviderTurn) -> Vec<Result<ProviderEvent, ProviderError>> {
        let mut events = Vec::new();
        while let Some(value) = timeout(Duration::from_secs(10), turn.recv()).await.unwrap() {
            events.push(value);
        }
        turn.shutdown().await.unwrap();
        events
    }

    fn ok(events: &[Result<ProviderEvent, ProviderError>]) -> Vec<ProviderEvent> {
        events
            .iter()
            .filter_map(|event| event.clone().ok())
            .collect()
    }

    fn text(events: &[ProviderEvent]) -> String {
        events
            .iter()
            .filter_map(|event| match event {
                ProviderEvent::AssistantMessageDelta { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect()
    }

    fn gone(pid: u64) -> bool {
        // Signal 0 checks that the process exists; a zombie counts as gone once reaped.
        !std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    async fn wait_gone(pid: u64, engine: Engine) {
        timeout(Duration::from_secs(15), async {
            while !gone(pid) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{engine:?}: Devin still runs"));
    }

    async fn wait_for(path: PathBuf) {
        timeout(Duration::from_secs(10), async {
            while !path.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn health_reads_the_version_and_the_sign_in() {
        for engine in ENGINES {
            let devin = Devin::new(engine, "");
            assert_eq!(
                devin.adapter.health().await.unwrap(),
                ProviderHealth::Healthy {
                    version: "3000.11.234".into()
                },
                "{engine:?}"
            );
            devin.write("auth", "Not logged in");
            assert_eq!(
                devin.adapter.health().await.unwrap(),
                ProviderHealth::Unavailable {
                    category: "devin-login-required-run-devin-auth-login".into()
                },
                "{engine:?}"
            );
        }
    }

    #[tokio::test]
    async fn health_names_a_devin_older_than_the_engine_runs() {
        for engine in ENGINES {
            let devin = Devin::new(engine, "");
            devin.write("version", "devin 3000.10.1 (invented)");
            let health = devin.adapter.health().await.unwrap();
            match engine {
                Engine::Native => assert!(matches!(health, ProviderHealth::Healthy { .. })),
                Engine::Eevee => assert_eq!(
                    health,
                    ProviderHealth::Unavailable {
                        category: EEVEE_DEVIN_VERSION_CATEGORY.into()
                    }
                ),
            }
        }
    }

    /// Devin runs with Prompting Time's own environment on both engines, less ACP_BACKEND, which
    /// Devin Desktop's terminals set and with which the CLI reports no login, and DEVIN_MODEL. A
    /// test can't safely set a variable in its own process while other tests run, so this one
    /// runs itself again with the variables set.
    #[tokio::test]
    async fn devin_runs_with_the_apps_environment_less_acp_backend_and_devin_model() {
        if std::env::var_os("ACP_BACKEND").is_none() {
            let run = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "devin_engines::devin_runs_with_the_apps_environment_less_acp_backend_and_devin_model",
                ])
                .env("ACP_BACKEND", "windsurf")
                .env("DEVIN_MODEL", "invented-other-model")
                .env("INVENTED_VARIABLE", "kept")
                .output()
                .await
                .unwrap();
            let output = String::from_utf8_lossy(&run.stdout);
            assert!(
                run.status.success(),
                "the run with ACP_BACKEND set failed:\n{output}"
            );
            assert!(output.contains("1 passed"), "{output}");
            return;
        }
        for engine in ENGINES {
            let devin = Devin::new(engine, "stop()");
            assert!(
                matches!(
                    devin.adapter.health().await.unwrap(),
                    ProviderHealth::Healthy { .. }
                ),
                "{engine:?}"
            );
            let session = devin.session().await;
            let mut turn = devin.turn(&session, "Say hello").await;
            let events = collect(&mut turn).await;
            assert_eq!(
                events.last(),
                Some(&Ok(ProviderEvent::TurnCompleted)),
                "{engine:?}"
            );
            assert_eq!(
                devin.read("env"),
                json!({"INVENTED_VARIABLE": "kept", "DEVIN_MODEL": null, "ACP_BACKEND": null}),
                "{engine:?}"
            );
        }
    }

    /// A session is created and kept, with the configured model after `acp`, where Devin takes
    /// it; each turn reports the model and thought level Devin's session says; a later turn loads
    /// the session, discarding the history Devin replays.
    #[tokio::test]
    async fn a_session_is_created_kept_and_loaded_and_text_streams() {
        for engine in ENGINES {
            let devin = Devin::with_model(
                engine,
                r#"
text('Hello ')
text('there')
update('agent_thought_chunk', content={'type':'text','text':'PRIVATE-THOUGHT'})
update('usage_update', used=1, size=2)
update('plan', entries=[{'content':'PRIVATE-PLAN','status':'pending'}])
stop()
"#,
                Some("invented-fast"),
            );
            let session = devin.session().await;
            assert_eq!(session.native_id, "invented-session", "{engine:?}");
            let new = devin.read("new");
            let cwd = devin.path("work").canonicalize().unwrap();
            assert_eq!(new["cwd"], json!(cwd), "{engine:?}");
            assert_eq!(new["mcpServers"], json!([]), "{engine:?}");
            assert_eq!(new["_meta"]["cognition.ai/persistOnCreate"], true);
            for prompt in ["Say hello", "Again"] {
                let mut turn = devin.turn(&session, prompt).await;
                let thinking = turn.thinking().cloned().unwrap();
                assert_eq!(thinking.model, "invented-model", "{engine:?}");
                assert_eq!(thinking.configured_effort.as_deref(), Some("high"));
                assert!(thinking.supported_efforts.is_empty());
                let events = collect(&mut turn).await;
                assert!(events.iter().all(Result::is_ok), "{engine:?}: {events:?}");
                let events = ok(&events);
                assert!(
                    matches!(events.first(), Some(ProviderEvent::TurnStarted { .. })),
                    "{engine:?}: {events:?}"
                );
                // The history session/load replays, Devin's thoughts, and its plan never reach
                // the timeline.
                assert_eq!(text(&events), "Hello there", "{engine:?}");
                assert_eq!(events.len(), 4, "{engine:?}: {events:?}");
                assert_eq!(events.last(), Some(&ProviderEvent::TurnCompleted));
                assert_eq!(
                    devin.read("prompt")["prompt"],
                    json!([{"type":"text","text":prompt}])
                );
                assert_eq!(devin.read("prompt")["sessionId"], "invented-session");
            }
            let load = devin.read("load");
            assert_eq!(load["sessionId"], "invented-session");
            assert_eq!(load["cwd"], json!(cwd));
            assert_eq!(load["mcpServers"], json!([]));
            // Natively, one process creates the session, then one runs each turn; on eevee the
            // first turn runs on the process that created the session.
            assert_eq!(
                devin.lines("argvs"),
                vec![
                    json!(["acp", "--model", "invented-fast"]);
                    if engine == Engine::Native { 3 } else { 2 }
                ],
                "{engine:?}"
            );
            assert_eq!(
                devin.lines("loads").len(),
                if engine == Engine::Native { 2 } else { 1 }
            );
        }
    }

    #[tokio::test]
    async fn tool_calls_and_an_approved_permission_reach_the_timeline() {
        for engine in ENGINES {
            let devin = Devin::new(
                engine,
                r#"
text('Looking')
update('tool_call', toolCallId='tool-1', title='Ran touch', kind='execute', status='pending', rawInput={'command':'touch invented'})
permission()
reply = receive()
record('reply', reply)
update('tool_call_update', toolCallId='tool-1', status='completed', content=[{'type':'content','content':{'type':'text','text':'done'}}])
update('tool_call', toolCallId='tool-2', title='Edit notes', kind='edit', status='completed', locations=[{'path':'/invented/notes.md'}])
text('Finished')
stop()
"#,
            );
            let session = devin.session().await;
            let mut turn = devin.turn(&session, "Touch a file").await;
            let ProviderEvent::TurnStarted { native_turn_id } = next(&mut turn).await else {
                panic!("{engine:?}: started");
            };
            let ProviderEvent::AssistantMessageDelta {
                native_item_id: first_text,
                ..
            } = next(&mut turn).await
            else {
                panic!("{engine:?}: text");
            };
            assert_eq!(first_text, format!("{native_turn_id}:text:0"));
            let ProviderEvent::NativeItemActivity {
                native_item_id,
                operation: Some(operation),
                mutation,
                ..
            } = next(&mut turn).await
            else {
                panic!("{engine:?}: tool call");
            };
            assert_eq!(native_item_id, "tool-1");
            assert_eq!(operation.title, "Ran touch");
            assert_eq!(operation.input.as_deref(), Some("touch invented"));
            assert_eq!(operation.status, ToolOperationStatus::Running);
            assert_eq!(mutation, MutationState::Unknown);
            let ProviderEvent::ApprovalRequested {
                request_id,
                operation,
                scope,
                details,
            } = next(&mut turn).await
            else {
                panic!("{engine:?}: permission");
            };
            assert_eq!(operation, "Exec(touch)");
            assert_eq!(scope, "Current Devin session workspace");
            assert_eq!(
                details,
                Some(ApprovalRequestDetails::CommandExecution {
                    command: Some("touch invented".into()),
                    cwd: None
                })
            );
            devin
                .adapter
                .respond(&session, &request_id, ApprovalResponse::Approved)
                .await
                .unwrap();
            // A second answer to the same request is refused.
            assert!(
                devin
                    .adapter
                    .respond(&session, &request_id, ApprovalResponse::Denied)
                    .await
                    .is_err(),
                "{engine:?}"
            );
            let ProviderEvent::NativeItemActivity {
                operation: Some(operation),
                mutation,
                ..
            } = next(&mut turn).await
            else {
                panic!("{engine:?}: tool update");
            };
            assert_eq!(operation.status, ToolOperationStatus::Succeeded);
            assert_eq!(operation.output.as_deref(), Some("done"));
            assert_eq!(mutation, MutationState::Unknown);
            let ProviderEvent::NativeItemActivity {
                operation: Some(operation),
                mutation,
                ..
            } = next(&mut turn).await
            else {
                panic!("{engine:?}: edit");
            };
            assert_eq!(operation.input.as_deref(), Some("/invented/notes.md"));
            assert_eq!(mutation, MutationState::Observed, "{engine:?}");
            let ProviderEvent::AssistantMessageDelta { native_item_id, .. } = next(&mut turn).await
            else {
                panic!("{engine:?}: text after the tools");
            };
            // Text after a tool call is a timeline item of its own.
            assert_eq!(native_item_id, format!("{native_turn_id}:text:2"));
            let rest = collect(&mut turn).await;
            assert_eq!(
                rest.last().unwrap().as_ref().unwrap(),
                &ProviderEvent::TurnCompleted,
                "{engine:?}"
            );
            assert_eq!(
                devin.read("reply"),
                json!({"jsonrpc":"2.0","id":"permission-1","result":{"outcome":{"outcome":"selected","optionId":"allow_once"}}}),
                "{engine:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_denied_permission_answers_reject_once_and_a_failed_tool_shows_its_error() {
        for engine in ENGINES {
            let devin = Devin::new(
                engine,
                r#"
update('tool_call', toolCallId='tool-1', title='Ran touch', kind='execute', rawInput={'command':'touch invented'})
permission()
record('reply', receive())
update('tool_call_update', toolCallId='tool-1', status='failed', content=[{'type':'content','content':{'type':'text','text':'rejected'}}])
stop()
"#,
            );
            let session = devin.session().await;
            let mut turn = devin.turn(&session, "Touch a file").await;
            let request_id = loop {
                if let ProviderEvent::ApprovalRequested { request_id, .. } = next(&mut turn).await {
                    break request_id;
                }
            };
            devin
                .adapter
                .respond(&session, &request_id, ApprovalResponse::Denied)
                .await
                .unwrap();
            let ProviderEvent::NativeItemActivity {
                operation: Some(operation),
                ..
            } = next(&mut turn).await
            else {
                panic!("{engine:?}: tool update");
            };
            assert_eq!(operation.status, ToolOperationStatus::Failed);
            assert_eq!(operation.error.as_deref(), Some("rejected"), "{engine:?}");
            assert_eq!(operation.output, None);
            collect(&mut turn).await;
            assert_eq!(
                devin.read("reply")["result"]["outcome"]["optionId"],
                "reject_once",
                "{engine:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_delete_permission_shows_a_delete_and_a_move_shows_no_file_change() {
        for engine in ENGINES {
            let devin = Devin::new(
                engine,
                r#"
update('tool_call', toolCallId='tool-1', title='Delete notes', kind='delete', locations=[{'path':'/invented/notes.md'}])
permission('permission-1', 'tool-1')
update('tool_call', toolCallId='tool-2', title='Move notes', kind='move', locations=[{'path':'/invented/notes.md'}])
permission('permission-2', 'tool-2')
time.sleep(60)
"#,
            );
            let session = devin.session().await;
            let mut turn = devin.turn(&session, "Tidy up").await;
            let mut shown = Vec::new();
            while shown.len() < 2 {
                if let ProviderEvent::ApprovalRequested { details, scope, .. } =
                    next(&mut turn).await
                {
                    shown.push((details, scope));
                }
            }
            assert_eq!(
                shown,
                [
                    (
                        Some(ApprovalRequestDetails::FileChange {
                            changes: vec![FileChangeApprovalDetail {
                                path: "/invented/notes.md".into(),
                                change: FileChangeKind::Delete,
                            }],
                            grant_root: None,
                            reason: None,
                        }),
                        "/invented/notes.md".to_owned()
                    ),
                    (None, "/invented/notes.md".to_owned()),
                ],
                "{engine:?}"
            );
            turn.shutdown().await.unwrap();
        }
    }

    #[tokio::test]
    async fn interrupt_cancels_the_session_and_answers_a_pending_permission_as_cancelled() {
        for engine in ENGINES {
            let devin = Devin::new(
                engine,
                r#"
permission()
first = receive()
second = receive()
record('cancel', [first, second])
stop('cancelled')
"#,
            );
            let session = devin.session().await;
            let mut turn = devin.turn(&session, "Wait").await;
            let ProviderEvent::TurnStarted { native_turn_id } = next(&mut turn).await else {
                panic!("{engine:?}: started");
            };
            assert!(matches!(
                next(&mut turn).await,
                ProviderEvent::ApprovalRequested { .. }
            ));
            devin
                .adapter
                .interrupt(&session, &native_turn_id)
                .await
                .unwrap();
            let rest = collect(&mut turn).await;
            assert_eq!(
                rest.last().unwrap().as_ref().unwrap(),
                &ProviderEvent::Interrupted,
                "{engine:?}"
            );
            assert_eq!(
                devin.read("cancel"),
                json!([
                    {"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"invented-session"}},
                    {"jsonrpc":"2.0","id":"permission-1","result":{"outcome":{"outcome":"cancelled"}}}
                ]),
                "{engine:?}"
            );
        }
    }

    /// Steering a Devin turn stays refused on both engines (Prompting Time's rule), with the
    /// turn going on untouched.
    #[tokio::test]
    async fn steering_a_devin_turn_is_refused() {
        for engine in ENGINES {
            let devin = Devin::new(engine, "barrier('steer')\ntext('UNTOUCHED')\nstop()");
            let session = devin.session().await;
            let mut turn = devin.turn(&session, "Go").await;
            let ProviderEvent::TurnStarted { native_turn_id } = next(&mut turn).await else {
                panic!("{engine:?}: started");
            };
            wait_for(devin.path("steer.ready")).await;
            assert!(
                matches!(
                    devin
                        .adapter
                        .steer(&session, &native_turn_id, "Also this")
                        .await,
                    Err(ProviderError::NotDispatched { .. })
                ),
                "{engine:?}"
            );
            devin.write("steer.release", "");
            let events = ok(&collect(&mut turn).await);
            assert_eq!(text(&events), "UNTOUCHED", "{engine:?}");
            assert_eq!(events.last(), Some(&ProviderEvent::TurnCompleted));
            assert_eq!(devin.lines("prompts"), [json!("Go")], "{engine:?}");
        }
    }

    #[tokio::test]
    async fn a_session_devin_no_longer_has_fails_the_turn_and_manual_thinking_is_refused() {
        for engine in ENGINES {
            let devin = Devin::new(engine, "stop()");
            let session = devin
                .resume_on(devin.adapter.as_ref(), "invented-session")
                .await
                .unwrap();
            let manual = TurnRequest::new("x").with_thinking(
                ThinkingDecision::resolve(
                    ThinkingPreference::Manual {
                        level: "high".into(),
                    },
                    "x",
                )
                .unwrap(),
            );
            assert!(
                matches!(
                    devin.adapter.start_turn(&session, manual).await,
                    Err(ProviderError::NotDispatched { .. })
                ),
                "{engine:?}"
            );
            assert!(!devin.path("argvs").exists(), "{engine:?}");
            devin.write("missing", "");
            let error = devin
                .adapter
                .start_turn(&session, TurnRequest::new("x"))
                .await
                .unwrap_err();
            assert_eq!(
                error,
                ProviderError::Protocol {
                    category: "devin-native-session-missing-start-new-conversation".into()
                },
                "{engine:?}"
            );
            assert_eq!(
                error.dispatch_certainty(),
                DispatchCertainty::MayHaveDispatched
            );
            assert!(devin.lines("prompts").is_empty());
            // An id Devin never names is refused before anything runs.
            assert!(
                devin
                    .resume_on(devin.adapter.as_ref(), "not a session")
                    .await
                    .is_err()
            );
        }
    }

    /// A chat's first turn refused before its message leaves no Devin running, on both engines:
    /// eevee stops the `devin acp` that created the session, which the native adapter already has.
    #[tokio::test]
    async fn a_refused_first_turn_leaves_no_devin_running() {
        for engine in ENGINES {
            let devin = Devin::new(engine, "stop()");
            let session = devin.session().await;
            let manual = TurnRequest::new("x").with_thinking(
                ThinkingDecision::resolve(
                    ThinkingPreference::Manual {
                        level: "high".into(),
                    },
                    "x",
                )
                .unwrap(),
            );
            assert!(devin.adapter.start_turn(&session, manual).await.is_err());
            wait_gone(devin.read("pid").as_u64().unwrap(), engine).await;
            let mut turn = devin.turn(&session, "Go").await;
            collect(&mut turn).await;
            assert_eq!(devin.lines("prompts"), [json!("Go")], "{engine:?}");
        }
    }

    /// How a turn ends reads alike on both engines: Devin's stop reasons, a turn that completes
    /// with a request unanswered, and a Devin that exits during the turn.
    #[tokio::test]
    async fn a_turn_s_end_reads_alike_on_both_engines() {
        let cases: [(&str, Result<ProviderEvent, ProviderError>); 5] = [
            ("stop('cancelled')", Ok(ProviderEvent::Interrupted)),
            (
                "stop('max_tokens')",
                Err(ProviderError::Protocol {
                    category: "devin-stop-max-tokens".into(),
                }),
            ),
            (
                "stop('refusal')",
                Err(ProviderError::Protocol {
                    category: "devin-stop-refusal".into(),
                }),
            ),
            (
                "permission()\nstop()",
                Err(ProviderError::Protocol {
                    category: "devin-result-with-pending-control".into(),
                }),
            ),
            ("sys.exit(1)", Err(ProviderError::ProcessExited)),
        ];
        // A Devin that exits reads as its stream closed or its process exited, whichever the
        // native adapter sees first.
        let exited = |end: Option<&Result<ProviderEvent, ProviderError>>| {
            matches!(
                end,
                Some(Err(
                    ProviderError::ProcessExited | ProviderError::StreamClosed
                ))
            )
        };
        for engine in ENGINES {
            for (body, end) in &cases {
                let devin = Devin::new(engine, body);
                let session = devin.session().await;
                let mut turn = devin.turn(&session, "Go").await;
                let events = collect(&mut turn).await;
                if *body == "sys.exit(1)" {
                    assert!(exited(events.last()), "{engine:?}: {events:?}");
                } else {
                    assert_eq!(events.last(), Some(end), "{engine:?} {body}: {events:?}");
                }
                assert_eq!(
                    events
                        .iter()
                        .filter(|event| event.as_ref().map_or(true, ProviderEvent::is_terminal))
                        .count(),
                    1,
                    "{engine:?} {body}: {events:?}"
                );
            }
        }
    }

    /// A stop kills a Devin that ignores its turn's end at once, rather than after the 10 s each
    /// adapter gives Devin to honor an interrupt, and the next turn loads the session again.
    /// Devin's end is timed by a lock it holds until it exits, not by the stop's return, since
    /// eevee's stop goes on to read the process table, which a loaded machine slows.
    #[tokio::test]
    async fn stopping_a_turn_kills_devin_and_the_next_turn_loads_the_session() {
        for engine in ENGINES {
            let devin = Devin::new(
                engine,
                r#"
import fcntl
alive = open(root / 'alive', 'w')
fcntl.flock(alive, fcntl.LOCK_EX)
record('alive.ready', True)
time.sleep(120)
"#,
            );
            let session = devin.session().await;
            let mut turn = devin.turn(&session, "first").await;
            assert!(matches!(
                next(&mut turn).await,
                ProviderEvent::TurnStarted { .. }
            ));
            wait_for(devin.path("alive.ready")).await;
            let pid = devin.read("pid").as_u64().unwrap();
            let alive = fs::File::open(devin.path("alive")).unwrap();
            let since = std::time::Instant::now();
            let ended = tokio::task::spawn_blocking(move || alive.lock().map(|()| since.elapsed()));
            turn.shutdown().await.unwrap();
            let ended = ended.await.unwrap().unwrap();
            assert!(ended < Duration::from_secs(10), "{engine:?}: {ended:?}");
            wait_gone(pid, engine).await;
            drop(turn);

            write_stand_in(devin.directory.path(), "stop()");
            let mut turn = devin.turn(&session, "second").await;
            assert_eq!(
                ok(&collect(&mut turn).await).last(),
                Some(&ProviderEvent::TurnCompleted),
                "{engine:?}"
            );
            assert_eq!(devin.read("load")["sessionId"], session.native_id);
            assert_eq!(
                devin.lines("prompts"),
                [json!("first"), json!("second")],
                "{engine:?}"
            );
        }
    }

    /// A turn's Devin is gone once the turn has ended, on both engines: one `devin acp` per
    /// turn, none left between turns.
    #[tokio::test]
    async fn no_devin_runs_between_turns() {
        for engine in ENGINES {
            let devin = Devin::new(engine, "stop()\ntime.sleep(120)");
            let session = devin.session().await;
            let mut turn = devin.turn(&session, "Go").await;
            collect(&mut turn).await;
            wait_gone(devin.read("pid").as_u64().unwrap(), engine).await;
        }
    }

    /// eevee's start waits as long as the native adapter's (60 s, `devin.rs`'s SETUP_TIMEOUT),
    /// opening the session included; past it the start fails as the native adapter's does, its
    /// Devin killed, no message sent, and the next turn starts. The limit is shortened here.
    #[tokio::test]
    async fn a_start_devin_never_answers_fails_after_its_limit() {
        // Long enough for the stand-in to start twice (its `--version`, then `acp`) and hold the
        // load on a loaded Mac.
        const LIMIT: Duration = Duration::from_secs(10);
        let devin = Devin::new(Engine::Eevee, "stop()");
        let quick = EeveeAdapter::devin(devin.path("devin"), None, devin.path("transcripts"))
            .with_start_timeout(LIMIT);
        let session = devin.resume_on(&quick, "invented-session").await.unwrap();
        devin.write("hold-load", "");
        let began = std::time::Instant::now();
        let error = quick
            .start_turn(&session, TurnRequest::new("first"))
            .await
            .unwrap_err();
        let waited = began.elapsed();
        assert_eq!(
            error,
            ProviderError::Protocol {
                category: "devin-setup-timeout".into()
            }
        );
        assert!(
            (LIMIT..LIMIT + Duration::from_secs(10)).contains(&waited),
            "{waited:?}"
        );
        assert!(devin.path("load.ready").exists());
        // eevee can't stop a session it is still opening: the Devin it opened is stopped once
        // it answers the load, before any message.
        fs::remove_file(devin.path("hold-load")).unwrap();
        devin.write("load.release", "");
        wait_gone(devin.read("pid").as_u64().unwrap(), Engine::Eevee).await;
        assert!(devin.lines("prompts").is_empty());
        let mut turn = quick
            .start_turn(&session, TurnRequest::new("second"))
            .await
            .unwrap();
        collect(&mut turn).await;
        assert_eq!(devin.lines("prompts"), [json!("second")]);
    }

    /// A start cancelled, or stopped by the adapter's shutdown, while Devin loads the session
    /// sends no message, on both engines, and stops its Devin; a turn started after the
    /// cancelled one runs.
    #[tokio::test]
    async fn a_start_stopped_before_the_message_sends_none() {
        for engine in ENGINES {
            for shutdown in [false, true] {
                let devin = Devin::new(engine, "stop()");
                let session = devin
                    .resume_on(devin.adapter.as_ref(), "invented-session")
                    .await
                    .unwrap();
                devin.write("hold-load", "");
                let adapter = Arc::clone(&devin.adapter);
                let starting = tokio::spawn({
                    let session = session.clone();
                    async move {
                        adapter
                            .start_turn(&session, TurnRequest::new("first"))
                            .await
                    }
                });
                wait_for(devin.path("load.ready")).await;
                let pid = devin.read("pid").as_u64().unwrap();
                if shutdown {
                    devin.adapter.shutdown().await.unwrap();
                    assert!(starting.await.unwrap().is_err(), "{engine:?}");
                } else {
                    starting.abort();
                    let _ = starting.await;
                }
                // The native adapter kills Devin at once; eevee, which can't stop a session it
                // is still opening, once Devin answers the load.
                if engine == Engine::Native {
                    wait_gone(pid, engine).await;
                }
                devin.write("load.release", "");
                wait_gone(pid, engine).await;
                if shutdown {
                    assert!(devin.lines("prompts").is_empty(), "{engine:?}");
                    continue;
                }
                fs::remove_file(devin.path("hold-load")).unwrap();
                let mut turn = devin.turn(&session, "second").await;
                collect(&mut turn).await;
                assert_eq!(devin.lines("prompts"), [json!("second")], "{engine:?}");
            }
        }
    }

    /// Review Focus 1: a chat started on one engine resumes the same Devin session on the other.
    #[tokio::test]
    async fn devin_session_resumes_across_engines_and_restarts() {
        for first in ENGINES {
            for second in ENGINES {
                let devin =
                    Devin::new(first, "text(prompt['params']['prompt'][0]['text'])\nstop()");
                let session = devin.session().await;
                let mut turn = devin.turn(&session, "Remember").await;
                assert_eq!(text(&ok(&collect(&mut turn).await)), "Remember");

                // The app restarts on `second`: a new adapter resumes the stored id.
                let restarted = adapter(second, devin.directory.path(), None);
                let resumed = devin
                    .resume_on(restarted.as_ref(), &session.native_id)
                    .await
                    .unwrap();
                assert_eq!(resumed, session, "{first:?} then {second:?}");
                let mut turn = restarted
                    .start_turn(&resumed, TurnRequest::new("Recall"))
                    .await
                    .unwrap();
                assert_eq!(
                    text(&ok(&collect(&mut turn).await)),
                    "Recall",
                    "{first:?} then {second:?}"
                );
                assert_eq!(devin.read("load")["sessionId"], session.native_id);
                assert_eq!(devin.read("prompt")["sessionId"], session.native_id);
            }
        }
    }

    fn submit(conversation: ConversationId, content: &str) -> SubmitRequest {
        SubmitRequest {
            context_budget: None,
            thinking: None,
            command_id: uuid::Uuid::now_v7().to_string(),
            conversation_id: conversation,
            content: content.into(),
            provider_override: None,
        }
    }

    #[tokio::test]
    async fn the_app_routes_to_a_configured_default_devin_and_stores_its_runs() {
        for engine in ENGINES {
            let devin = Devin::new(engine, "text('STORED')\nstop()");
            let store = Store::open(&devin.path("app.sqlite")).await.unwrap();
            let app = PromptingTime::new(
                store.clone(),
                Router::with_default_provider(Some(ProviderId::Devin)),
                WorkspaceManager::new(devin.path("work")),
                vec![Arc::clone(&devin.adapter)],
                MAX_CONCURRENT_ROOT_RUNS,
            )
            .unwrap();
            let conversation = app
                .create_conversation(ConversationRequest::projectless("Invented Devin chat"))
                .await
                .unwrap();
            let submission = app
                .submit(SubmitRequest {
                    conversation_id: conversation.id,
                    ..submit(conversation.id, "Say STORED")
                })
                .await
                .unwrap();
            assert_eq!(submission.decision.provider, ProviderId::Devin);
            assert_eq!(submission.decision.reason, RoutingReason::ConfiguredDefault);
            let run = timeout(Duration::from_secs(10), submission.handle.wait())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                run.status,
                RunStatus::Completed,
                "{engine:?}: {:?}",
                store.load_run(run.primary_run_id).await
            );
            let native = store
                .load_provider_session(conversation.id, ProviderId::Devin)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(native.native_id, "invented-session");
            app.shutdown().await.unwrap();
        }
    }

    /// Review Focus 1, in the app: the engine changes between app runs (config.json is read at
    /// start), and the chat's next turn resumes its stored Devin session.
    #[tokio::test]
    async fn switching_engines_between_app_runs_resumes_the_chats_devin_session() {
        for first in ENGINES {
            for second in ENGINES {
                let devin =
                    Devin::new(first, "text(prompt['params']['prompt'][0]['text'])\nstop()");
                let database = devin.path("app.sqlite");
                let app = |engine: Engine, store: Store| {
                    PromptingTime::new(
                        store,
                        Router::default(),
                        WorkspaceManager::new(devin.path("work")),
                        vec![adapter(engine, devin.directory.path(), None)],
                        MAX_CONCURRENT_ROOT_RUNS,
                    )
                    .unwrap()
                };
                let store = Store::open(&database).await.unwrap();
                let running = app(first, store.clone());
                let conversation = running
                    .create_conversation(ConversationRequest::projectless("Switch"))
                    .await
                    .unwrap();
                let mut request = submit(conversation.id, "Remember");
                request.provider_override = Some(ProviderId::Devin);
                let submission = running.submit(request).await.unwrap();
                let outcome = timeout(Duration::from_secs(10), submission.handle.wait())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(outcome.status, RunStatus::Completed);
                let native = store
                    .load_provider_session(conversation.id, ProviderId::Devin)
                    .await
                    .unwrap()
                    .unwrap();
                running.shutdown().await.unwrap();
                drop(running);
                drop(store);

                let store = Store::open(&database).await.unwrap();
                let running = app(second, store.clone());
                assert_eq!(running.reconcile_startup().await.unwrap(), 0);
                let mut request = submit(conversation.id, "INVENTED-RECALL");
                request.provider_override = Some(ProviderId::Devin);
                let submission = running.submit(request).await.unwrap();
                let outcome = timeout(Duration::from_secs(10), submission.handle.wait())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    outcome.status,
                    RunStatus::Completed,
                    "{first:?} then {second:?}"
                );
                assert_eq!(
                    store
                        .load_provider_session(conversation.id, ProviderId::Devin)
                        .await
                        .unwrap()
                        .unwrap(),
                    native
                );
                assert_eq!(devin.read("load")["sessionId"], native.native_id);
                let timeline = running
                    .load_timeline_snapshot(conversation.id, None, 80)
                    .await
                    .unwrap();
                assert!(
                    timeline
                        .events
                        .items
                        .iter()
                        .any(|record| record.event.content.contains("INVENTED-RECALL")),
                    "{first:?} then {second:?}"
                );
                running.shutdown().await.unwrap();
            }
        }
    }

    /// Review Focus 2, in the app: a Devin turn that failed after its message is never sent
    /// again, to Devin or to a fallback provider; one refused before it falls back.
    #[tokio::test]
    async fn a_devin_turn_that_failed_after_dispatch_is_never_retried() {
        for engine in ENGINES {
            for (missing, dispatched) in [(false, true), (true, false)] {
                let devin = Devin::new(engine, "sys.exit(1)");
                let mut request = submit(ConversationId::new(), "Go");
                if missing {
                    // Refused before Devin starts: Devin's effort is part of its model.
                    request.thinking = Some(ThinkingPreference::Manual {
                        level: "high".into(),
                    });
                }
                let codex = Arc::new(super::FakeAdapter::new(super::Script::Approval));
                let store = Store::open_in_memory().await.unwrap();
                let app = PromptingTime::new(
                    store.clone(),
                    Router::with_default_provider(Some(ProviderId::Devin)),
                    WorkspaceManager::new(devin.path("work")),
                    vec![Arc::clone(&devin.adapter), codex.clone()],
                    MAX_CONCURRENT_ROOT_RUNS,
                )
                .unwrap();
                let conversation = app
                    .create_conversation(ConversationRequest::projectless("Dispatch"))
                    .await
                    .unwrap();
                let outcome = timeout(
                    Duration::from_secs(20),
                    app.submit(SubmitRequest {
                        conversation_id: conversation.id,
                        ..request
                    })
                    .await
                    .unwrap()
                    .handle
                    .wait(),
                )
                .await
                .unwrap()
                .unwrap();
                let run = store.load_run(outcome.primary_run_id).await.unwrap();
                if dispatched {
                    assert_eq!(outcome.status, RunStatus::Failed, "{engine:?}");
                    assert!(outcome.fallback_run_id.is_none(), "{engine:?}");
                    assert_eq!(
                        run.dispatch_certainty,
                        Some(DispatchCertainty::MayHaveDispatched)
                    );
                    assert_eq!(devin.lines("prompts").len(), 1, "{engine:?}");
                    assert_eq!(codex.turns(), 0, "{engine:?}");
                } else {
                    assert!(outcome.fallback_run_id.is_some(), "{engine:?}: {outcome:?}");
                    assert!(devin.lines("prompts").is_empty(), "{engine:?}");
                    assert_eq!(codex.turns(), 1, "{engine:?}");
                }
                app.shutdown().await.unwrap();
            }
        }
    }

    /// One tiny prompt through the installed, signed-in `devin` on each engine; deletes its
    /// sessions afterwards. `PROMPTING_TIME_LIVE_DEVIN_MODEL` picks the model, else Devin's
    /// default.
    #[tokio::test]
    #[ignore = "requires PROMPTING_TIME_LIVE_DEVIN=1 and a signed-in devin"]
    async fn live_devin_turn_in_an_empty_temporary_folder() {
        if std::env::var("PROMPTING_TIME_LIVE_DEVIN").as_deref() != Ok("1") {
            return;
        }
        for engine in ENGINES {
            let directory = tempfile::tempdir().unwrap();
            let model = std::env::var("PROMPTING_TIME_LIVE_DEVIN_MODEL").ok();
            let adapter: Arc<dyn ProviderAdapter> = match engine {
                Engine::Native => Arc::new(DevinAdapter::new("devin".into(), model)),
                Engine::Eevee => Arc::new(EeveeAdapter::devin(
                    "devin".into(),
                    model,
                    directory.path().join("transcripts"),
                )),
            };
            assert!(matches!(
                adapter.health().await.unwrap(),
                ProviderHealth::Healthy { .. }
            ));
            let work = directory.path().join("work");
            fs::create_dir(&work).unwrap();
            let session = adapter
                .start_session(StartSession {
                    context_budget: ContextBudget::default(),
                    conversation_id: ConversationId::new(),
                    working_directory: work.clone(),
                    remote: None,
                })
                .await
                .unwrap();
            let mut last = None;
            let mut text = String::new();
            for _ in 0..2 {
                let mut turn = adapter
                    .start_turn(
                        &session,
                        TurnRequest::new(
                            "Reply with exactly the word PONG and nothing else. Use no tools.",
                        ),
                    )
                    .await
                    .unwrap();
                eprintln!("{engine:?} thinking: {:?}", turn.thinking());
                while let Some(event) = timeout(Duration::from_secs(180), turn.recv())
                    .await
                    .unwrap()
                {
                    let event = event.unwrap();
                    if let ProviderEvent::AssistantMessageDelta { content, .. } = &event {
                        text.push_str(content);
                    }
                    last = Some(event);
                }
                turn.shutdown().await.unwrap();
            }
            let removed = std::process::Command::new("devin")
                .args(["rm", &session.native_id, "--force"])
                .current_dir(&work)
                .env_remove("ACP_BACKEND")
                .status()
                .unwrap();
            assert!(removed.success());
            assert_eq!(last, Some(ProviderEvent::TurnCompleted), "{engine:?}");
            assert!(text.contains("PONG"), "{engine:?}: {text}");
        }
    }
}

/// Every Codex contract on both engines: Prompting Time's own app-server adapter (`codex.rs`) and
/// eevee's shared app-server (`providers/eevee.rs`), against one stand-in
/// (`tests/fixtures/codex_stand_in.py`). Where both engines must show the same, a test runs the
/// turn on each and compares what the runtime got. The tests above this module pin the native
/// adapter's own protocol layer (request ids, capacities, buffering), which eevee's
/// `session_codex.rs` pins for eevee.
mod codex_engines {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use prompting_time_core::context_budget::ContextBudget;
    use prompting_time_core::context_compaction::CompactionPhase;
    use prompting_time_core::domain::{ConversationId, MutationState};
    use prompting_time_core::providers::codex::CodexAdapter;
    use prompting_time_core::providers::eevee::EeveeAdapter;
    use prompting_time_core::providers::{
        ApprovalRequestDetails, ApprovalResponse, DispatchCertainty, NativeChildEvent,
        ProviderAdapter, ProviderCapability, ProviderError, ProviderErrorCategory, ProviderEvent,
        ProviderHealth, ProviderId, ProviderSession, ProviderTurn, ResumeSession, StartSession,
        TurnRequest,
    };
    use prompting_time_core::thinking::{ThinkingDecision, ThinkingPreference};
    use serde_json::{Value, json};
    use tempfile::TempDir;
    use tokio::time::timeout;

    use super::executable;

    const STAND_IN: &str = include_str!("fixtures/codex_stand_in.py");

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Engine {
        Native,
        Eevee,
    }

    const ENGINES: [Engine; 2] = [Engine::Native, Engine::Eevee];

    /// A stand-in `codex` in a folder of its own, its adapter, and a workspace beside it.
    struct Codex {
        directory: TempDir,
        adapter: Arc<dyn ProviderAdapter>,
        conversation: ConversationId,
    }

    impl Codex {
        async fn new(engine: Engine) -> Self {
            Self::with(engine, |_| {}).await
        }

        /// With `prepare` writing the stand-in's files before it starts.
        async fn with(engine: Engine, prepare: impl FnOnce(&Path)) -> Self {
            let directory = tempfile::tempdir().unwrap();
            fs::create_dir(directory.path().join("work")).unwrap();
            let binary = directory.path().join("codex");
            executable(&binary, STAND_IN);
            prepare(directory.path());
            let adapter = adapter(engine, directory.path()).await;
            Self {
                directory,
                adapter,
                conversation: ConversationId::new(),
            }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.directory.path().join(name)
        }

        /// Every message the stand-in read.
        fn log(&self) -> Vec<Value> {
            fs::read_to_string(self.path("log.jsonl"))
                .unwrap_or_default()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }

        /// The params of each request `method` the stand-in read.
        fn sent(&self, method: &str) -> Vec<Value> {
            self.log()
                .into_iter()
                .filter(|message| message["method"] == method)
                .map(|message| message["params"].clone())
                .collect()
        }

        /// The answers the adapter sent to the stand-in's requests, by their ids.
        fn answers(&self) -> Vec<Value> {
            self.log()
                .into_iter()
                .filter(|message| message.get("method").is_none())
                .collect()
        }

        fn start_request(&self, budget: ContextBudget) -> StartSession {
            StartSession {
                context_budget: budget,
                conversation_id: self.conversation,
                working_directory: self.path("work"),
                remote: None,
            }
        }

        async fn session(&self) -> ProviderSession {
            self.adapter
                .start_session(self.start_request(ContextBudget::provider_default()))
                .await
                .unwrap()
        }

        async fn resume_on(
            &self,
            adapter: &dyn ProviderAdapter,
            native_id: &str,
        ) -> Result<ProviderSession, ProviderError> {
            adapter
                .resume_session(
                    native_id,
                    ResumeSession {
                        context_budget: ContextBudget::provider_default(),
                        conversation_id: self.conversation,
                        working_directory: self.path("work"),
                        remote: None,
                    },
                )
                .await
        }

        async fn turn(&self, session: &ProviderSession, prompt: &str) -> ProviderTurn {
            self.adapter
                .start_turn(session, auto(prompt))
                .await
                .unwrap()
        }

        fn pid(&self) -> u32 {
            fs::read_to_string(self.path("pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap()
        }
    }

    async fn adapter(engine: Engine, folder: &Path) -> Arc<dyn ProviderAdapter> {
        let binary = folder.join("codex");
        match engine {
            Engine::Native => Arc::new(CodexAdapter::connect(binary).await.unwrap()),
            Engine::Eevee => Arc::new(
                EeveeAdapter::codex(
                    binary,
                    None,
                    folder.join("transcripts"),
                    Duration::from_secs(10),
                )
                .await
                .unwrap(),
            ),
        }
    }

    /// A turn of `prompt` whose effort Auto picks.
    fn auto(prompt: &str) -> TurnRequest {
        TurnRequest::new(prompt)
            .with_thinking(ThinkingDecision::resolve(ThinkingPreference::Auto, prompt).unwrap())
    }

    async fn next(turn: &mut ProviderTurn) -> ProviderEvent {
        timeout(Duration::from_secs(10), turn.recv())
            .await
            .expect("bounded event wait")
            .expect("event")
            .expect("no error")
    }

    /// The turn's events through its end, then its owner shut down.
    async fn collect(turn: &mut ProviderTurn) -> Vec<Result<ProviderEvent, ProviderError>> {
        let mut events = Vec::new();
        while let Some(value) = timeout(Duration::from_secs(10), turn.recv()).await.unwrap() {
            let end = value.as_ref().map_or(true, ProviderEvent::is_terminal);
            events.push(value);
            if end {
                break;
            }
        }
        turn.shutdown().await.unwrap();
        events
    }

    /// The session as the runtime answers its sub-agent's requests.
    fn child(session: &ProviderSession) -> ProviderSession {
        ProviderSession {
            native_id: "thread-1-child".into(),
            ..session.clone()
        }
    }

    /// The events until the first `wanted` one, which is last.
    async fn until(
        turn: &mut ProviderTurn,
        wanted: impl Fn(&ProviderEvent) -> bool,
    ) -> Vec<ProviderEvent> {
        let mut events = Vec::new();
        loop {
            let event = next(turn).await;
            let found = wanted(&event);
            events.push(event);
            if found {
                return events;
            }
        }
    }

    fn gone(pid: u32) -> bool {
        !std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    async fn wait_for(path: PathBuf) {
        timeout(Duration::from_secs(10), async {
            while !path.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }

    /// The same turn on each engine: what the runtime got, and the stand-in's folder.
    async fn on_both<F, Fut>(run: F) -> Vec<Vec<Result<ProviderEvent, ProviderError>>>
    where
        F: Fn(Codex) -> Fut,
        Fut: std::future::Future<Output = Vec<Result<ProviderEvent, ProviderError>>>,
    {
        let mut all = Vec::new();
        for engine in ENGINES {
            all.push(run(Codex::new(engine).await).await);
        }
        all
    }

    fn same(all: &[Vec<Result<ProviderEvent, ProviderError>>]) {
        assert_eq!(all[0], all[1], "native, then eevee");
    }

    #[tokio::test]
    async fn health_and_capabilities_are_the_app_servers() {
        for engine in ENGINES {
            let codex = Codex::new(engine).await;
            assert!(
                matches!(
                    codex.adapter.health().await.unwrap(),
                    ProviderHealth::Healthy { .. }
                ),
                "{engine:?}"
            );
            let capabilities = codex.adapter.capabilities();
            for capability in [
                ProviderCapability::Streaming,
                ProviderCapability::Steering,
                ProviderCapability::DeferredApproval,
                ProviderCapability::Interruption,
                ProviderCapability::Resume,
                ProviderCapability::ChildAgents,
            ] {
                assert!(
                    capabilities.supports(capability),
                    "{engine:?}: {capability:?}"
                );
            }
            assert_eq!(codex.adapter.id(), ProviderId::Codex);
        }
    }

    #[tokio::test]
    async fn sessions_open_threads_with_the_native_policy_and_resume_them() {
        for engine in ENGINES {
            let codex = Codex::new(engine).await;
            let session = codex.session().await;
            assert_eq!(session.provider, ProviderId::Codex);
            assert_eq!(session.native_id, "thread-1", "{engine:?}");
            assert_eq!(
                session.native_group_id.as_deref(),
                Some("session-thread-1"),
                "{engine:?}"
            );
            let cwd = codex.path("work").display().to_string();
            let started = codex.sent("thread/start");
            assert_eq!(started.len(), 1);
            assert_eq!(started[0]["cwd"], cwd.as_str(), "{engine:?}");
            assert_eq!(started[0]["approvalPolicy"], "on-request");
            assert_eq!(started[0]["sandbox"], "workspace-write");
            assert_eq!(started[0].get("config"), None, "{engine:?}");

            let resumed = codex
                .resume_on(codex.adapter.as_ref(), "thread-9")
                .await
                .unwrap();
            assert_eq!(resumed.native_id, "thread-9");
            assert_eq!(resumed.native_group_id.as_deref(), Some("session-thread-9"));
            let resume = codex.sent("thread/resume");
            assert_eq!(resume.len(), 1);
            assert_eq!(resume[0]["threadId"], "thread-9");
            assert_eq!(resume[0]["cwd"], cwd.as_str());
            assert_eq!(resume[0]["approvalPolicy"], "on-request");
            assert_eq!(resume[0]["sandbox"], "workspace-write");
            assert!(
                codex
                    .resume_on(codex.adapter.as_ref(), "missing-thread")
                    .await
                    .is_err()
            );
            // One app-server for every chat.
            assert_eq!(
                fs::read_to_string(codex.path("argvs"))
                    .unwrap()
                    .lines()
                    .count(),
                1,
                "{engine:?}"
            );
            codex.adapter.shutdown().await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_turn_streams_its_items_alike_and_reports_its_thinking() {
        let all = on_both(|codex| async move {
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "Look around.").await;
            let thinking = turn.thinking().cloned().unwrap();
            assert_eq!(thinking.model, "stand-in-model");
            assert_eq!(
                thinking.supported_efforts,
                ["low", "medium", "high", "xhigh", "ultra"]
            );
            assert_eq!(thinking.configured_effort.as_deref(), Some("high"));
            let events = collect(&mut turn).await;
            let start = codex.sent("turn/start");
            assert_eq!(start[0]["effort"], "high");
            assert_eq!(start[0]["threadId"], "thread-1");
            assert_eq!(
                start[0]["input"],
                json!([{"type": "text", "text": "Look around."}])
            );
            events
        })
        .await;
        same(&all);
        let events = &all[0];
        assert_eq!(
            events[0],
            Ok(ProviderEvent::TurnStarted {
                native_turn_id: "turn-1".into()
            })
        );
        assert_eq!(events.last(), Some(&Ok(ProviderEvent::TurnCompleted)));
        assert!(events.iter().any(|event| matches!(
            event,
            Ok(ProviderEvent::NativeItemActivity {
                native_item_id,
                mutation: MutationState::Observed,
                ..
            }) if native_item_id == "edit-2"
        )));
        let commands = events
            .iter()
            .filter(|event| matches!(event, Ok(ProviderEvent::NativeItemActivity { native_item_id, .. }) if native_item_id == "cmd-1"))
            .count();
        assert_eq!(commands, 2);
    }

    #[tokio::test]
    async fn approvals_go_by_codexs_ids_and_take_accept_or_decline() {
        for (prompt, id, response) in [
            ("approve", "string:approval-1", ApprovalResponse::Approved),
            ("approve number", "number:7", ApprovalResponse::Denied),
            (
                "approve string-seven",
                "string:7",
                ApprovalResponse::Approved,
            ),
        ] {
            let all = on_both(|codex| {
                let response = response.clone();
                async move {
                    let session = codex.session().await;
                    let mut turn = codex.turn(&session, prompt).await;
                    let mut events: Vec<_> =
                        until(&mut turn, |event| event.control_request_id().is_some())
                            .await
                            .into_iter()
                            .map(Ok)
                            .collect();
                    codex
                        .adapter
                        .respond(&session, id, response.clone())
                        .await
                        .unwrap();
                    // Answered once: a second answer is refused.
                    assert!(
                        codex
                            .adapter
                            .respond(&session, id, ApprovalResponse::Approved)
                            .await
                            .is_err()
                    );
                    events.extend(collect(&mut turn).await);
                    let decision = if response == ApprovalResponse::Approved {
                        "accept"
                    } else {
                        "decline"
                    };
                    let answers = codex.answers();
                    assert_eq!(answers.len(), 1, "{prompt}: {answers:?}");
                    assert_eq!(answers[0]["result"], json!({"decision": decision}));
                    events
                }
            })
            .await;
            same(&all);
            assert!(all[0].iter().any(|event| matches!(
                event,
                Ok(ProviderEvent::ApprovalRequested { request_id, operation, scope, details: Some(ApprovalRequestDetails::CommandExecution { .. }) })
                    if request_id == id && operation == "command execution" && scope == "Write a file."
            )), "{prompt}: {:?}", all[0]);
        }
    }

    #[tokio::test]
    async fn a_file_approval_names_its_paths_but_not_the_patch() {
        let all = on_both(|codex| async move {
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "file").await;
            let mut events: Vec<_> = until(&mut turn, |event| event.control_request_id().is_some())
                .await
                .into_iter()
                .map(Ok)
                .collect();
            codex
                .adapter
                .respond(&session, "string:file-1", ApprovalResponse::Approved)
                .await
                .unwrap();
            events.extend(collect(&mut turn).await);
            events
        })
        .await;
        same(&all);
        let approval = all[0]
            .iter()
            .find_map(|event| match event {
                Ok(ProviderEvent::ApprovalRequested { details, .. }) => details.clone(),
                _ => None,
            })
            .unwrap();
        let ApprovalRequestDetails::FileChange { changes, .. } = &approval else {
            panic!("{approval:?}");
        };
        assert_eq!(changes[0].path, "/invented/work/notes.md");
        assert!(!serde_json::to_string(&approval).unwrap().contains("SECRET"));
    }

    #[tokio::test]
    async fn a_permission_request_is_granted_exactly_what_it_asked_or_nothing() {
        for (response, granted) in [
            (
                ApprovalResponse::Approved,
                json!({"permissions": {"network": {"enabled": true}}, "scope": "turn"}),
            ),
            (
                ApprovalResponse::Denied,
                json!({"permissions": {}, "scope": "turn"}),
            ),
        ] {
            let all = on_both(|codex| {
                let response = response.clone();
                let granted = granted.clone();
                async move {
                    let session = codex.session().await;
                    let mut turn = codex.turn(&session, "permissions").await;
                    let mut events: Vec<_> =
                        until(&mut turn, |event| event.control_request_id().is_some())
                            .await
                            .into_iter()
                            .map(Ok)
                            .collect();
                    codex
                        .adapter
                        .respond(&session, "string:permissions-1", response)
                        .await
                        .unwrap();
                    events.extend(collect(&mut turn).await);
                    assert_eq!(codex.answers()[0]["result"], granted);
                    events
                }
            })
            .await;
            same(&all);
        }
    }

    #[tokio::test]
    async fn questions_show_as_codex_asks_them_and_take_answers_by_id() {
        let all = on_both(|codex| async move {
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "question").await;
            let mut events: Vec<_> = until(&mut turn, |event| event.control_request_id().is_some())
                .await
                .into_iter()
                .map(Ok)
                .collect();
            // Every question's answer, by its id.
            assert!(
                codex
                    .adapter
                    .respond(
                        &session,
                        "string:question-1",
                        ApprovalResponse::Answers(BTreeMap::from([(
                            "color".into(),
                            vec!["Red".into()]
                        )]))
                    )
                    .await
                    .is_err()
            );
            codex
                .adapter
                .respond(
                    &session,
                    "string:question-1",
                    ApprovalResponse::Answers(BTreeMap::from([
                        ("color".into(), vec!["Red".into()]),
                        ("name".into(), vec!["Ada".into()]),
                    ])),
                )
                .await
                .unwrap();
            events.extend(collect(&mut turn).await);
            assert_eq!(
                codex.answers()[0]["result"],
                json!({"answers": {"color": {"answers": ["Red"]}, "name": {"answers": ["Ada"]}}})
            );
            events
        })
        .await;
        same(&all);
        let Some(Ok(ProviderEvent::UserInputRequested {
            questions,
            auto_resolution_ms,
            ..
        })) = all[0]
            .iter()
            .find(|event| matches!(event, Ok(ProviderEvent::UserInputRequested { .. })))
        else {
            panic!("{:?}", all[0]);
        };
        assert_eq!(*auto_resolution_ms, Some(60000));
        assert_eq!(questions[0].header, "Color");
        assert_eq!(
            questions[0].options.as_ref().unwrap()[1].description,
            "Cool."
        );
        assert!(questions[0].is_other);
        assert!(questions[1].is_secret);
    }

    #[tokio::test]
    async fn a_steer_goes_into_the_running_turn_it_names() {
        let all = on_both(|codex| async move {
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "hold").await;
            let mut events: Vec<_> = until(&mut turn, |event| {
                matches!(event, ProviderEvent::AssistantMessageDelta { .. })
            })
            .await
            .into_iter()
            .map(Ok)
            .collect();
            // A steer naming another turn is refused, and the turn goes on.
            assert!(
                codex
                    .adapter
                    .steer(&session, "turn-9", "elsewhere")
                    .await
                    .is_err()
            );
            codex
                .adapter
                .steer(&session, "turn-1", "and more")
                .await
                .unwrap();
            events.extend(collect(&mut turn).await);
            let steers = codex.sent("turn/steer");
            let ours = steers.last().unwrap();
            assert_eq!(ours["threadId"], "thread-1");
            assert_eq!(ours["expectedTurnId"], "turn-1");
            assert_eq!(ours["input"], json!([{"type": "text", "text": "and more"}]));
            events
        })
        .await;
        same(&all);
        assert!(all[0].contains(&Ok(ProviderEvent::AssistantMessageDelta {
            native_item_id: "msg-steered".into(),
            content: "steered: and more".into()
        })));
        assert_eq!(all[0].last(), Some(&Ok(ProviderEvent::TurnCompleted)));
    }

    #[tokio::test]
    async fn an_interrupt_names_the_turn_and_ends_it_interrupted() {
        let all = on_both(|codex| async move {
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "hold").await;
            let mut events: Vec<_> = until(&mut turn, |event| {
                matches!(event, ProviderEvent::AssistantMessageDelta { .. })
            })
            .await
            .into_iter()
            .map(Ok)
            .collect();
            codex.adapter.interrupt(&session, "turn-1").await.unwrap();
            events.extend(collect(&mut turn).await);
            let interrupts = codex.sent("turn/interrupt");
            assert_eq!(
                interrupts,
                [json!({"threadId": "thread-1", "turnId": "turn-1"})]
            );
            events
        })
        .await;
        same(&all);
        assert_eq!(all[0].last(), Some(&Ok(ProviderEvent::Interrupted)));
    }

    #[tokio::test]
    async fn an_interrupt_rejects_the_turns_waiting_requests() {
        for engine in ENGINES {
            let codex = Codex::new(engine).await;
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "hold approval").await;
            until(&mut turn, |event| event.control_request_id().is_some()).await;
            codex.adapter.interrupt(&session, "turn-1").await.unwrap();
            let events = collect(&mut turn).await;
            assert_eq!(
                events.last(),
                Some(&Ok(ProviderEvent::Interrupted)),
                "{engine:?}"
            );
            assert!(
                codex
                    .adapter
                    .respond(
                        &session,
                        "string:approval-hold-1",
                        ApprovalResponse::Approved
                    )
                    .await
                    .is_err()
            );
            timeout(Duration::from_secs(5), async {
                while codex.answers().is_empty() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            let answers = codex.answers();
            assert_eq!(answers.len(), 1, "{engine:?}: {answers:?}");
            assert_eq!(answers[0]["id"], "approval-hold-1");
            assert!(answers[0].get("error").is_some(), "{engine:?}: {answers:?}");
        }
    }

    #[tokio::test]
    async fn a_turns_end_rejects_its_waiting_requests() {
        for engine in ENGINES {
            let codex = Codex::new(engine).await;
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "early end").await;
            let events = collect(&mut turn).await;
            assert_eq!(
                events.last(),
                Some(&Ok(ProviderEvent::TurnCompleted)),
                "{engine:?}"
            );
            assert!(
                codex
                    .adapter
                    .respond(
                        &session,
                        "string:approval-early-1",
                        ApprovalResponse::Approved
                    )
                    .await
                    .is_err()
            );
            timeout(Duration::from_secs(5), async {
                while codex.answers().is_empty() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            let answers = codex.answers();
            assert_eq!(
                answers[0]["error"]["message"], "Turn completed before a response",
                "{engine:?}: {answers:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_failed_turn_fails_and_may_have_dispatched() {
        let all = on_both(|codex| async move {
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "fail").await;
            collect(&mut turn).await
        })
        .await;
        same(&all);
        let Some(Err(error)) = all[0].last() else {
            panic!("{:?}", all[0]);
        };
        assert_eq!(
            error,
            &ProviderError::Protocol {
                category: "turn-failed".into()
            }
        );
        assert_eq!(
            error.dispatch_certainty(),
            DispatchCertainty::MayHaveDispatched
        );
    }

    #[tokio::test]
    async fn an_unknown_notification_is_passed_on_by_its_method_alone() {
        let all = on_both(|codex| async move {
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "unknown").await;
            collect(&mut turn).await
        })
        .await;
        same(&all);
        assert!(all[0].contains(&Ok(ProviderEvent::Unrecognized {
            method: "invented/notification".into()
        })));
        assert!(all[0].contains(&Ok(ProviderEvent::Unrecognized {
            method: "error".into()
        })));
        assert!(!format!("{:?}", all[0]).contains("MUST-NOT-RETAIN"));
    }

    /// A Codex newer than eevee was tested on runs, as natively, with nothing more shown: eevee's
    /// own note of it isn't Codex's.
    #[tokio::test]
    async fn a_newer_codex_shows_the_same_turn() {
        let mut all = Vec::new();
        for engine in ENGINES {
            let codex = Codex::with(engine, |folder| {
                fs::write(folder.join("version"), "codex-cli 0.199.0").unwrap();
                fs::write(folder.join("user-agent"), "codex-cli/0.199.0").unwrap();
            })
            .await;
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "Hello").await;
            all.push(collect(&mut turn).await);
        }
        same(&all);
    }

    #[tokio::test]
    async fn a_compaction_keeps_its_codex_identity() {
        let all = on_both(|codex| async move {
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "compact").await;
            collect(&mut turn).await
        })
        .await;
        same(&all);
        let phases: Vec<_> = all[0]
            .iter()
            .filter_map(|event| match event {
                Ok(ProviderEvent::Compaction { observation }) => Some(observation.phase.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            phases,
            [
                CompactionPhase::Started,
                CompactionPhase::Completed {
                    boundary_id: json!(["turn-1", "compact-1"]).to_string()
                }
            ]
        );
    }

    #[tokio::test]
    async fn sub_agents_and_their_approvals_are_reported_as_theirs() {
        let all = on_both(|codex| async move {
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "children").await;
            let mut events: Vec<_> = until(&mut turn, |event| event.control_request_id().is_some())
                .await
                .into_iter()
                .map(Ok)
                .collect();
            // As the runtime answers a sub-agent's request: as the sub-agent's thread.
            assert!(
                codex
                    .adapter
                    .respond(
                        &session,
                        "string:child-approval-1",
                        ApprovalResponse::Approved
                    )
                    .await
                    .is_err()
            );
            codex
                .adapter
                .respond(
                    &child(&session),
                    "string:child-approval-1",
                    ApprovalResponse::Approved,
                )
                .await
                .unwrap();
            events.extend(collect(&mut turn).await);
            events
        })
        .await;
        for (engine, events) in ENGINES.iter().zip(&all) {
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    Ok(ProviderEvent::NativeChild {
                        owner,
                        event: NativeChildEvent::ApprovalRequested { request_id, .. }
                    }) if owner.native_thread_id == "thread-1-child"
                        && owner.native_turn_id == "turn-thread-1-child"
                        && request_id == "string:child-approval-1"
                )),
                "{engine:?}: {events:?}"
            );
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    Ok(ProviderEvent::NativeItemActivity { native_item_id, native_agent_id: Some(agent), .. })
                        if native_item_id == "child-cmd" && agent == "thread-1-child"
                )),
                "{engine:?}: {events:?}"
            );
        }
        same(&all);
    }

    #[tokio::test]
    async fn a_sub_agent_still_running_when_its_turn_ends_is_interrupted() {
        for engine in ENGINES {
            let codex = Codex::new(engine).await;
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "children linger").await;
            until(&mut turn, |event| event.control_request_id().is_some()).await;
            // As the runtime answers a sub-agent's request: as the sub-agent's thread.
            assert!(
                codex
                    .adapter
                    .respond(
                        &session,
                        "string:child-approval-1",
                        ApprovalResponse::Approved
                    )
                    .await
                    .is_err()
            );
            codex
                .adapter
                .respond(
                    &child(&session),
                    "string:child-approval-1",
                    ApprovalResponse::Approved,
                )
                .await
                .unwrap();
            let events = collect(&mut turn).await;
            assert_eq!(
                events.last(),
                Some(&Ok(ProviderEvent::TurnCompleted)),
                "{engine:?}"
            );
            timeout(Duration::from_secs(10), async {
                while !codex.sent("turn/interrupt").contains(
                    &json!({"threadId": "thread-1-child", "turnId": "turn-thread-1-child"}),
                ) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{engine:?}: the sub-agent wasn't interrupted"));
        }
    }

    #[tokio::test]
    async fn interrupting_the_root_rejects_its_sub_agents_requests_and_interrupts_them() {
        for engine in ENGINES {
            let codex = Codex::new(engine).await;
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "children").await;
            until(&mut turn, |event| event.control_request_id().is_some()).await;
            codex.adapter.interrupt(&session, "turn-1").await.unwrap();
            let events = collect(&mut turn).await;
            assert_eq!(
                events.last(),
                Some(&Ok(ProviderEvent::Interrupted)),
                "{engine:?}"
            );
            assert!(
                codex
                    .adapter
                    .respond(
                        &child(&session),
                        "string:child-approval-1",
                        ApprovalResponse::Approved
                    )
                    .await
                    .is_err()
            );
            timeout(Duration::from_secs(10), async {
                while !codex.sent("turn/interrupt").contains(
                    &json!({"threadId": "thread-1-child", "turnId": "turn-thread-1-child"}),
                ) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{engine:?}: the sub-agent wasn't interrupted"));
            let answers = codex.answers();
            assert!(
                answers
                    .iter()
                    .any(|answer| answer["id"] == "child-approval-1"
                        && answer.get("error").is_some()),
                "{engine:?}: {answers:?}"
            );
        }
    }

    #[tokio::test]
    async fn an_earlier_turns_late_end_ends_nothing() {
        let all = on_both(|codex| async move {
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "stale").await;
            collect(&mut turn).await
        })
        .await;
        same(&all);
        assert!(all[0].contains(&Ok(ProviderEvent::AssistantMessageDelta {
            native_item_id: "msg-1".into(),
            content: "lo.".into()
        })));
        assert_eq!(all[0].last(), Some(&Ok(ProviderEvent::TurnCompleted)));
    }

    #[tokio::test]
    async fn two_interrupts_of_one_turn_share_its_end() {
        for engine in ENGINES {
            let codex = Codex::new(engine).await;
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "hold").await;
            until(&mut turn, |event| {
                matches!(event, ProviderEvent::AssistantMessageDelta { .. })
            })
            .await;
            let (one, two) = tokio::join!(
                codex.adapter.interrupt(&session, "turn-1"),
                codex.adapter.interrupt(&session, "turn-1")
            );
            assert_eq!((one, two), (Ok(()), Ok(())), "{engine:?}");
            assert_eq!(
                collect(&mut turn).await.last(),
                Some(&Ok(ProviderEvent::Interrupted))
            );
            assert_eq!(codex.sent("turn/interrupt").len(), 1, "{engine:?}");
        }
    }

    #[tokio::test]
    async fn effort_and_thinking_are_picked_from_the_model_list() {
        for engine in ENGINES {
            let codex = Codex::new(engine).await;
            let session = codex.session().await;
            let manual = |level: &str| {
                TurnRequest::new("Hello").with_thinking(
                    ThinkingDecision::resolve(
                        ThinkingPreference::Manual {
                            level: level.into(),
                        },
                        "Hello",
                    )
                    .unwrap(),
                )
            };
            let mut turn = codex
                .adapter
                .start_turn(&session, manual("ultra"))
                .await
                .unwrap();
            assert_eq!(
                turn.thinking().unwrap().configured_effort.as_deref(),
                Some("ultra")
            );
            collect(&mut turn).await;
            // Provider default: the model's default, or the effort Codex's config names.
            let default = TurnRequest::new("Hello");
            let mut turn = codex
                .adapter
                .start_turn(&session, default.clone())
                .await
                .unwrap();
            assert_eq!(
                turn.thinking().unwrap().configured_effort.as_deref(),
                Some("medium"),
                "{engine:?}"
            );
            collect(&mut turn).await;
            fs::write(codex.path("effort"), "xhigh").unwrap();
            let mut turn = codex.adapter.start_turn(&session, default).await.unwrap();
            collect(&mut turn).await;
            let efforts: Vec<_> = codex
                .sent("turn/start")
                .iter()
                .map(|start| start["effort"].clone())
                .collect();
            assert_eq!(
                efforts,
                [json!("ultra"), json!("medium"), json!("xhigh")],
                "{engine:?}"
            );
            // An effort the model doesn't list is refused before the prompt.
            let error = codex
                .adapter
                .start_turn(&session, manual("max"))
                .await
                .unwrap_err();
            assert_eq!(
                error,
                ProviderError::NotDispatched {
                    category: ProviderErrorCategory::UnsupportedThinking
                },
                "{engine:?}"
            );
            assert_eq!(codex.sent("turn/start").len(), 3);
            let reads = codex.sent("config/read");
            assert_eq!(reads.len(), 2, "{engine:?}");
            assert_eq!(
                reads[0],
                json!({"cwd": codex.path("work").display().to_string(), "includeLayers": false})
            );
        }
    }

    #[tokio::test]
    async fn a_context_budget_is_refused_where_codex_isnt_known_to_take_it() {
        for engine in ENGINES {
            let codex = Codex::new(engine).await;
            let budget = ContextBudget::Tokens { tokens: 200_000 };
            assert_eq!(
                codex
                    .adapter
                    .start_session(codex.start_request(budget))
                    .await
                    .unwrap_err(),
                ProviderError::NotDispatched {
                    category: ProviderErrorCategory::UnsupportedContextBudget
                },
                "{engine:?}"
            );
            let session = codex.session().await;
            let error = codex
                .adapter
                .start_turn(&session, auto("Hello").with_context_budget(budget))
                .await
                .unwrap_err();
            assert_eq!(
                error,
                ProviderError::NotDispatched {
                    category: ProviderErrorCategory::UnsupportedContextBudget
                },
                "{engine:?}"
            );
            assert!(codex.sent("turn/start").is_empty());
        }
    }

    /// Review Focus 4: two chats on the one app-server; interrupting one leaves the other's turn
    /// running, and the other then ends as it would have.
    #[tokio::test]
    async fn two_chats_share_the_app_server_and_an_interrupt_touches_one() {
        for engine in ENGINES {
            let codex = Codex::new(engine).await;
            let first = codex.session().await;
            let second = codex.session().await;
            let mut one = codex.turn(&first, "hold").await;
            let mut two = codex.turn(&second, "hold").await;
            let started = |events: &[ProviderEvent]| match &events[0] {
                ProviderEvent::TurnStarted { native_turn_id } => native_turn_id.clone(),
                other => panic!("{other:?}"),
            };
            let one_id = started(
                &until(&mut one, |event| {
                    matches!(event, ProviderEvent::AssistantMessageDelta { .. })
                })
                .await,
            );
            let two_id = started(
                &until(&mut two, |event| {
                    matches!(event, ProviderEvent::AssistantMessageDelta { .. })
                })
                .await,
            );
            codex.adapter.interrupt(&first, &one_id).await.unwrap();
            assert_eq!(
                collect(&mut one).await.last(),
                Some(&Ok(ProviderEvent::Interrupted)),
                "{engine:?}"
            );
            codex
                .adapter
                .steer(&second, &two_id, "still here")
                .await
                .unwrap();
            let events = collect(&mut two).await;
            assert!(events.contains(&Ok(ProviderEvent::AssistantMessageDelta {
                native_item_id: "msg-steered".into(),
                content: "steered: still here".into()
            })));
            assert_eq!(
                events.last(),
                Some(&Ok(ProviderEvent::TurnCompleted)),
                "{engine:?}"
            );
            assert_eq!(
                fs::read_to_string(codex.path("argvs"))
                    .unwrap()
                    .lines()
                    .count(),
                1,
                "{engine:?}: one app-server"
            );
            assert_eq!(
                codex.sent("turn/interrupt"),
                [json!({"threadId": "thread-1", "turnId": one_id})],
                "{engine:?}"
            );
        }
    }

    /// Review Focus 2: a turn whose app-server exits after it had the message may have been
    /// dispatched, so the runtime never sends it again; a refusal before the prompt wasn't.
    #[tokio::test]
    async fn an_app_server_that_exits_mid_turn_may_have_had_the_turn() {
        for engine in ENGINES {
            let codex = Codex::new(engine).await;
            let session = codex.session().await;
            let pid = codex.pid();
            let mut turn = codex.turn(&session, "crash").await;
            let mut events = Vec::new();
            while let Some(value) = timeout(Duration::from_secs(10), turn.recv()).await.unwrap() {
                let end = value.as_ref().map_or(true, ProviderEvent::is_terminal);
                events.push(value);
                if end {
                    break;
                }
            }
            let _ = turn.shutdown().await;
            let Some(Err(error)) = events.last() else {
                panic!("{engine:?}: {events:?}");
            };
            assert_eq!(
                error.dispatch_certainty(),
                DispatchCertainty::MayHaveDispatched,
                "{engine:?}: {error:?}"
            );
            timeout(Duration::from_secs(10), async {
                while codex.adapter.health().await.unwrap()
                    != (ProviderHealth::Unavailable {
                        category: "codex-app-server-exited".into(),
                    })
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{engine:?}: still healthy"));
            timeout(Duration::from_secs(10), async {
                while !gone(pid) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{engine:?}: the app-server still runs"));
            assert!(
                codex
                    .adapter
                    .start_turn(&session, auto("again"))
                    .await
                    .is_err()
            );
        }
    }

    /// A start dropped before Codex named its turn still interrupts the turn once named, and
    /// never sends it again.
    #[tokio::test]
    async fn a_dropped_start_interrupts_its_turn_once_codex_names_it() {
        for engine in ENGINES {
            let codex = Codex::new(engine).await;
            let session = codex.session().await;
            let start = codex.adapter.start_turn(&session, auto("late hold"));
            let ready = codex.path("late.ready");
            let dropped = tokio::select! {
                _ = start => false,
                () = wait_for(ready) => true,
            };
            assert!(dropped, "{engine:?}");
            fs::write(codex.path("late.release"), "").unwrap();
            timeout(Duration::from_secs(10), async {
                while codex.sent("turn/interrupt").is_empty() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{engine:?}: the turn wasn't interrupted"));
            assert_eq!(codex.sent("turn/start").len(), 1, "{engine:?}");
            // The chat's next turn runs once Codex has ended the interrupted one, which the native
            // adapter learns after the interrupt is sent: until then it refuses the start unsent.
            fs::remove_file(codex.path("late.ready")).unwrap();
            let mut turn = timeout(Duration::from_secs(10), async {
                loop {
                    match codex.adapter.start_turn(&session, auto("Hello")).await {
                        Err(ProviderError::NotDispatched { .. }) => {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        started => break started.unwrap(),
                    }
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{engine:?}: the next turn never started"));
            assert_eq!(
                collect(&mut turn).await.last(),
                Some(&Ok(ProviderEvent::TurnCompleted)),
                "{engine:?}"
            );
        }
    }

    /// Review Focus 1: a chat started on one engine goes on, on the other, in the same thread.
    #[tokio::test]
    async fn an_engine_switch_mid_conversation_resumes_the_same_thread() {
        for (first, second) in [
            (Engine::Native, Engine::Eevee),
            (Engine::Eevee, Engine::Native),
        ] {
            let codex = Codex::new(first).await;
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "Hello").await;
            collect(&mut turn).await;
            codex.adapter.shutdown().await.unwrap();
            let other = adapter(second, codex.directory.path()).await;
            let resumed = codex
                .resume_on(other.as_ref(), &session.native_id)
                .await
                .unwrap();
            assert_eq!(resumed, session, "{first:?} then {second:?}");
            let mut turn = other.start_turn(&resumed, auto("Again")).await.unwrap();
            assert_eq!(
                collect(&mut turn).await.last(),
                Some(&Ok(ProviderEvent::TurnCompleted))
            );
            let starts = codex.sent("turn/start");
            assert_eq!(starts.len(), 2);
            assert!(
                starts
                    .iter()
                    .all(|start| start["threadId"] == session.native_id.as_str())
            );
            assert_eq!(
                codex.sent("thread/resume")[0]["threadId"],
                session.native_id.as_str()
            );
            other.shutdown().await.unwrap();
        }
    }

    #[tokio::test]
    async fn shutdown_stops_the_app_server() {
        for engine in ENGINES {
            let codex = Codex::new(engine).await;
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "hold").await;
            until(&mut turn, |event| {
                matches!(event, ProviderEvent::AssistantMessageDelta { .. })
            })
            .await;
            let pid = codex.pid();
            codex.adapter.shutdown().await.unwrap();
            timeout(Duration::from_secs(10), async {
                while !gone(pid) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{engine:?}: the app-server still runs"));
            assert!(timeout(Duration::from_secs(10), turn.recv()).await.is_ok());
        }
    }
}
