use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use prompting_time_core::domain::ConversationId;
use prompting_time_core::providers::{
    ApprovalResponse, ProviderAdapter, ProviderCapabilities, ProviderError, ProviderEvent,
    ProviderHealth, ProviderId, ProviderSession, ProviderTurn, ProviderTurnOwner, ResumeSession,
    StartSession, TurnRequest,
};
use prompting_time_core::router::ProviderCapability;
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
        model: None,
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

// Claude's contracts, on eevee's Session against a stand-in `claude`
// (`tests/fixtures/claude_stand_in.py`).
mod claude {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use prompting_time_core::app::{ConversationRequest, PromptingTime, SubmitRequest};
    use prompting_time_core::context_budget::ContextBudget;
    use prompting_time_core::context_compaction::CompactionPhase;
    use prompting_time_core::context_usage::{ContextTokens, Tokens};
    use prompting_time_core::domain::{ConversationId, MutationState, RunStatus};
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
    use eevee_os::spawn::Spawn;
    use prompting_time_core::spawn::TokioSpawn;

    const STAND_IN: &str = include_str!("fixtures/claude_stand_in.py");

    /// A stand-in `claude` in a folder of its own, with the workspace beside it.
    struct Claude {
        directory: TempDir,
        adapter: Arc<dyn ProviderAdapter>,
        conversation: ConversationId,
    }

    impl Claude {
        fn new(body: &str) -> Self {
            let directory = tempfile::tempdir().unwrap();
            fs::create_dir(directory.path().join("work")).unwrap();
            let binary = directory.path().join("claude");
            executable(&binary, &format!("{STAND_IN}\n{body}\n"));
            let adapter = adapter(directory.path());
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
                    model: None,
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
                        model: None,
                    },
                )
                .await
        }

        async fn turn(&self, session: &ProviderSession, request: TurnRequest) -> ProviderTurn {
            self.adapter.start_turn(session, request).await.unwrap()
        }
    }

    fn adapter(folder: &Path) -> Arc<dyn ProviderAdapter> {
        Arc::new(EeveeAdapter::claude(
            folder.join("claude"),
            None,
            folder.join("transcripts"),
        ))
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
        let claude = Claude::new("assistant([{'type':'text','text':'INVENTED-ANSWER'}])\nresult()");
        let session = claude.session().await;
        let mut turn = claude.turn(&session, TurnRequest::new("Hello?")).await;
        let configuration = turn.thinking().cloned().unwrap();
        assert_eq!(configuration.model, "invented-model");
        assert_eq!(configuration.configured_effort.as_deref(), Some("high"));
        assert_eq!(
            configuration.supported_efforts,
            ["low", "medium", "high", "xhigh", "max"]
        );
        let events = collect(&mut turn).await;
        assert!(events.iter().all(Result::is_ok), "{events:?}");
        let events = ok(&events);
        assert!(
            matches!(events.first(), Some(ProviderEvent::TurnStarted { .. })),
            "{events:?}"
        );
        assert_eq!(events.last(), Some(&ProviderEvent::TurnCompleted));
        assert_eq!(events.iter().filter(|event| event.is_terminal()).count(), 1);
        assert_eq!(text(&events), "INVENTED-ANSWER");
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
            assert!(args.contains(&flag), "{args:?}");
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

    /// Claude starts with its settings off: no settings files, so no hooks or plugins, and no MCP
    /// servers. A context budget adds only its own `--settings`.
    #[tokio::test]
    async fn claude_starts_with_its_settings_off() {
        let budget = ContextBudget::Tokens { tokens: 300_000 };
        let mut started = Vec::new();
        let claude = Claude::new("result()");
        let session = claude.session().await;
        for request in [
            TurnRequest::new("Go"),
            TurnRequest::new("Go").with_context_budget(budget),
        ] {
            let mut turn = claude.turn(&session, request).await;
            collect(&mut turn).await;
            started.push(settings_flags(&claude.read("args")));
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
        assert_eq!(started, [off, budgeted]);
    }

    /// Claude runs with Prompting Time's own environment, less CLAUDECODE, which
    /// a Claude Code terminal sets, and with Prompting Time's entrypoint. A test can't safely set
    /// a variable in its own process while other tests run, so this one runs itself again with
    /// the variables set.
    #[tokio::test]
    async fn claude_runs_with_the_apps_environment_less_claudecode() {
        if std::env::var_os("CLAUDECODE").is_none() {
            let run = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "claude::claude_runs_with_the_apps_environment_less_claudecode",
                ])
                .env("CLAUDECODE", "1")
                .env("INVENTED_VARIABLE", "kept")
                .output_locked()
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
        let claude = Claude::new("result()");
        let session = claude.session().await;
        let mut turn = claude.turn(&session, TurnRequest::new("Go")).await;
        collect(&mut turn).await;
        assert_eq!(
            claude.read("env"),
            json!({"INVENTED_VARIABLE": "kept", "CLAUDECODE": null,
                   "CLAUDE_CODE_ENTRYPOINT": "prompting-time"})
        );
    }

    /// A turn's start waits its limit (30 s in the app) for Claude to initialize, then fails, its
    /// Claude killed; the session's next turn starts. The limit is shortened to 3 s here, which still leaves the stand-in time to start and hold `initialize` on a loaded Mac.
    #[tokio::test]
    async fn a_start_claude_never_answers_fails_after_its_limit() {
        const LIMIT: Duration = Duration::from_secs(3);
        let mut claude = Claude::new("result()");
        let adapter = EeveeAdapter::claude(claude.path("claude"), None, claude.path("transcripts"));
        // A clone of the adapter, sharing its sessions, whose turn start waits `LIMIT`.
        let quick = adapter.clone().with_start_timeout(LIMIT);
        claude.adapter = Arc::new(adapter);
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
            }
        );
        assert!(
            (LIMIT..LIMIT + Duration::from_secs(10)).contains(&waited),
            "{waited:?}"
        );
        assert!(
            claude.path("initialize.ready").exists(),
            "Claude was holding initialize"
        );
        let pid = claude.read("pid").as_u64().unwrap();
        timeout(Duration::from_secs(10), async {
            while !gone(pid) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("Claude still runs"));
        fs::remove_file(claude.path("hold-initialize")).unwrap();
        let mut turn = claude.turn(&session, TurnRequest::new("second")).await;
        collect(&mut turn).await;
        assert_eq!(claude.lines("prompts"), [json!("second")]);
    }

    #[tokio::test]
    async fn claude_approval_carries_its_details_and_the_answer_reaches_claude() {
        for (response, behavior) in [
            (ApprovalResponse::Approved, "allow"),
            (ApprovalResponse::Denied, "deny"),
        ] {
            let claude =
                Claude::new("permission()\nrecord('answer', answer_to('request-1'))\nresult()");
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
                        assert_eq!(operation, "Write");
                        assert_eq!(scope, "invented.txt");
                        let Some(ApprovalRequestDetails::FileChange { changes, .. }) = details
                        else {
                            panic!("no file change detail");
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
            assert_eq!(answer["response"]["behavior"], behavior);
            if behavior == "allow" {
                assert_eq!(
                    answer["response"]["updatedInput"]["file_path"],
                    "invented.txt"
                );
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
        let claude = Claude::new(&QUESTION.replace("MULTI", "False"));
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
            json!({"Which color?": "GREEN"})
        );

        // A multi-select question is declined at once; the chat never sees it.
        let claude = Claude::new(&QUESTION.replace("MULTI", "True"));
        let session = claude.session().await;
        let mut turn = claude.turn(&session, TurnRequest::new("Ask me")).await;
        let events = ok(&collect(&mut turn).await);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, ProviderEvent::UserInputRequested { .. })),
            "{events:?}"
        );
        assert_eq!(events.last(), Some(&ProviderEvent::TurnCompleted));
        assert_eq!(claude.read("answer")["response"]["behavior"], "deny");
    }

    const CONTINUITY: &str = r#"
if any(arg.startswith('--resume=') for arg in sys.argv):
    assistant([{'type':'text','text':(root / 'context').read_text()}])
else:
    (root / 'context').write_text('INVENTED-CONTINUITY')
    assistant([{'type':'text','text':'STORED'}])
