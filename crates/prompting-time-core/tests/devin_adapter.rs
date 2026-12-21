//! The Devin adapter against an invented `devin acp` stand-in speaking ACP over the real owned
//! transport. Fixtures contain only invented data.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use prompting_time_core::context_budget::ContextBudget;
use prompting_time_core::domain::{ConversationId, MutationState};
use prompting_time_core::providers::devin::DevinAdapter;
use prompting_time_core::providers::{
    ApprovalRequestDetails, ApprovalResponse, FileChangeApprovalDetail, FileChangeKind,
    ProviderAdapter, ProviderError, ProviderEvent, ProviderHealth, ProviderSession, ProviderTurn,
    ResumeSession, StartSession, TurnRequest,
};
use prompting_time_core::runtime::MAX_CONCURRENT_ROOT_RUNS;
use prompting_time_core::thinking::{ThinkingDecision, ThinkingPreference};
use prompting_time_core::tool_operation::ToolOperationStatus;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::time::timeout;

struct Fixture {
    directory: TempDir,
    adapter: DevinAdapter,
    conversation: ConversationId,
}

impl Fixture {
    fn new(body: &str, model: Option<&str>) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("devin-fixture");
        fs::write(&binary, format!("{PRELUDE}\n{body}\n")).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            adapter: DevinAdapter::new(binary, model.map(str::to_owned)),
            directory,
            conversation: ConversationId::new(),
        }
    }

    async fn session(&self) -> ProviderSession {
        self.adapter
            .start_session(StartSession {
                context_budget: ContextBudget::default(),
                conversation_id: self.conversation,
                working_directory: self.directory.path().to_path_buf(),
            })
            .await
            .unwrap()
    }

    fn read(&self, name: &str) -> Value {
        serde_json::from_slice(&fs::read(self.directory.path().join(name)).unwrap()).unwrap()
    }
}

const PRELUDE: &str = r#"#!/usr/bin/env python3
import json, os, pathlib, sys, time
root = pathlib.Path(__file__).parent
def emit(value):
    print(json.dumps(value), flush=True)
def receive():
    return json.loads(sys.stdin.readline())
def record(name, value):
    (root / name).write_text(json.dumps(value))
def update(session_update, **fields):
    emit({'jsonrpc':'2.0','method':'session/update','params':{'sessionId':'invented-session','update':dict(sessionUpdate=session_update, **fields)}})
def text(value):
    update('agent_message_chunk', content={'type':'text','text':value})
def stop(reason='end_turn'):
    emit({'jsonrpc':'2.0','id':prompt['id'],'result':{'stopReason':reason}})
def permission(rid='permission-1', tool='tool-1'):
    emit({'jsonrpc':'2.0','id':rid,'method':'session/request_permission','params':{'sessionId':'invented-session',
        'toolCall':{'toolCallId':tool,'_meta':{'cognition.ai/editableCommand':'touch invented','cognition.ai/permissionRule':'Exec(touch)'}},
        'options':[{'optionId':'allow_once','kind':'allow_once'},{'optionId':'allow_always','kind':'allow_always'},{'optionId':'reject_once','kind':'reject_once'}]}})
if '--version' in sys.argv:
    print('devin 3000.11.234 (invented)')
    sys.exit(0)
# Like Devin started from Devin Desktop's terminals, which set ACP_BACKEND: no login.
if 'auth' in sys.argv:
    signed_in = 'Not logged in' if 'ACP_BACKEND' in os.environ else 'Logged in (via Devin).'
    print((root / 'auth').read_text() if (root / 'auth').exists() else signed_in)
    sys.exit(0)
if 'ACP_BACKEND' in os.environ:
    sys.exit(1)
calls = json.loads((root / 'calls').read_text()) if (root / 'calls').exists() else []
calls.append(sys.argv[1:])
record('calls', calls)
initialize = receive()
assert initialize['method'] == 'initialize'
emit({'jsonrpc':'2.0','method':'_cognition.ai/output','params':{'message':'MUST-NOT-RETAIN'}})
emit({'jsonrpc':'2.0','id':initialize['id'],'result':{'protocolVersion':1,'agentCapabilities':{'loadSession':True}}})
request = receive()
if request['method'] == 'session/new':
    record('new', request['params'])
    emit({'jsonrpc':'2.0','id':request['id'],'result':{'sessionId':'invented-session'}})
    sys.stdin.read()
    sys.exit(0)
assert request['method'] == 'session/load'
record('load', request['params'])
if (root / 'missing').exists():
    emit({'jsonrpc':'2.0','id':request['id'],'error':{'code':-32002,'message':'session not found'}})
    sys.stdin.read()
    sys.exit(0)
