//! How full each conversation's context is, as its provider reports it: kept per conversation in
//! eevee-chat's `ContextTokens` shape, saved with the conversation, and started fresh when the
//! conversation moves to another session.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use prompting_time_core::app::{ConversationRequest, PromptingTime, SubmitRequest};
use prompting_time_core::context_budget::ContextBudget;
use prompting_time_core::context_usage::{ContextReport, ContextTokens, Tokens};
use prompting_time_core::domain::{ConversationId, RunStatus};
use prompting_time_core::providers::{
    ApprovalResponse, ProviderAdapter, ProviderCapabilities, ProviderError, ProviderEvent,
    ProviderHealth, ProviderId, ProviderSession, ProviderTurn, ProviderTurnOwner, ResumeSession,
    StartSession, TurnRequest,
};
use prompting_time_core::router::{ProviderCapability, Router};
use prompting_time_core::runtime::MAX_CONCURRENT_ROOT_RUNS;
use prompting_time_core::store::Store;
use prompting_time_core::workspace::WorkspaceManager;
use tempfile::TempDir;
use tokio::sync::mpsc;

fn tokens(input: u64, cache_read: u64, cache_write: u64, output: u64) -> Tokens {
    Tokens {
        input,
        cache_read,
        cache_write,
        output,
    }
}

fn size(used: u64, window: Option<u64>) -> ProviderEvent {
    ProviderEvent::ContextUsage {
        report: ContextReport::Size { used, window },
    }
}

fn turn(tokens: Tokens) -> ProviderEvent {
    ProviderEvent::ContextUsage {
        report: ContextReport::Turn { tokens },
    }
}

fn compacted() -> ProviderEvent {
    ProviderEvent::ContextUsage {
        report: ContextReport::Compacted,
    }
}

/// An adapter whose turns send the reports a test scripts for them, one list a turn, then
/// complete; a turn past the script reports nothing.
struct Reporting {
    provider: ProviderId,
    turns: Mutex<VecDeque<Vec<ProviderEvent>>>,
}

impl Reporting {
    fn new(provider: ProviderId, turns: impl IntoIterator<Item = Vec<ProviderEvent>>) -> Arc<Self> {
        Arc::new(Self {
            provider,
            turns: Mutex::new(turns.into_iter().collect()),
        })
    }
}

struct Owner;

#[async_trait]
impl ProviderTurnOwner for Owner {
    async fn shutdown(self: Box<Self>) -> Result<(), ProviderError> {
        Ok(())
    }
}

#[async_trait]
impl ProviderAdapter for Reporting {
    fn id(&self) -> ProviderId {
        self.provider
    }

    fn capabilities(&self) -> ProviderCapabilities {
        [ProviderCapability::Streaming, ProviderCapability::Resume].into()
    }

    async fn health(&self) -> Result<ProviderHealth, ProviderError> {
        Ok(ProviderHealth::Healthy {
            version: "fixture-1".to_owned(),
        })
    }

    async fn start_session(&self, request: StartSession) -> Result<ProviderSession, ProviderError> {
        Ok(ProviderSession {
            provider: self.provider,
            native_id: format!("{:?}-{}", self.provider, request.conversation_id),
            native_group_id: None,
        })
    }

    async fn resume_session(
        &self,
        native_id: &str,
        _request: ResumeSession,
    ) -> Result<ProviderSession, ProviderError> {
        Ok(ProviderSession {
            provider: self.provider,
            native_id: native_id.to_owned(),
            native_group_id: None,
        })
    }

    async fn start_turn(
        &self,
        _session: &ProviderSession,
        _request: TurnRequest,
    ) -> Result<ProviderTurn, ProviderError> {
        let reports = self.turns.lock().unwrap().pop_front().unwrap_or_default();
        let (sender, receiver) = mpsc::channel(32);
        sender
            .send(Ok(ProviderEvent::TurnStarted {
                native_turn_id: "turn".to_owned(),
            }))
            .await
            .unwrap();
        for event in reports {
            sender.send(Ok(event)).await.unwrap();
        }
        sender.send(Ok(ProviderEvent::TurnCompleted)).await.unwrap();
        Ok(ProviderTurn::new(receiver, Owner))
    }