result()
"#;

    /// A chat's Claude session resumes after the app restarts.
    #[tokio::test]
    async fn claude_session_resumes_after_a_restart() {
        let claude = Claude::new(CONTINUITY);
        let session = claude.session().await;
        let mut turn = claude.turn(&session, TurnRequest::new("Remember")).await;
        assert_eq!(text(&ok(&collect(&mut turn).await)), "STORED");
        assert!(
            claude.lines("argvs")[0]
                .as_array()
                .unwrap()
                .contains(&json!(format!("--session-id={}", session.native_id)))
        );

        // The app restarts: a new adapter resumes the stored id.
        let restarted = adapter(claude.directory.path());
        let resumed = claude
            .resume_on(restarted.as_ref(), &session.native_id)
            .await
            .unwrap();
        assert_eq!(resumed, session);
        let mut turn = restarted
            .start_turn(&resumed, TurnRequest::new("Recall"))
            .await
            .unwrap();
        assert_eq!(text(&ok(&collect(&mut turn).await)), "INVENTED-CONTINUITY");
        assert!(
            claude
                .read("args")
                .as_array()
                .unwrap()
                .contains(&json!(format!("--resume={}", session.native_id)))
        );
        assert_eq!(claude.read("prompt")["session_id"], session.native_id);
    }

    /// A session resumed after a restart runs the model its `ResumeSession` names, the chat's
    /// choice, rather than the configured one.
    #[tokio::test]
    async fn a_resumed_session_runs_the_chats_model() {
        let claude = Claude::new(CONTINUITY);
        let session = claude.session().await;
        let mut turn = claude.turn(&session, TurnRequest::new("Remember")).await;
        assert_eq!(text(&ok(&collect(&mut turn).await)), "STORED");

        let restarted = adapter(claude.directory.path());
        let resumed = restarted
            .resume_session(
                &session.native_id,
                ResumeSession {
                    context_budget: ContextBudget::provider_default(),
                    conversation_id: claude.conversation,
                    working_directory: claude.path("work"),
                    remote: None,
                    model: Some("opus".into()),
                },
            )
            .await
            .unwrap();
        let mut turn = restarted
            .start_turn(&resumed, TurnRequest::new("Recall"))
            .await
            .unwrap();
        assert_eq!(text(&ok(&collect(&mut turn).await)), "INVENTED-CONTINUITY");
        let args = claude.read("args");
        let args = args.as_array().unwrap();
        assert!(args.contains(&json!(format!("--resume={}", session.native_id))));
        assert!(args.contains(&json!("--model=opus")), "{args:?}");
    }

    /// In the app: after a restart, the chat's next turn resumes its stored Claude session.
    #[tokio::test]
    async fn the_chats_claude_session_resumes_across_app_runs() {
        let claude = Claude::new(CONTINUITY);
        let database = claude.path("app.sqlite");
        let app = |store: Store| {
            PromptingTime::new(
                store,
                Router::default(),
                WorkspaceManager::new(claude.path("work")),
                vec![adapter(claude.directory.path())],
                MAX_CONCURRENT_ROOT_RUNS,
            )
            .unwrap()
        };
        let store = Store::open(&database).await.unwrap();
        let running = app(store.clone());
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
        let running = app(store.clone());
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
            RunStatus::Completed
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
                .contains(&json!(format!("--resume={}", native.native_id)))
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
                .any(|record| record.event.content == "INVENTED-CONTINUITY")
        );
        running.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn claude_interrupt_ends_the_turn_interrupted() {
        let claude = Claude::new("wait_for_interrupt()");
        let session = claude.session().await;
        let mut turn = claude
            .turn(&session, TurnRequest::new("Take it slow"))
            .await;
        let ProviderEvent::TurnStarted { native_turn_id } = next(&mut turn).await.unwrap() else {
            panic!("the turn's first event names it");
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
        assert_eq!(events.last(), Some(&ProviderEvent::Interrupted));
    }

    #[tokio::test]
    async fn claude_effort_claude_caps_is_refused_on_manual_and_reported_on_auto() {
        let claude = Claude::new("result()");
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
            }
        );
        assert!(claude.lines("prompts").is_empty());

        let mut turn = claude
            .turn(&session, thinking(ThinkingPreference::Auto))
            .await;
        assert_eq!(
            turn.thinking().unwrap().configured_effort.as_deref(),
            Some("medium")
        );
        collect(&mut turn).await;
        assert_eq!(claude.lines("prompts").len(), 1);
        // eevee refuses an effort Claude caps before the message, so the bridge asks again with
        // the effort Claude applies.
        assert_eq!(claude.read("effort-env"), json!("medium"));
    }

    #[tokio::test]
    async fn claude_context_budget_runs_only_when_claudes_settings_apply_it() {
        let budget = ContextBudget::Tokens { tokens: 300_000 };
        let claude = Claude::new("result()");
        let session = claude.session().await;
        let mut turn = claude
            .turn(&session, TurnRequest::new("Go").with_context_budget(budget))
            .await;
        collect(&mut turn).await;
        assert_eq!(
            claude.read("compaction-env"),
            json!({"DISABLE_COMPACT":"0","DISABLE_AUTO_COMPACT":"0","CLAUDE_CODE_AUTO_COMPACT_WINDOW":""})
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
            }
        );
        assert_eq!(claude.lines("prompts").len(), 1);
    }

    #[tokio::test]
    async fn claude_compaction_keeps_its_native_session_and_boundary() {
        let claude = Claude::new(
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
            ]
        );
    }

    #[tokio::test]
    async fn claude_sub_agents_and_file_changes_keep_their_native_ids() {
        let claude = Claude::new(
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
        assert!(events.iter().all(Result::is_ok), "{events:?}");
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
            ]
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
        assert_eq!(write, (Some("task-1".to_owned()), MutationState::Observed));
        assert!(events.contains(&ProviderEvent::MutationEvidence {
            mutation: MutationState::Observed
        }));
        assert_eq!(text(&events), "Done.");
        assert_eq!(events.last(), Some(&ProviderEvent::TurnCompleted));
    }

    /// Review Focus 2, at the adapter: what fails after Claude may have the message is
    /// `MayHaveDispatched`; a refusal before it is `NotDispatched`.
    #[tokio::test]
    async fn claude_failures_say_whether_claude_may_have_the_message() {
        let claude = Claude::new("sys.exit(1)");
        let session = claude.session().await;
        let mut turn = claude.turn(&session, TurnRequest::new("Go")).await;
        let events = collect(&mut turn).await;
        let error = events
            .iter()
            .find_map(|event| event.as_ref().err())
            .unwrap_or_else(|| panic!("{events:?}"));
        assert_eq!(
            error.dispatch_certainty(),
            DispatchCertainty::MayHaveDispatched
        );
        assert_eq!(claude.lines("prompts").len(), 1);

        // A session Claude doesn't have fails, saying so, as one that may have run.
        let claude = Claude::new("result()");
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
            }
        );
        assert_eq!(
            error.dispatch_certainty(),
            DispatchCertainty::MayHaveDispatched
        );
    }

    fn gone(pid: u64) -> bool {
        // Signal 0 checks that the process exists; a zombie counts as gone once reaped.
        !std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status_locked()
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
        let claude = Claude::new(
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
        assert!(ended < Duration::from_secs(5), "{ended:?}");
        assert!(gone(pid), "Claude still runs");
        drop(turn);

        executable(&claude.path("claude"), &format!("{STAND_IN}\nresult()\n"));
        let mut turn = claude.turn(&session, TurnRequest::new("second")).await;
        assert_eq!(
            ok(&collect(&mut turn).await).last(),
            Some(&ProviderEvent::TurnCompleted)
        );
        assert!(
            claude
                .read("args")
                .as_array()
                .unwrap()
                .contains(&json!(format!("--resume={}", session.native_id)))
        );
    }

    /// A start cancelled, or stopped by the adapter's shutdown, before Claude has the message
    /// sends it none; the session's next turn opens it again under its id.
    #[tokio::test]
    async fn a_start_stopped_before_the_message_sends_none() {
        for shutdown in [false, true] {
            let claude = Claude::new("result()");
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
                assert!(starting.await.unwrap().is_err());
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
            .unwrap_or_else(|_| panic!("Claude still runs"));
            claude.write("initialize.release", "");
            let Some(mut turn) = next else {
                assert!(claude.lines("prompts").is_empty());
                continue;
            };
            collect(&mut turn).await;
            assert_eq!(claude.lines("prompts"), [json!("second")]);
            assert!(
                claude
                    .read("args")
                    .as_array()
                    .unwrap()
                    .contains(&json!(format!("--session-id={}", session.native_id))),
                "{:?}",
                claude.read("args")
            );
        }
    }

    #[tokio::test]
    async fn a_message_that_contradicts_its_streamed_text_fails_the_turn() {
        let claude = Claude::new(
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
            "{events:?}"
        );
        assert!(!ok(&events).contains(&ProviderEvent::TurnCompleted));
    }

    #[tokio::test]
    async fn a_resume_that_crashes_for_another_reason_isnt_a_missing_session() {
        let claude = Claude::new("result()");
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
            }
        );
        assert_eq!(
            error.dispatch_certainty(),
            DispatchCertainty::MayHaveDispatched
        );
    }

    #[tokio::test]
    async fn health_reads_the_version_and_the_sign_in() {
        let claude = Claude::new("result()");
        assert_eq!(
            claude.adapter.health().await.unwrap(),
            ProviderHealth::Healthy {
                version: "2.1.314".into()
            }
        );
        claude.write("signed-out", "");
        assert_eq!(
            claude.adapter.health().await.unwrap(),
            ProviderHealth::Unavailable {
                category: "claude-login-required-run-claude-auth-login".into()
            }
        );
    }

    /// eevee finds the CLI on PATH, where this machine may have a real one: a configured Claude
    /// that is missing is not installed, rather than whichever is found.
    #[tokio::test]
    async fn health_names_a_missing_claude_not_installed() {
        let directory = tempfile::tempdir().unwrap();
        let adapter = EeveeAdapter::claude(
            directory.path().join("claude"),
            None,
            directory.path().join("transcripts"),
        );
        assert_eq!(
            adapter.health().await.unwrap(),
            ProviderHealth::Unavailable {
                category: "claude-not-installed-or-inspection-failed".into()
            }
        );
    }

    #[tokio::test]
    async fn health_names_a_claude_older_than_eevee_runs() {
        let claude = Claude::new("result()");
        claude.write("version", "2.1.286 (Claude Code)");
        assert_eq!(
            claude.adapter.health().await.unwrap(),
            ProviderHealth::Unavailable {
                category: prompting_time_core::providers::eevee::EEVEE_VERSION_CATEGORY.into()
            }
        );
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

    /// A Claude whose configured model is `invented-configured`, in an app that routes to it.
    async fn model_app(claude: &Claude) -> PromptingTime {
        let configured: Arc<dyn ProviderAdapter> = Arc::new(EeveeAdapter::claude(
            claude.path("claude"),
            Some("invented-configured".into()),
            claude.path("transcripts"),
        ));
        PromptingTime::new(
            Store::open_in_memory().await.unwrap(),
            Router::with_default_provider(Some(ProviderId::Claude)),
            WorkspaceManager::new(claude.path("work")),
            vec![configured],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap()
    }

    /// Sends `text` to the chat and waits for its turn to complete.
    async fn complete(app: &PromptingTime, conversation: ConversationId, text: &str) {
        let outcome = timeout(
            Duration::from_secs(20),
            app.submit(submit(conversation, text))
                .await
                .unwrap()
                .handle
                .wait(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(outcome.status, RunStatus::Completed);
    }

    /// The `--model` and `--resume` flags the last `claude` started with.
    fn model_flags(claude: &Claude) -> Vec<String> {
        let args = claude.read("args");
        (args.as_array().unwrap().iter())
            .filter_map(Value::as_str)
            .filter(|arg| arg.starts_with("--model") || arg.starts_with("--resume"))
            .map(str::to_owned)
            .collect()
    }

    /// In the app: a new session runs the model the chat chose for its provider, and a chat that
    /// chose none for it runs the adapter's configured model; another provider's choice is
    /// ignored. A new choice reaches the chat's next turn: its idle session opens again with it,
    /// resumed, as after a restart.
    #[tokio::test]
    async fn start_session_takes_the_conversations_model_for_its_provider() {
        let claude = Claude::new("assistant([{'type':'text','text':'Hi'}])\nresult()");
        let app = model_app(&claude).await;
        let mut chats = Vec::new();
        for (chosen, expected) in [
            (Some("opus"), "--model=opus"),
            (None, "--model=invented-configured"),
        ] {
            let conversation = app
                .create_conversation(ConversationRequest::projectless("Model"))
                .await
                .unwrap();
            app.set_model_choice(
                conversation.id,
                ProviderId::Codex,
                Some("invented-codex".into()),
            )
            .await
            .unwrap();
            if let Some(model) = chosen {
                app.set_model_choice(conversation.id, ProviderId::Claude, Some(model.into()))
                    .await
                    .unwrap();
            }
            complete(&app, conversation.id, "Go").await;
            assert_eq!(model_flags(&claude), [expected]);
            chats.push(conversation.id);
        }

        let chat = chats[0];
        app.set_model_choice(chat, ProviderId::Claude, Some("sonnet".into()))
            .await
            .unwrap();
        complete(&app, chat, "Again").await;
        let native = app
            .store()
            .load_provider_session(chat, ProviderId::Claude)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            model_flags(&claude),
            [
                format!("--resume={}", native.native_id),
                "--model=sonnet".to_owned()
            ]
        );
        // Back to the configured model.
        app.set_model_choice(chat, ProviderId::Claude, None)
            .await
            .unwrap();
        complete(&app, chat, "Once more").await;
        assert_eq!(
            model_flags(&claude),
            [
                format!("--resume={}", native.native_id),
                "--model=invented-configured".to_owned()
            ]
        );
        app.shutdown().await.unwrap();
    }

    /// A new choice made while a turn runs leaves the turn running on its model; the turn after
    /// it runs the new one.
    #[tokio::test]
    async fn a_model_chosen_during_a_turn_applies_from_the_turn_after() {
        let claude =
            Claude::new("barrier('turn')\nassistant([{'type':'text','text':'Hi'}])\nresult()");
        let app = model_app(&claude).await;
        let chat = app
            .create_conversation(ConversationRequest::projectless("Model"))
            .await
            .unwrap()
            .id;
        app.set_model_choice(chat, ProviderId::Claude, Some("opus".into()))
            .await
            .unwrap();
        let running = app.submit(submit(chat, "Go")).await.unwrap().handle;
        wait_for(claude.path("turn.ready")).await;
        app.set_model_choice(chat, ProviderId::Claude, Some("sonnet".into()))
            .await
            .unwrap();
        // The turn still runs, on the model it started with.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(claude.lines("argvs").len(), 1);
        assert_eq!(model_flags(&claude), ["--model=opus"]);
        claude.write("turn.release", "");
        let outcome = timeout(Duration::from_secs(20), running.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(outcome.status, RunStatus::Completed);

        complete(&app, chat, "Again").await;
        let flags = model_flags(&claude);
        assert!(flags.contains(&"--model=sonnet".to_owned()), "{flags:?}");
        app.shutdown().await.unwrap();
    }

    /// In the app: a Claude turn that reports its usage sets the chat's context, as Claude says
    /// it: what its last model call read (input, cache reads, and cache writes), the window the
    /// result's `modelUsage` gives its model, and the result's usage as the turn's; the next turn
    /// adds its usage to the total.
    #[tokio::test]
    async fn a_claude_turns_usage_sets_the_chats_context() {
        let claude = Claude::new(
            "emit(dict(type='assistant', session_id=session, parent_tool_use_id=None, \
             message=dict(id='message-1', model='invented-model', content=[{'type':'text','text':'Hi'}], \
             usage={'input_tokens':12,'cache_read_input_tokens':3000,'cache_creation_input_tokens':400,'output_tokens':50})))\n\
             result(usage={'input_tokens':20,'cache_read_input_tokens':5000,'cache_creation_input_tokens':400,'output_tokens':80}, \
             modelUsage={'invented-model':{'contextWindow':200000}})",
        );
        let app = model_app(&claude).await;
        let chat = app
            .create_conversation(ConversationRequest::projectless("Context"))
            .await
            .unwrap()
            .id;
        let context = async || app.load_conversation_overview(chat).await.unwrap().context;
        assert_eq!(context().await, None);
        let turn = Tokens {
            input: 20,
            cache_read: 5_000,
            cache_write: 400,
            output: 80,
        };
        let mut request = submit(chat, "Go");
        request.context_budget = Some(ContextBudget::Tokens { tokens: 200_000 });
        let outcome = timeout(
            Duration::from_secs(20),
            app.submit(request).await.unwrap().handle.wait(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(outcome.status, RunStatus::Completed);
        assert_eq!(
            context().await,
            Some(ContextTokens {
                used: 3_412,
                window: Some(200_000),
                compacts_at: Some(200_000),
                last_turn: Some(turn),
                turns_total: turn,
            })
        );

        complete(&app, chat, "Again").await;
        assert_eq!(
            context().await,
            Some(ContextTokens {
                used: 3_412,
                window: Some(200_000),
                compacts_at: None,
                last_turn: Some(turn),
                turns_total: turn.plus(turn),
            })
        );
        app.shutdown().await.unwrap();
    }

    /// Review Focus 2, in the app: a Claude turn that failed after its message is never sent
    /// again, to Claude or to a fallback provider; one refused before it falls back.
    #[tokio::test]
    async fn a_claude_turn_that_failed_after_dispatch_is_never_retried() {
        for (body, dispatched) in [("sys.exit(1)", true), ("result()", false)] {
            let claude = Claude::new(body);
            let mut request = submit(ConversationId::new(), "Go");
            if !dispatched {
                // Claude caps the effort the chat asks for: refused before its message.
                claude.write(
                    "thinking-metadata",
                    json!({"applied": {"model": "invented-model", "effort": "medium"}}).to_string(),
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
                assert_eq!(outcome.status, RunStatus::Failed);
                assert!(outcome.fallback_run_id.is_none());
                assert_eq!(
                    run.dispatch_certainty,
                    Some(DispatchCertainty::MayHaveDispatched)
                );
                assert_eq!(claude.lines("prompts").len(), 1);
                assert_eq!(codex.turns(), 0);
            } else {
                assert!(outcome.fallback_run_id.is_some(), "{outcome:?}");
                assert!(claude.lines("prompts").is_empty());
                assert_eq!(codex.turns(), 1);
            }
            app.shutdown().await.unwrap();
        }
    }

    /// A stopped run ends interrupted even when Claude ignores SIGTERM: eevee kills it only after
    /// its 2 s grace, and the run waits for that rather than calling the stop failed.
    #[tokio::test]
    async fn stopping_a_claude_that_ignores_sigterm_ends_its_run_interrupted() {
        let claude = Claude::new(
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
        assert_eq!(outcome.status, RunStatus::Interrupted);
        assert!(gone(claude.read("pid").as_u64().unwrap()));
        app.shutdown().await.unwrap();
    }
}

/// Every Devin contract, on eevee's Session (`providers/eevee.rs`) against a stand-in `devin`
/// (`fixtures/devin_stand_in.py`).
mod devin {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use prompting_time_core::app::{ConversationRequest, PromptingTime, SubmitRequest};
    use prompting_time_core::context_budget::ContextBudget;
    use prompting_time_core::context_usage::ContextReport;
    use prompting_time_core::domain::{ConversationId, MutationState, RunStatus};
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
    use eevee_os::spawn::Spawn;
    use prompting_time_core::spawn::TokioSpawn;

    const STAND_IN: &str = include_str!("fixtures/devin_stand_in.py");

    /// A stand-in `devin` in a folder of its own, with the workspace beside it.
    struct Devin {
        directory: TempDir,
        adapter: Arc<dyn ProviderAdapter>,
        conversation: ConversationId,
    }

    impl Devin {
        fn new(body: &str) -> Self {
            Self::with_model(body, None)
        }

        fn with_model(body: &str, model: Option<&str>) -> Self {
            let directory = tempfile::tempdir().unwrap();
            fs::create_dir(directory.path().join("work")).unwrap();
            write_stand_in(directory.path(), body);
            let adapter = adapter(directory.path(), model);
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
                    model: None,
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
                        model: None,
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

    fn adapter(folder: &Path, model: Option<&str>) -> Arc<dyn ProviderAdapter> {
        Arc::new(EeveeAdapter::devin(
            folder.join("devin"),
            model.map(str::to_owned),
            folder.join("transcripts"),
        ))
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
            .status_locked()
            .unwrap()
            .success()
    }

    async fn wait_gone(pid: u64) {
        timeout(Duration::from_secs(15), async {
            while !gone(pid) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("Devin still runs"));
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
        let devin = Devin::new("");
        assert_eq!(
            devin.adapter.health().await.unwrap(),
            ProviderHealth::Healthy {
                version: "3000.11.234".into()
            }
        );
        devin.write("signed-out", "");
        assert_eq!(
            devin.adapter.health().await.unwrap(),
            ProviderHealth::Unavailable {
                category: "devin-login-required-run-devin-auth-login".into()
            }
        );
    }

    #[tokio::test]
    async fn health_names_a_devin_older_than_eevee_runs() {
        let devin = Devin::new("");
        devin.write("version", "devin 3000.10.1 (invented)");
        assert_eq!(
            devin.adapter.health().await.unwrap(),
            ProviderHealth::Unavailable {
                category: EEVEE_DEVIN_VERSION_CATEGORY.into()
            }
        );
    }

    /// Devin runs with Prompting Time's own environment, less ACP_BACKEND, which
    /// Devin Desktop's terminals set and with which the CLI reports no login, and DEVIN_MODEL. A
    /// test can't safely set a variable in its own process while other tests run, so this one
    /// runs itself again with the variables set.
    #[tokio::test]
    async fn devin_runs_with_the_apps_environment_less_acp_backend_and_devin_model() {
        if std::env::var_os("ACP_BACKEND").is_none() {
            let run = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "devin::devin_runs_with_the_apps_environment_less_acp_backend_and_devin_model",
                ])
                .env("ACP_BACKEND", "windsurf")
                .env("DEVIN_MODEL", "invented-other-model")
                .env("INVENTED_VARIABLE", "kept")
                .output_locked()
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
        let devin = Devin::new("stop()");
        assert!(matches!(
            devin.adapter.health().await.unwrap(),
            ProviderHealth::Healthy { .. }
        ));
        let session = devin.session().await;
        let mut turn = devin.turn(&session, "Say hello").await;
        let events = collect(&mut turn).await;
        assert_eq!(events.last(), Some(&Ok(ProviderEvent::TurnCompleted)));
        assert_eq!(
            devin.read("env"),
            json!({"INVENTED_VARIABLE": "kept", "DEVIN_MODEL": null, "ACP_BACKEND": null})
        );
    }

    /// A session is created and kept, with the configured model after `acp`, where Devin takes
    /// it; each turn reports the model and thought level Devin's session says; a later turn loads
    /// the session, discarding the history Devin replays.
    #[tokio::test]
    async fn a_session_is_created_kept_and_loaded_and_text_streams() {
        let devin = Devin::with_model(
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
        assert_eq!(session.native_id, "invented-session");
        let new = devin.read("new");
        let cwd = devin.path("work").canonicalize().unwrap();
        assert_eq!(new["cwd"], json!(cwd));
        assert_eq!(new["mcpServers"], json!([]));
        assert_eq!(new["_meta"]["cognition.ai/persistOnCreate"], true);
        for prompt in ["Say hello", "Again"] {
            let mut turn = devin.turn(&session, prompt).await;
            let thinking = turn.thinking().cloned().unwrap();
            assert_eq!(thinking.model, "invented-model");
            assert_eq!(thinking.configured_effort.as_deref(), Some("high"));
            assert!(thinking.supported_efforts.is_empty());
            let events = collect(&mut turn).await;
            assert!(events.iter().all(Result::is_ok), "{events:?}");
            let events = ok(&events);
            assert!(
                matches!(events.first(), Some(ProviderEvent::TurnStarted { .. })),
                "{events:?}"
            );
            // The history session/load replays, Devin's thoughts, and its plan never reach
            // the timeline; its usage update is the context's size.
            assert_eq!(text(&events), "Hello there");
            assert_eq!(events.len(), 5, "{events:?}");
            assert!(
                events.contains(&ProviderEvent::ContextUsage {
                    report: ContextReport::Size {
                        used: 1,
                        window: Some(2)
                    }
                }),
                "{events:?}"
            );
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
        // The first turn runs on the process that created the session; each later turn on one
        // of its own, which loads the session.
        assert_eq!(
            devin.lines("argvs"),
            vec![json!(["acp", "--model=invented-fast"]); 2]
        );
        assert_eq!(devin.lines("loads").len(), 1);
        // The load opens no other session, and leaves the loaded one on its own model, which
        // offers no model named `invented-fast`.
        assert_eq!(devin.lines("news").len(), 1);
        assert!(!devin.path("config").exists());
    }

    /// A session started with a model runs it instead of the configured one, on the process that
    /// creates it and on each later one that loads it.
    #[tokio::test]
    async fn a_session_started_with_a_model_runs_it() {
        let devin = Devin::with_model("text('Hi')\nstop()\n", Some("invented-fast"));
        let session = devin
            .adapter
            .start_session(StartSession {
                context_budget: ContextBudget::default(),
                conversation_id: devin.conversation,
                working_directory: devin.path("work"),
                remote: None,
                model: Some("invented-chosen".into()),
            })
            .await
            .unwrap();
        for prompt in ["Say hello", "Again"] {
            let mut turn = devin.turn(&session, prompt).await;
            let events = collect(&mut turn).await;
            assert!(events.iter().all(Result::is_ok), "{events:?}");
        }
        assert_eq!(
            devin.lines("argvs"),
            vec![json!(["acp", "--model=invented-chosen"]); 2]
        );
    }

    /// A loaded session that offers the configured model by that exact name but runs another,
    /// as one created before the configured model changed does, is switched to it, and the
    /// turn reports the model it switched to.
    #[tokio::test]
    async fn a_loaded_session_offering_the_configured_model_switches_to_it() {
        let devin = Devin::with_model("text('Hi')\nstop()\n", Some("invented-other"));
        // The stand-in's sessions run `invented-model` whatever `--model` says.
        devin.write("offered", "invented-model\ninvented-other\n");
        let session = devin.session().await;
        let mut models = Vec::new();
        for prompt in ["Say hello", "Again"] {
            let mut turn = devin.turn(&session, prompt).await;
            models.push(turn.thinking().unwrap().model.clone());
            collect(&mut turn).await;
        }
        assert_eq!(models, ["invented-model", "invented-other"]);
        assert_eq!(devin.lines("loads").len(), 1);
        assert_eq!(devin.lines("news").len(), 1);
        assert_eq!(
            devin.read("config"),
            json!({"sessionId": "invented-session", "configId": "model", "value": "invented-other"})
        );
    }

    #[tokio::test]
    async fn tool_calls_and_an_approved_permission_reach_the_timeline() {
        let devin = Devin::new(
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
            panic!("started");
        };
        let ProviderEvent::AssistantMessageDelta {
            native_item_id: first_text,
            ..
        } = next(&mut turn).await
        else {
            panic!("text");
        };
        assert_eq!(first_text, format!("{native_turn_id}:text:0"));
        let ProviderEvent::NativeItemActivity {
            native_item_id,
            operation: Some(operation),
            mutation,
            ..
        } = next(&mut turn).await
        else {
            panic!("tool call");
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
            panic!("permission");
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
        let ProviderEvent::NativeItemActivity {
            operation: Some(operation),
            mutation,
            ..
        } = next(&mut turn).await
        else {
            panic!("edit");
        };
        assert_eq!(operation.input.as_deref(), Some("/invented/notes.md"));
        assert_eq!(mutation, MutationState::Observed);
        let ProviderEvent::AssistantMessageDelta { native_item_id, .. } = next(&mut turn).await
        else {
            panic!("text after the tools");
        };
        // Text after a tool call is a timeline item of its own.
        assert_eq!(native_item_id, format!("{native_turn_id}:text:2"));
        let rest = collect(&mut turn).await;
        assert_eq!(
            rest.last().unwrap().as_ref().unwrap(),
            &ProviderEvent::TurnCompleted
        );
        assert_eq!(
            devin.read("reply"),
            json!({"jsonrpc":"2.0","id":"permission-1","result":{"outcome":{"outcome":"selected","optionId":"allow_once"}}})
        );
    }

    #[tokio::test]
    async fn a_denied_permission_answers_reject_once_and_a_failed_tool_shows_its_error() {
        let devin = Devin::new(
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
            panic!("tool update");
        };
        assert_eq!(operation.status, ToolOperationStatus::Failed);
        assert_eq!(operation.error.as_deref(), Some("rejected"));
        assert_eq!(operation.output, None);
        collect(&mut turn).await;
        assert_eq!(
            devin.read("reply")["result"]["outcome"]["optionId"],
            "reject_once"
        );
    }

    #[tokio::test]
    async fn a_delete_permission_shows_a_delete_and_a_move_shows_no_file_change() {
        let devin = Devin::new(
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
            if let ProviderEvent::ApprovalRequested { details, scope, .. } = next(&mut turn).await {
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
            ]
        );
        turn.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn interrupt_cancels_the_session_and_answers_a_pending_permission_as_cancelled() {
        let devin = Devin::new(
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
            panic!("started");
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
            &ProviderEvent::Interrupted
        );
        assert_eq!(
            devin.read("cancel"),
            json!([
                {"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"invented-session"}},
                {"jsonrpc":"2.0","id":"permission-1","result":{"outcome":{"outcome":"cancelled"}}}
            ])
        );
    }

    /// Steering a Devin turn stays refused (Prompting Time's rule), with the
    /// turn going on untouched.
    #[tokio::test]
    async fn steering_a_devin_turn_is_refused() {
        let devin = Devin::new("barrier('steer')\ntext('UNTOUCHED')\nstop()");
        let session = devin.session().await;
        let mut turn = devin.turn(&session, "Go").await;
        let ProviderEvent::TurnStarted { native_turn_id } = next(&mut turn).await else {
            panic!("started");
        };
        wait_for(devin.path("steer.ready")).await;
        assert!(matches!(
            devin
                .adapter
                .steer(&session, &native_turn_id, "Also this")
                .await,
            Err(ProviderError::NotDispatched { .. })
        ));
        devin.write("steer.release", "");
        let events = ok(&collect(&mut turn).await);
        assert_eq!(text(&events), "UNTOUCHED");
        assert_eq!(events.last(), Some(&ProviderEvent::TurnCompleted));
        assert_eq!(devin.lines("prompts"), [json!("Go")]);
    }

    #[tokio::test]
    async fn a_session_devin_no_longer_has_fails_the_turn_and_manual_thinking_is_refused() {
        let devin = Devin::new("stop()");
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
        assert!(matches!(
            devin.adapter.start_turn(&session, manual).await,
            Err(ProviderError::NotDispatched { .. })
        ));
        assert!(!devin.path("argvs").exists());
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
            }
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

    /// A chat's first turn refused before its message leaves no Devin running: eevee stops the
    /// `devin acp` that created the session.
    #[tokio::test]
    async fn a_refused_first_turn_leaves_no_devin_running() {
        let devin = Devin::new("stop()");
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
        wait_gone(devin.read("pid").as_u64().unwrap()).await;
        let mut turn = devin.turn(&session, "Go").await;
        collect(&mut turn).await;
        assert_eq!(devin.lines("prompts"), [json!("Go")]);
    }

    /// How a turn ends reads: Devin's stop reasons, a turn that completes with a request
    /// unanswered, and a Devin that exits during the turn.
    #[tokio::test]
    async fn how_a_turn_ends_reads() {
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
        // bridge sees first.
        let exited = |end: Option<&Result<ProviderEvent, ProviderError>>| {
            matches!(
                end,
                Some(Err(
                    ProviderError::ProcessExited | ProviderError::StreamClosed
                ))
            )
        };
        for (body, end) in &cases {
            let devin = Devin::new(body);
            let session = devin.session().await;
            let mut turn = devin.turn(&session, "Go").await;
            let events = collect(&mut turn).await;
            if *body == "sys.exit(1)" {
                assert!(exited(events.last()), "{events:?}");
            } else {
                assert_eq!(events.last(), Some(end), "{body}: {events:?}");
            }
            assert_eq!(
                events
                    .iter()
                    .filter(|event| event.as_ref().map_or(true, ProviderEvent::is_terminal))
                    .count(),
                1,
                "{body}: {events:?}"
            );
        }
    }

    /// A stop kills a Devin that ignores its turn's end at once, rather than after the 10 s each
    /// adapter gives Devin to honor an interrupt, and the next turn loads the session again.
    /// Devin's end is timed by a lock it holds until it exits, not by the stop's return, since
    /// eevee's stop goes on to read the process table, which a loaded machine slows.
    #[tokio::test]
    async fn stopping_a_turn_kills_devin_and_the_next_turn_loads_the_session() {
        let devin = Devin::new(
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
        assert!(ended < Duration::from_secs(10), "{ended:?}");
        wait_gone(pid).await;
        drop(turn);

        write_stand_in(devin.directory.path(), "stop()");
        let mut turn = devin.turn(&session, "second").await;
        assert_eq!(
            ok(&collect(&mut turn).await).last(),
            Some(&ProviderEvent::TurnCompleted)
        );
        assert_eq!(devin.read("load")["sessionId"], session.native_id);
        assert_eq!(devin.lines("prompts"), [json!("first"), json!("second")]);
    }

    /// A turn's Devin is gone once the turn has ended: one `devin acp` per
    /// turn, none left between turns.
    #[tokio::test]
    async fn no_devin_runs_between_turns() {
        let devin = Devin::new("stop()\ntime.sleep(120)");
        let session = devin.session().await;
        let mut turn = devin.turn(&session, "Go").await;
        collect(&mut turn).await;
        wait_gone(devin.read("pid").as_u64().unwrap()).await;
    }

    /// A turn's start waits 60 s, opening the session included; past it the start fails, its Devin
    /// killed, no message sent, and the next turn starts. The limit is shortened here.
    #[tokio::test]
    async fn a_start_devin_never_answers_fails_after_its_limit() {
        // Long enough for the stand-in to start twice (its `--version`, then `acp`) and hold the
        // load on a loaded Mac.
        const LIMIT: Duration = Duration::from_secs(10);
        let devin = Devin::new("stop()");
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
        wait_gone(devin.read("pid").as_u64().unwrap()).await;
        assert!(devin.lines("prompts").is_empty());
        let mut turn = quick
            .start_turn(&session, TurnRequest::new("second"))
            .await
            .unwrap();
        collect(&mut turn).await;
        assert_eq!(devin.lines("prompts"), [json!("second")]);
    }

    /// A start cancelled, or stopped by the adapter's shutdown, while Devin loads the session
    /// sends no message and stops its Devin; a turn started after the
    /// cancelled one runs.
    #[tokio::test]
    async fn a_start_stopped_before_the_message_sends_none() {
        for shutdown in [false, true] {
            let devin = Devin::new("stop()");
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
                assert!(starting.await.unwrap().is_err());
            } else {
                starting.abort();
                let _ = starting.await;
            }
            // eevee can't stop a session it is still opening: it stops Devin once Devin answers
            // the load.
            devin.write("load.release", "");
            wait_gone(pid).await;
            if shutdown {
                assert!(devin.lines("prompts").is_empty());
                continue;
            }
            fs::remove_file(devin.path("hold-load")).unwrap();
            let mut turn = devin.turn(&session, "second").await;
            collect(&mut turn).await;
            assert_eq!(devin.lines("prompts"), [json!("second")]);
        }
    }

    /// A chat's Devin session resumes after the app restarts.
    #[tokio::test]
    async fn devin_session_resumes_after_a_restart() {
        let devin = Devin::new("text(prompt['params']['prompt'][0]['text'])\nstop()");
        let session = devin.session().await;
        let mut turn = devin.turn(&session, "Remember").await;
        assert_eq!(text(&ok(&collect(&mut turn).await)), "Remember");

        // The app restarts: a new adapter resumes the stored id.
        let restarted = adapter(devin.directory.path(), None);
        let resumed = devin
            .resume_on(restarted.as_ref(), &session.native_id)
            .await
            .unwrap();
        assert_eq!(resumed, session);
        let mut turn = restarted
            .start_turn(&resumed, TurnRequest::new("Recall"))
            .await
            .unwrap();
        assert_eq!(text(&ok(&collect(&mut turn).await)), "Recall");
        assert_eq!(devin.read("load")["sessionId"], session.native_id);
        assert_eq!(devin.read("prompt")["sessionId"], session.native_id);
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
        let devin = Devin::new("text('STORED')\nstop()");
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
            "{:?}",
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

    /// In the app: after a restart, the chat's next turn loads its stored Devin session.
    #[tokio::test]
    async fn the_chats_devin_session_resumes_across_app_runs() {
        let devin = Devin::new("text(prompt['params']['prompt'][0]['text'])\nstop()");
        let database = devin.path("app.sqlite");
        let app = |store: Store| {
            PromptingTime::new(
                store,
                Router::default(),
                WorkspaceManager::new(devin.path("work")),
                vec![adapter(devin.directory.path(), None)],
                MAX_CONCURRENT_ROOT_RUNS,
            )
            .unwrap()
        };
        let store = Store::open(&database).await.unwrap();
        let running = app(store.clone());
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
        let running = app(store.clone());
        assert_eq!(running.reconcile_startup().await.unwrap(), 0);
        let mut request = submit(conversation.id, "INVENTED-RECALL");
        request.provider_override = Some(ProviderId::Devin);
        let submission = running.submit(request).await.unwrap();
        let outcome = timeout(Duration::from_secs(10), submission.handle.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(outcome.status, RunStatus::Completed);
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
                .any(|record| record.event.content.contains("INVENTED-RECALL"))
        );
        running.shutdown().await.unwrap();
    }

    /// Review Focus 2, in the app: a Devin turn that failed after its message is never sent
    /// again, to Devin or to a fallback provider; one refused before it falls back.
    #[tokio::test]
    async fn a_devin_turn_that_failed_after_dispatch_is_never_retried() {
        for (missing, dispatched) in [(false, true), (true, false)] {
            let devin = Devin::new("sys.exit(1)");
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
                assert_eq!(outcome.status, RunStatus::Failed);
                assert!(outcome.fallback_run_id.is_none());
                assert_eq!(
                    run.dispatch_certainty,
                    Some(DispatchCertainty::MayHaveDispatched)
                );
                assert_eq!(devin.lines("prompts").len(), 1);
                assert_eq!(codex.turns(), 0);
            } else {
                assert!(outcome.fallback_run_id.is_some(), "{outcome:?}");
                assert!(devin.lines("prompts").is_empty());
                assert_eq!(codex.turns(), 1);
            }
            app.shutdown().await.unwrap();
        }
    }

    /// One tiny prompt through the installed, signed-in `devin`; deletes its
    /// sessions afterwards. `PROMPTING_TIME_LIVE_DEVIN_MODEL` picks the model, else Devin's
    /// default.
    #[tokio::test]
    #[ignore = "requires PROMPTING_TIME_LIVE_DEVIN=1 and a signed-in devin"]
    async fn live_devin_turn_in_an_empty_temporary_folder() {
        if std::env::var("PROMPTING_TIME_LIVE_DEVIN").as_deref() != Ok("1") {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let model = std::env::var("PROMPTING_TIME_LIVE_DEVIN_MODEL").ok();
        let adapter: Arc<dyn ProviderAdapter> = Arc::new(EeveeAdapter::devin(
            "devin".into(),
            model,
            directory.path().join("transcripts"),
        ));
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
                model: None,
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
            eprintln!("thinking: {:?}", turn.thinking());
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
            .status_locked()
            .unwrap();
        assert!(removed.success());
        assert_eq!(last, Some(ProviderEvent::TurnCompleted));
        assert!(text.contains("PONG"), "{text}");
    }
}

/// Every Codex contract on eevee's shared app-server (`providers/eevee.rs`), against a stand-in
/// (`tests/fixtures/codex_stand_in.py`). Where a turn must show what Prompting Time's own Codex
/// adapter showed before eevee ran Codex's chats, a test compares what the runtime got with
/// what that adapter gave the runtime for the same turn, kept in `tests/fixtures/codex_turns/`.
/// eevee's `session_codex.rs` pins the app-server protocol itself (request ids, capacities,
/// buffering).
mod codex {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use prompting_time_core::context_budget::ContextBudget;
    use prompting_time_core::context_compaction::CompactionPhase;
    use prompting_time_core::domain::{ConversationId, MutationState};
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
    use eevee_os::spawn::Spawn;

    const STAND_IN: &str = include_str!("fixtures/codex_stand_in.py");

    /// A stand-in `codex` in a folder of its own, its adapter, and a workspace beside it.
    struct Codex {
        directory: TempDir,
        adapter: Arc<dyn ProviderAdapter>,
        conversation: ConversationId,
    }

    impl Codex {
        async fn new() -> Self {
            Self::with(|_| {}).await
        }

        /// With `prepare` writing the stand-in's files before it starts.
        async fn with(prepare: impl FnOnce(&Path)) -> Self {
            let directory = tempfile::tempdir().unwrap();
            fs::create_dir(directory.path().join("work")).unwrap();
            let binary = directory.path().join("codex");
            executable(&binary, STAND_IN);
            prepare(directory.path());
            let adapter = adapter(directory.path()).await;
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
                model: None,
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
                        model: None,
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

    async fn adapter(folder: &Path) -> Arc<dyn ProviderAdapter> {
        Arc::new(
            EeveeAdapter::codex(
                folder.join("codex"),
                None,
                folder.join("transcripts"),
                Duration::from_secs(10),
            )
            .await
            .unwrap(),
        )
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
            .status_locked()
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

    /// Whether `events` are what Prompting Time's own Codex adapter gave the runtime for the same
    /// turn, kept in `fixtures/codex_turns/<name>.txt`, aside from the context's reports, which
    /// that adapter didn't make.
    fn as_before(name: &str, events: &[Result<ProviderEvent, ProviderError>]) {
        let path = format!(
            "{}/tests/fixtures/codex_turns/{name}.txt",
            env!("CARGO_MANIFEST_DIR")
        );
        let before = fs::read_to_string(&path).unwrap();
        let events: Vec<_> = (events.iter())
            .filter(|event| !matches!(event, Ok(ProviderEvent::ContextUsage { .. })))
            .collect();
        assert_eq!(format!("{events:#?}\n"), before, "{path}");
    }

    #[tokio::test]
    async fn health_and_capabilities_are_the_app_servers() {
        let codex = Codex::new().await;
        assert!(matches!(
            codex.adapter.health().await.unwrap(),
            ProviderHealth::Healthy { .. }
        ));
        let capabilities = codex.adapter.capabilities();
        for capability in [
            ProviderCapability::Streaming,
            ProviderCapability::Steering,
            ProviderCapability::DeferredApproval,
            ProviderCapability::Interruption,
            ProviderCapability::Resume,
            ProviderCapability::ChildAgents,
        ] {
            assert!(capabilities.supports(capability), "{capability:?}");
        }
        assert_eq!(codex.adapter.id(), ProviderId::Codex);
    }

    #[tokio::test]
    async fn sessions_open_threads_with_the_native_policy_and_resume_them() {
        let codex = Codex::new().await;
        let session = codex.session().await;
        assert_eq!(session.provider, ProviderId::Codex);
        assert_eq!(session.native_id, "thread-1");
        assert_eq!(session.native_group_id.as_deref(), Some("session-thread-1"));
        let cwd = codex.path("work").display().to_string();
        let started = codex.sent("thread/start");
        assert_eq!(started.len(), 1);
        assert_eq!(started[0]["cwd"], cwd.as_str());
        assert_eq!(started[0]["approvalPolicy"], "on-request");
        assert_eq!(started[0]["sandbox"], "workspace-write");
        assert_eq!(started[0].get("config"), None);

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
            1
        );
        codex.adapter.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_turn_streams_its_items_alike_and_reports_its_thinking() {
        let codex = Codex::new().await;
        let events = {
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
        };
        as_before("a_turn_streams_its_items", &events);
        let events = &events;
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
            let codex = Codex::new().await;
            let events = {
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
            };
            as_before(&format!("approval_{}", prompt.replace(' ', "_")), &events);
            assert!(events.iter().any(|event| matches!(
                event,
                Ok(ProviderEvent::ApprovalRequested { request_id, operation, scope, details: Some(ApprovalRequestDetails::CommandExecution { .. }) })
                    if request_id == id && operation == "command execution" && scope == "Write a file."
            )), "{prompt}: {:?}", events);
        }
    }

    #[tokio::test]
    async fn a_file_approval_names_its_paths_but_not_the_patch() {
        let codex = Codex::new().await;
        let events = {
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
        };
        as_before("a_file_approval", &events);
        let approval = events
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
            let codex = Codex::new().await;
            let events = {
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
                    .respond(&session, "string:permissions-1", response.clone())
                    .await
                    .unwrap();
                events.extend(collect(&mut turn).await);
                assert_eq!(codex.answers()[0]["result"], granted);
                events
            };
            as_before(&format!("permission_{response:?}"), &events);
        }
    }

    #[tokio::test]
    async fn questions_show_as_codex_asks_them_and_take_answers_by_id() {
        let codex = Codex::new().await;
        let events = {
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
        };
        as_before("questions", &events);
        let Some(Ok(ProviderEvent::UserInputRequested {
            questions,
            auto_resolution_ms,
            ..
        })) = events
            .iter()
            .find(|event| matches!(event, Ok(ProviderEvent::UserInputRequested { .. })))
        else {
            panic!("{:?}", events);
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
        let codex = Codex::new().await;
        let events = {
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
        };
        as_before("a_steer", &events);
        assert!(events.contains(&Ok(ProviderEvent::AssistantMessageDelta {
            native_item_id: "msg-steered".into(),
            content: "steered: and more".into()
        })));
        assert_eq!(events.last(), Some(&Ok(ProviderEvent::TurnCompleted)));
    }

    #[tokio::test]
    async fn an_interrupt_names_the_turn_and_ends_it_interrupted() {
        let codex = Codex::new().await;
        let events = {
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
        };
        as_before("an_interrupt", &events);
        assert_eq!(events.last(), Some(&Ok(ProviderEvent::Interrupted)));
    }

    #[tokio::test]
    async fn an_interrupt_rejects_the_turns_waiting_requests() {
        let codex = Codex::new().await;
        let session = codex.session().await;
        let mut turn = codex.turn(&session, "hold approval").await;
        until(&mut turn, |event| event.control_request_id().is_some()).await;
        codex.adapter.interrupt(&session, "turn-1").await.unwrap();
        let events = collect(&mut turn).await;
        assert_eq!(events.last(), Some(&Ok(ProviderEvent::Interrupted)));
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
        assert_eq!(answers.len(), 1, "{answers:?}");
        assert_eq!(answers[0]["id"], "approval-hold-1");
        assert!(answers[0].get("error").is_some(), "{answers:?}");
    }

    #[tokio::test]
    async fn a_turns_end_rejects_its_waiting_requests() {
        let codex = Codex::new().await;
        let session = codex.session().await;
        let mut turn = codex.turn(&session, "early end").await;
        let events = collect(&mut turn).await;
        assert_eq!(events.last(), Some(&Ok(ProviderEvent::TurnCompleted)));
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
            "{answers:?}"
        );
    }

    #[tokio::test]
    async fn a_failed_turn_fails_and_may_have_dispatched() {
        let codex = Codex::new().await;
        let events = {
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "fail").await;
            collect(&mut turn).await
        };
        as_before("a_failed_turn", &events);
        let Some(Err(error)) = events.last() else {
            panic!("{:?}", events);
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
        let codex = Codex::new().await;
        let events = {
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "unknown").await;
            collect(&mut turn).await
        };
        as_before("an_unknown_notification", &events);
        assert!(events.contains(&Ok(ProviderEvent::Unrecognized {
            method: "invented/notification".into()
        })));
        assert!(events.contains(&Ok(ProviderEvent::Unrecognized {
            method: "error".into()
        })));
        assert!(!format!("{:?}", events).contains("MUST-NOT-RETAIN"));
    }

    /// A Codex newer than eevee was tested on runs with nothing more shown: eevee's own note of it
    /// isn't Codex's.
    #[tokio::test]
    async fn a_newer_codex_shows_the_same_turn() {
        let codex = Codex::with(|folder| {
            fs::write(folder.join("version"), "codex-cli 0.199.0").unwrap();
            fs::write(folder.join("user-agent"), "codex-cli/0.199.0").unwrap();
        })
        .await;
        let session = codex.session().await;
        let mut turn = codex.turn(&session, "Hello").await;
        as_before("a_newer_codex", &collect(&mut turn).await);
    }

    #[tokio::test]
    async fn a_compaction_keeps_its_codex_identity() {
        let codex = Codex::new().await;
        let events = {
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "compact").await;
            collect(&mut turn).await
        };
        as_before("a_compaction", &events);
        // The context is empty until Codex says its new size.
        assert!(events.contains(&Ok(ProviderEvent::ContextUsage {
            report: prompting_time_core::context_usage::ContextReport::Compacted
        })));
        let phases: Vec<_> = events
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
        let codex = Codex::new().await;
        let events = {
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
        };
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
            "{events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                Ok(ProviderEvent::NativeItemActivity { native_item_id, native_agent_id: Some(agent), .. })
                    if native_item_id == "child-cmd" && agent == "thread-1-child"
            )),
            "{events:?}"
        );
        as_before("sub_agents", &events);
    }

    #[tokio::test]
    async fn a_sub_agent_still_running_when_its_turn_ends_is_interrupted() {
        let codex = Codex::new().await;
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
        assert_eq!(events.last(), Some(&Ok(ProviderEvent::TurnCompleted)));
        timeout(Duration::from_secs(10), async {
            while !codex
                .sent("turn/interrupt")
                .contains(&json!({"threadId": "thread-1-child", "turnId": "turn-thread-1-child"}))
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the sub-agent wasn't interrupted"));
    }

    #[tokio::test]
    async fn interrupting_the_root_rejects_its_sub_agents_requests_and_interrupts_them() {
        let codex = Codex::new().await;
        let session = codex.session().await;
        let mut turn = codex.turn(&session, "children").await;
        until(&mut turn, |event| event.control_request_id().is_some()).await;
        codex.adapter.interrupt(&session, "turn-1").await.unwrap();
        let events = collect(&mut turn).await;
        assert_eq!(events.last(), Some(&Ok(ProviderEvent::Interrupted)));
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
            while !codex
                .sent("turn/interrupt")
                .contains(&json!({"threadId": "thread-1-child", "turnId": "turn-thread-1-child"}))
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the sub-agent wasn't interrupted"));
        let answers = codex.answers();
        assert!(
            answers
                .iter()
                .any(|answer| answer["id"] == "child-approval-1" && answer.get("error").is_some()),
            "{answers:?}"
        );
    }

    #[tokio::test]
    async fn an_earlier_turns_late_end_ends_nothing() {
        let codex = Codex::new().await;
        let events = {
            let session = codex.session().await;
            let mut turn = codex.turn(&session, "stale").await;
            collect(&mut turn).await
        };
        as_before("an_earlier_turns_late_end", &events);
        assert!(events.contains(&Ok(ProviderEvent::AssistantMessageDelta {
            native_item_id: "msg-1".into(),
            content: "lo.".into()
        })));
        assert_eq!(events.last(), Some(&Ok(ProviderEvent::TurnCompleted)));
    }

    #[tokio::test]
    async fn two_interrupts_of_one_turn_share_its_end() {
        let codex = Codex::new().await;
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
        assert_eq!((one, two), (Ok(()), Ok(())));
        assert_eq!(
            collect(&mut turn).await.last(),
            Some(&Ok(ProviderEvent::Interrupted))
        );
        assert_eq!(codex.sent("turn/interrupt").len(), 1);
    }

    #[tokio::test]
    async fn effort_and_thinking_are_picked_from_the_model_list() {
        let codex = Codex::new().await;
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
            Some("medium")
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
        assert_eq!(efforts, [json!("ultra"), json!("medium"), json!("xhigh")]);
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
            }
        );
        assert_eq!(codex.sent("turn/start").len(), 3);
        let reads = codex.sent("config/read");
        assert_eq!(reads.len(), 2);
        assert_eq!(
            reads[0],
            json!({"cwd": codex.path("work").display().to_string(), "includeLayers": false})
        );
    }

    #[tokio::test]
    async fn a_context_budget_is_refused_where_codex_isnt_known_to_take_it() {
        let codex = Codex::new().await;
        let budget = ContextBudget::Tokens { tokens: 200_000 };
        assert_eq!(
            codex
                .adapter
                .start_session(codex.start_request(budget))
                .await
                .unwrap_err(),
            ProviderError::NotDispatched {
                category: ProviderErrorCategory::UnsupportedContextBudget
            }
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
            }
        );
        assert!(codex.sent("turn/start").is_empty());
    }

    /// A thread that fails to open again, for a new context budget, leaves its chat able to go on:
    /// the next turn, on Codex's default budget, opens it again rather than being refused.
    #[tokio::test]
    async fn a_thread_that_failed_to_reopen_opens_on_the_next_turn() {
        let codex = Codex::with(|folder| {
            fs::write(folder.join("user-agent"), "codex-cli/0.153.4").unwrap();
        })
        .await;
        let session = codex.session().await;
        fs::write(codex.path("resume.refuse"), "").unwrap();
        let budget = ContextBudget::Tokens { tokens: 200_000 };
        let error = codex
            .adapter
            .start_turn(&session, auto("Hello").with_context_budget(budget))
            .await
            .unwrap_err();
        assert_eq!(
            error,
            ProviderError::NotDispatched {
                category: ProviderErrorCategory::UnsupportedContextBudget
            }
        );
        assert!(codex.sent("turn/start").is_empty());

        let mut turn = codex.turn(&session, "Again").await;
        let events = collect(&mut turn).await;
        assert_eq!(events.last(), Some(&Ok(ProviderEvent::TurnCompleted)));
        let resumes = codex.sent("thread/resume");
        assert_eq!(resumes.len(), 2, "{resumes:?}");
        assert_eq!(resumes[1]["threadId"], session.native_id);
        assert_eq!(codex.sent("turn/start").len(), 1);
    }

    /// Review Focus 4: two chats on the one app-server; interrupting one leaves the other's turn
    /// running, and the other then ends as it would have.
    #[tokio::test]
    async fn two_chats_share_the_app_server_and_an_interrupt_touches_one() {
        let codex = Codex::new().await;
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
            Some(&Ok(ProviderEvent::Interrupted))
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
        assert_eq!(events.last(), Some(&Ok(ProviderEvent::TurnCompleted)));
        assert_eq!(
            fs::read_to_string(codex.path("argvs"))
                .unwrap()
                .lines()
                .count(),
            1,
            "one app-server"
        );
        assert_eq!(
            codex.sent("turn/interrupt"),
            [json!({"threadId": "thread-1", "turnId": one_id})]
        );
    }

    /// Review Focus 2: a turn whose app-server exits after it had the message may have been
    /// dispatched, so the runtime never sends it again; a refusal before the prompt wasn't.
    #[tokio::test]
    async fn an_app_server_that_exits_mid_turn_may_have_had_the_turn() {
        let codex = Codex::new().await;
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
            panic!("{events:?}");
        };
        assert_eq!(
            error.dispatch_certainty(),
            DispatchCertainty::MayHaveDispatched,
            "{error:?}"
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
        .unwrap_or_else(|_| panic!("still healthy"));
        timeout(Duration::from_secs(10), async {
            while !gone(pid) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the app-server still runs"));
        assert!(
            codex
                .adapter
                .start_turn(&session, auto("again"))
                .await
                .is_err()
        );
    }

    /// A start dropped before Codex named its turn still interrupts the turn once named, and
    /// never sends it again.
    #[tokio::test]
    async fn a_dropped_start_interrupts_its_turn_once_codex_names_it() {
        let codex = Codex::new().await;
        let session = codex.session().await;
        let start = codex.adapter.start_turn(&session, auto("late hold"));
        let ready = codex.path("late.ready");
        let dropped = tokio::select! {
            _ = start => false,
            () = wait_for(ready) => true,
        };
        assert!(dropped);
        fs::write(codex.path("late.release"), "").unwrap();
        timeout(Duration::from_secs(10), async {
            while codex.sent("turn/interrupt").is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the turn wasn't interrupted"));
        assert_eq!(codex.sent("turn/start").len(), 1);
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
        .unwrap_or_else(|_| panic!("the next turn never started"));
        assert_eq!(
            collect(&mut turn).await.last(),
            Some(&Ok(ProviderEvent::TurnCompleted))
        );
    }

    /// A chat goes on in the same thread on a new app-server after the app restarts.
    #[tokio::test]
    async fn a_thread_resumes_on_a_new_app_server() {
        let codex = Codex::new().await;
        let session = codex.session().await;
        let mut turn = codex.turn(&session, "Hello").await;
        collect(&mut turn).await;
        codex.adapter.shutdown().await.unwrap();
        let other = adapter(codex.directory.path()).await;
        let resumed = codex
            .resume_on(other.as_ref(), &session.native_id)
            .await
            .unwrap();
        assert_eq!(resumed, session);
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

    #[tokio::test]
    async fn shutdown_stops_the_app_server() {
        let codex = Codex::new().await;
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
        .unwrap_or_else(|_| panic!("the app-server still runs"));
        assert!(timeout(Duration::from_secs(10), turn.recv()).await.is_ok());
    }
}