update('user_message_chunk', content={'type':'text','text':'REPLAYED-USER'})
text('REPLAYED-ANSWER')
emit({'jsonrpc':'2.0','id':request['id'],'result':{'configOptions':[{'id':'model','currentValue':'invented-model'},{'id':'thought_level','currentValue':'high'}]}})
prompt = receive()
assert prompt['method'] == 'session/prompt'
record('prompt', prompt['params'])
"#;

async fn collect(turn: &mut ProviderTurn) -> Vec<Result<ProviderEvent, ProviderError>> {
    let mut events = Vec::new();
    while let Some(value) = timeout(Duration::from_secs(5), turn.recv()).await.unwrap() {
        events.push(value);
    }
    turn.shutdown().await.unwrap();
    events
}

async fn next(turn: &mut ProviderTurn) -> ProviderEvent {
    timeout(Duration::from_secs(5), turn.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn health_reads_the_version_and_the_sign_in() {
    let fixture = Fixture::new("", None);
    assert_eq!(
        fixture.adapter.health().await.unwrap(),
        ProviderHealth::Healthy {
            version: "3000.11.234".into()
        }
    );
    fs::write(fixture.directory.path().join("auth"), "Not logged in").unwrap();
    assert_eq!(
        fixture.adapter.health().await.unwrap(),
        ProviderHealth::Unavailable {
            category: "devin-login-required-run-devin-auth-login".into()
        }
    );
}

/// Devin Desktop's terminals set ACP_BACKEND, with which the CLI reports no login, so the adapter
/// removes it. A test can't safely set a variable in its own process while other tests run, so this
/// one runs itself again with ACP_BACKEND set.
#[tokio::test]
async fn devin_runs_without_the_acp_backend_variable_of_devin_desktops_terminals() {
    if std::env::var_os("ACP_BACKEND").is_none() {
        let run = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "devin_runs_without_the_acp_backend_variable_of_devin_desktops_terminals",
            ])
            .env("ACP_BACKEND", "windsurf")
            .output()
            .await
            .unwrap();
        assert!(
            run.status.success(),
            "the run with ACP_BACKEND set failed:\n{}",
            String::from_utf8_lossy(&run.stdout)
        );
        return;
    }
    let fixture = Fixture::new("stop()", None);
    assert!(matches!(
        fixture.adapter.health().await.unwrap(),
        ProviderHealth::Healthy { .. }
    ));
    let session = fixture.session().await;
    let mut turn = fixture
        .adapter
        .start_turn(&session, TurnRequest::new("Say hello"))
        .await
        .unwrap();
    let events = collect(&mut turn).await;
    assert_eq!(events.last(), Some(&Ok(ProviderEvent::TurnCompleted)));
}