    async fn steer(&self, _: &ProviderSession, _: &str, _: &str) -> Result<(), ProviderError> {
        Ok(())
    }

    async fn respond(
        &self,
        _: &ProviderSession,
        _: &str,
        _: ApprovalResponse,
    ) -> Result<(), ProviderError> {
        Ok(())
    }

    async fn interrupt(&self, _: &ProviderSession, _: &str) -> Result<(), ProviderError> {
        Ok(())
    }
}

fn app(store: Store, directory: &TempDir, adapters: Vec<Arc<Reporting>>) -> PromptingTime {
    PromptingTime::new(
        store,
        Router::default(),
        WorkspaceManager::new(directory.path().join("workspaces")),
        adapters
            .into_iter()
            .map(|adapter| adapter as Arc<dyn ProviderAdapter>)
            .collect(),
        MAX_CONCURRENT_ROOT_RUNS,
    )
    .unwrap()
}

/// Sends `content` to `provider` with a 300k budget and waits for the turn to complete.
async fn send(app: &PromptingTime, conversation: ConversationId, provider: ProviderId) {
    let outcome = app
        .submit(SubmitRequest {
            context_budget: Some(ContextBudget::Tokens { tokens: 300_000 }),
            thinking: None,
            command_id: uuid::Uuid::now_v7().to_string(),
            conversation_id: conversation,
            content: "Go on".to_owned(),
            provider_override: Some(provider),
        })
        .await
        .unwrap()
        .handle
        .wait()
        .await
        .unwrap();
    assert_eq!(outcome.status, RunStatus::Completed);
}

async fn context(app: &PromptingTime, conversation: ConversationId) -> Option<ContextTokens> {
    app.load_conversation_overview(conversation)
        .await
        .unwrap()
        .context
}

async fn chat(app: &PromptingTime) -> ConversationId {
    app.create_conversation(ConversationRequest::projectless("Context"))
        .await
        .unwrap()
        .id
}

/// A turn's reports set the context: its size and window, the turn's tokens as the latest report
/// says them, and the total; the next turn adds its tokens to the total, keeps the window when
/// it doesn't say one, and a compaction empties the context until the next size.
#[tokio::test]
async fn a_turns_reports_set_the_context_and_each_turn_adds_to_the_total() {
    let directory = TempDir::new().unwrap();
    let codex = Reporting::new(
        ProviderId::Codex,
        [
            vec![
                size(1_000, Some(400_000)),
                turn(tokens(10, 0, 0, 1)),
                // The turn's usage so far, again: the latest replaces it.
                turn(tokens(20, 900, 100, 5)),
                size(1_500, Some(400_000)),
            ],
            vec![turn(tokens(30, 1_000, 0, 7)), size(2_000, None)],
            vec![compacted()],
        ],
    );
    let app = app(
        Store::open_in_memory().await.unwrap(),
        &directory,
        vec![codex],
    );
    let conversation = chat(&app).await;
    assert_eq!(context(&app, conversation).await, None);

    send(&app, conversation, ProviderId::Codex).await;
    let first = tokens(20, 900, 100, 5);
    assert_eq!(
        context(&app, conversation).await,
        Some(ContextTokens {
            used: 1_500,
            window: Some(400_000),
            compacts_at: Some(300_000),
            last_turn: Some(first),
            turns_total: first,
        })
    );

    send(&app, conversation, ProviderId::Codex).await;
    let second = tokens(30, 1_000, 0, 7);
    assert_eq!(
        context(&app, conversation).await,
        Some(ContextTokens {
            used: 2_000,
            window: Some(400_000),
            compacts_at: Some(300_000),
            last_turn: Some(second),
            turns_total: first.plus(second),
        })
    );

    send(&app, conversation, ProviderId::Codex).await;
    assert_eq!(
        context(&app, conversation).await,
        Some(ContextTokens {
            used: 0,
            window: Some(400_000),
            compacts_at: Some(300_000),
            last_turn: Some(second),
            turns_total: first.plus(second),
        })
    );
    app.shutdown().await.unwrap();
}

/// A provider that reports nothing leaves the context unknown.
#[tokio::test]
async fn a_provider_that_reports_nothing_leaves_the_context_unknown() {
    let directory = TempDir::new().unwrap();
    let claude = Reporting::new(ProviderId::Claude, []);
    let app = app(
        Store::open_in_memory().await.unwrap(),
        &directory,
        vec![claude],
    );
    let conversation = chat(&app).await;
    send(&app, conversation, ProviderId::Claude).await;
    send(&app, conversation, ProviderId::Claude).await;
    assert_eq!(context(&app, conversation).await, None);
    app.shutdown().await.unwrap();
}

/// A handoff to another provider starts from that session's first report: never the old
/// provider's window or total with the new one's usage, and unknown until it reports. Back on the
/// first provider, its resumed session starts fresh too.
#[tokio::test]
async fn a_handoff_starts_from_the_new_sessions_first_report() {
    let directory = TempDir::new().unwrap();
    let codex = Reporting::new(
        ProviderId::Codex,
        [
            vec![size(9_000, Some(400_000)), turn(tokens(90, 0, 0, 9))],
            vec![turn(tokens(1, 0, 0, 1))],
        ],
    );
    let claude = Reporting::new(
        ProviderId::Claude,
        [vec![], vec![turn(tokens(40, 0, 0, 4)), size(5_000, None)]],
    );
    let app = app(
        Store::open_in_memory().await.unwrap(),
        &directory,
        vec![codex, claude],
    );
    let conversation = chat(&app).await;
    send(&app, conversation, ProviderId::Codex).await;
    assert!(context(&app, conversation).await.is_some());

    send(&app, conversation, ProviderId::Claude).await;
    assert_eq!(context(&app, conversation).await, None);

    send(&app, conversation, ProviderId::Claude).await;
    let claudes = tokens(40, 0, 0, 4);
    assert_eq!(
        context(&app, conversation).await,
        Some(ContextTokens {
            used: 5_000,
            window: None,
            compacts_at: Some(300_000),
            last_turn: Some(claudes),
            turns_total: claudes,
        })
    );

    send(&app, conversation, ProviderId::Codex).await;
    let codexs = tokens(1, 0, 0, 1);
    assert_eq!(
        context(&app, conversation).await,
        Some(ContextTokens {
            used: 0,
            window: None,
            compacts_at: Some(300_000),
            last_turn: Some(codexs),
            turns_total: codexs,
        })
    );
    app.shutdown().await.unwrap();
}

/// The context is saved with the conversation: a restarted app reads it back, and the next turn
/// on the same session adds to it.
#[tokio::test]
async fn the_context_survives_a_restart() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("state.sqlite");
    let first = app(
        Store::open(&database).await.unwrap(),
        &directory,
        vec![Reporting::new(
            ProviderId::Codex,
            [vec![size(1_000, Some(400_000)), turn(tokens(10, 0, 0, 1))]],
        )],
    );
    let conversation = chat(&first).await;
    send(&first, conversation, ProviderId::Codex).await;
    let before = context(&first, conversation).await.unwrap();
    first.shutdown().await.unwrap();

    let restarted = app(
        Store::open(&database).await.unwrap(),
        &directory,
        vec![Reporting::new(
            ProviderId::Codex,
            [vec![turn(tokens(5, 0, 0, 1))]],
        )],
    );
    assert_eq!(context(&restarted, conversation).await, Some(before));
    send(&restarted, conversation, ProviderId::Codex).await;
    let after = context(&restarted, conversation).await.unwrap();
    assert_eq!(after.window, Some(400_000));
    assert_eq!(
        after.turns_total,
        tokens(10, 0, 0, 1).plus(tokens(5, 0, 0, 1))
    );
    restarted.shutdown().await.unwrap();
}