#[tokio::test]
async fn a_session_is_created_kept_and_loaded_with_the_configured_model_and_text_streams() {
    let fixture = Fixture::new(
        r#"
text('Hello ')
text('there')
update('agent_thought_chunk', content={'type':'text','text':'PRIVATE-THOUGHT'})
update('usage_update', used=1, size=2)
stop()
"#,
        Some("invented-fast"),
    );
    let session = fixture.session().await;
    assert_eq!(session.native_id, "invented-session");
    let new = fixture.read("new");
    let cwd = fixture.directory.path().canonicalize().unwrap();
    assert_eq!(new["cwd"], json!(cwd));
    assert_eq!(new["_meta"]["cognition.ai/persistOnCreate"], true);
    let mut turn = fixture
        .adapter
        .start_turn(&session, TurnRequest::new("Say hello"))
        .await
        .unwrap();
    let thinking = turn.thinking().unwrap();
    assert_eq!(thinking.model, "invented-model");
    assert_eq!(thinking.configured_effort.as_deref(), Some("high"));
    let events: Vec<ProviderEvent> = collect(&mut turn)
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect();
    assert!(matches!(&events[0], ProviderEvent::TurnStarted { .. }));
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::AssistantMessageDelta { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    // The history session/load replays and Devin's thoughts never reach the timeline.
    assert_eq!(text, "Hello there");
    assert_eq!(events.last(), Some(&ProviderEvent::TurnCompleted));
    assert_eq!(
        fixture.read("prompt")["prompt"],
        json!([{"type":"text","text":"Say hello"}])
    );
    assert_eq!(fixture.read("load")["sessionId"], "invented-session");
    assert_eq!(
        fixture.read("calls"),
        json!([
            ["acp", "--model", "invented-fast"],
            ["acp", "--model", "invented-fast"]
        ])
    );
}

#[tokio::test]
async fn tool_calls_and_an_approved_permission_reach_the_timeline() {
    let fixture = Fixture::new(
        r#"
update('tool_call', toolCallId='tool-1', title='Ran touch', kind='execute', rawInput={'command':'touch invented'})
permission()
reply = receive()
record('reply', reply)
update('tool_call_update', toolCallId='tool-1', status='completed', content=[{'type':'content','content':{'type':'text','text':'done'}}])
text('Finished')
stop()
"#,
        None,
    );
    let session = fixture.session().await;
    let mut turn = fixture
        .adapter
        .start_turn(&session, TurnRequest::new("Touch a file"))
        .await
        .unwrap();
    assert!(matches!(
        next(&mut turn).await,
        ProviderEvent::TurnStarted { .. }
    ));
    let ProviderEvent::NativeItemActivity {
        native_item_id,
        operation: Some(operation),
        ..
    } = next(&mut turn).await
    else {
        panic!("tool call");
    };
    assert_eq!(native_item_id, "tool-1");
    assert_eq!(operation.status, ToolOperationStatus::Running);
    let ProviderEvent::ApprovalRequested {
        request_id,
        operation,
        details,
        ..
    } = next(&mut turn).await
    else {
        panic!("permission");
    };
    assert_eq!(operation, "Exec(touch)");
    assert_eq!(
        details,
        Some(ApprovalRequestDetails::CommandExecution {
            command: Some("touch invented".into()),
            cwd: None
        })
    );
    fixture
        .adapter
        .respond(&session, &request_id, ApprovalResponse::Approved)
        .await
        .unwrap();
    // A second answer to the same request is refused.
    assert!(
        fixture
            .adapter
            .respond(&session, &request_id, ApprovalResponse::Denied)
            .await
            .is_err()
    );
    let ProviderEvent::NativeItemActivity {
        operation: Some(operation),
        mutation,
        ..
    } = next(&mut turn).await
    else {
        panic!("tool update");
    };
    assert_eq!(operation.status, ToolOperationStatus::Succeeded);
    assert_eq!(operation.output.as_deref(), Some("done"));
    assert_eq!(mutation, MutationState::Unknown);
    let rest = collect(&mut turn).await;
    assert_eq!(
        rest.last().unwrap().as_ref().unwrap(),
        &ProviderEvent::TurnCompleted
    );
    assert_eq!(
        fixture.read("reply"),
        json!({"jsonrpc":"2.0","id":"permission-1","result":{"outcome":{"outcome":"selected","optionId":"allow_once"}}})
    );
}

#[tokio::test]
async fn a_delete_permission_shows_a_delete_and_a_move_shows_no_file_change() {
    let fixture = Fixture::new(
        r#"
update('tool_call', toolCallId='tool-1', title='Delete notes', kind='delete', locations=[{'path':'/invented/notes.md'}])
permission('permission-1', 'tool-1')
update('tool_call', toolCallId='tool-2', title='Move notes', kind='move', locations=[{'path':'/invented/notes.md'}])
permission('permission-2', 'tool-2')
time.sleep(60)
"#,
        None,
    );
    let session = fixture.session().await;
    let mut turn = fixture
        .adapter
        .start_turn(&session, TurnRequest::new("Tidy up"))
        .await
        .unwrap();
    let mut details = Vec::new();
    while details.len() < 2 {
        if let ProviderEvent::ApprovalRequested { details: shown, .. } = next(&mut turn).await {
            details.push(shown);
        }
    }
    assert_eq!(
        details,
        [
            Some(ApprovalRequestDetails::FileChange {
                changes: vec![FileChangeApprovalDetail {
                    path: "/invented/notes.md".into(),
                    change: FileChangeKind::Delete,
                }],
                grant_root: None,
                reason: None,
            }),
            None,
        ]
    );
    turn.shutdown().await.unwrap();
}

#[tokio::test]
async fn interrupt_cancels_the_session_and_answers_a_pending_permission_as_cancelled() {
    let fixture = Fixture::new(
        r#"
permission()
first = receive()
second = receive()
record('cancel', [first, second])
stop('cancelled')
"#,
        None,
    );
    let session = fixture.session().await;
    let mut turn = fixture
        .adapter
        .start_turn(&session, TurnRequest::new("Wait"))
        .await
        .unwrap();
    let ProviderEvent::TurnStarted { native_turn_id } = next(&mut turn).await else {
        panic!("started");
    };
    assert!(matches!(
        next(&mut turn).await,
        ProviderEvent::ApprovalRequested { .. }
    ));
    fixture
        .adapter
        .interrupt(&session, &native_turn_id)
        .await
        .unwrap();
    let rest = collect(&mut turn).await;
    assert_eq!(
        rest.last().unwrap().as_ref().unwrap(),
        &ProviderEvent::Interrupted
    );
    assert_eq!(
        fixture.read("cancel"),
        json!([
            {"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"invented-session"}},
            {"jsonrpc":"2.0","id":"permission-1","result":{"outcome":{"outcome":"cancelled"}}}
        ])
    );
}

#[tokio::test]
async fn a_session_devin_no_longer_has_fails_the_turn_and_manual_thinking_is_refused() {
    let fixture = Fixture::new("stop()", None);
    let session = fixture
        .adapter
        .resume_session(
            "invented-session",
            ResumeSession {
                context_budget: ContextBudget::provider_default(),
                conversation_id: fixture.conversation,
                working_directory: fixture.directory.path().to_path_buf(),
            },
        )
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
    assert!(matches!(
        fixture.adapter.start_turn(&session, manual).await,
        Err(ProviderError::NotDispatched { .. })
    ));
    assert!(!fixture.directory.path().join("calls").exists());
    fs::write(fixture.directory.path().join("missing"), "").unwrap();
    let error = fixture
        .adapter
        .start_turn(&session, TurnRequest::new("x"))
        .await
        .unwrap_err();
    assert_eq!(
        error,
        ProviderError::Protocol {
            category: "devin-native-session-missing-start-new-conversation".into()
        }
    );
}

#[tokio::test]
async fn the_app_routes_to_a_configured_default_devin_and_stores_its_runs() {
    use prompting_time_core::app::{ConversationRequest, PromptingTime, SubmitRequest};
    use prompting_time_core::domain::RunStatus;
    use prompting_time_core::providers::ProviderId;
    use prompting_time_core::router::{Router, RoutingReason};
    use prompting_time_core::store::Store;
    use prompting_time_core::workspace::WorkspaceManager;
    use std::sync::Arc;

    let fixture = Fixture::new("text('STORED')\nstop()", None);
    let store = Store::open(&fixture.directory.path().join("app.sqlite"))
        .await
        .unwrap();
    let app = PromptingTime::new(
        store.clone(),
        Router::with_default_provider(Some(ProviderId::Devin)),
        WorkspaceManager::new(fixture.directory.path()),
        vec![Arc::new(fixture.adapter.clone())],
        MAX_CONCURRENT_ROOT_RUNS,
    )
    .unwrap();
    let conversation = app
        .create_conversation(ConversationRequest::projectless("Invented Devin chat"))
        .await
        .unwrap();
    let submission = app
        .submit(SubmitRequest {
            context_budget: None,
            thinking: None,
            command_id: uuid::Uuid::now_v7().to_string(),
            conversation_id: conversation.id,
            content: "Say STORED".into(),
            provider_override: None,
        })
        .await
        .unwrap();
    assert_eq!(submission.decision.provider, ProviderId::Devin);
    assert_eq!(submission.decision.reason, RoutingReason::ConfiguredDefault);
    let run = timeout(Duration::from_secs(10), submission.handle.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.status, RunStatus::Completed);
    let native = store
        .load_provider_session(conversation.id, ProviderId::Devin)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(native.native_id, "invented-session");
    app.shutdown().await.unwrap();
}

/// One tiny prompt through the installed, signed-in `devin`; deletes its session afterwards.
/// `PROMPTING_TIME_LIVE_DEVIN_MODEL` picks the model, else Devin's default.
#[tokio::test]
#[ignore = "requires PROMPTING_TIME_LIVE_DEVIN=1 and a signed-in devin"]
async fn live_devin_turn_in_an_empty_temporary_folder() {
    if std::env::var("PROMPTING_TIME_LIVE_DEVIN").as_deref() != Ok("1") {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let model = std::env::var("PROMPTING_TIME_LIVE_DEVIN_MODEL").ok();
    let adapter = DevinAdapter::new("devin".into(), model);
    assert!(matches!(
        adapter.health().await.unwrap(),
        ProviderHealth::Healthy { .. }
    ));
    let session = adapter
        .start_session(StartSession {
            context_budget: ContextBudget::default(),
            conversation_id: ConversationId::new(),
            working_directory: directory.path().to_path_buf(),
        })
        .await
        .unwrap();
    let mut turn = adapter
        .start_turn(
            &session,
            TurnRequest::new("Reply with exactly the word PONG and nothing else. Use no tools."),
        )
        .await
        .unwrap();
    eprintln!("thinking: {:?}", turn.thinking());
    let mut text = String::new();
    let mut last = None;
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
    let removed = std::process::Command::new("devin")
        .args(["rm", &session.native_id, "--force"])
        .current_dir(directory.path())
        .env_remove("ACP_BACKEND")
        .status()
        .unwrap();
    assert!(removed.success());
    assert_eq!(last, Some(ProviderEvent::TurnCompleted));
    assert!(text.contains("PONG"), "{text}");
}
