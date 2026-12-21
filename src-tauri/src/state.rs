use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use prompting_time_api::{
    AppInvalidation, Handler, Host, HostEvent, HostOptions, StartupDiagnostic,
};
use prompting_time_core::app::{ConversationOverview, PromptingTime};
use prompting_time_core::domain::{ConversationId, RollupStatus};
use prompting_time_core::plugins::{PluginHost, PluginHostConfig};
use prompting_time_core::providers::provider_command;
use prompting_time_core::runtime::MAX_CONCURRENT_ROOT_RUNS;
use tauri::{AppHandle, Emitter, Runtime};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::broadcast::error::RecvError;

use crate::commands::{APP_EVENT_NAME, AppEvent};

const NOTIFICATION_RESYNC_PAGE_SIZE: u32 = 200;

pub struct AppState {
    host: Host,
    event_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    focused: AtomicBool,
    notifications: Mutex<NotificationTracker>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct NotificationMessage {
    title: String,
    body: String,
}

pub(crate) trait NotificationSink: Send + Sync {
    fn notify(&self, message: NotificationMessage);
}

pub(crate) struct TauriNotifier {
    app: AppHandle,
    permission_requested: AtomicBool,
}

impl TauriNotifier {
    pub(crate) fn new(app: AppHandle) -> Self {
        Self {
            app,
            permission_requested: AtomicBool::new(false),
        }
    }
}

impl NotificationSink for TauriNotifier {
    fn notify(&self, message: NotificationMessage) {
        if !self.permission_requested.swap(true, Ordering::AcqRel) {
            let _ = self.app.notification().request_permission();
        }
        let _ = self
            .app
            .notification()
            .builder()
            .title(message.title)
            .body(message.body)
            .show();
    }
}

struct NoopNotifier;

impl NotificationSink for NoopNotifier {
    fn notify(&self, _message: NotificationMessage) {}
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NotificationStatus {
    Active,
    NeedsAttention,
    Completed,
    Failed,
    Interrupted,
}

impl NotificationStatus {
    fn body(self) -> Option<&'static str> {
        match self {
            Self::NeedsAttention => Some("Needs attention"),
            Self::Completed => Some("Completed"),
            Self::Failed => Some("Failed"),
            Self::Active | Self::Interrupted => None,
        }
    }
}

struct NotificationTracker {
    notifier: Arc<dyn NotificationSink>,
    observed: HashMap<ConversationId, NotificationStatus>,
}

impl NotificationTracker {
    fn new(notifier: Arc<dyn NotificationSink>) -> Self {
        Self {
            notifier,
            observed: HashMap::new(),
        }
    }

    fn observe(
        &mut self,
        conversation_id: ConversationId,
        status: NotificationStatus,
        focused: bool,
    ) {
        let previous = self.observed.insert(conversation_id, status);
        if focused || previous == Some(status) {
            return;
        }
        if let Some(body) = status.body() {
            self.notifier.notify(NotificationMessage {
                title: "Prompting Time".to_owned(),
                body: body.to_owned(),
            });
        }
    }

    fn forget(&mut self, conversation_id: ConversationId) {
        self.observed.remove(&conversation_id);
    }
}

impl AppState {
    pub(crate) async fn new(
        app_data_dir: PathBuf,
        notifier: Arc<dyn NotificationSink>,
    ) -> Arc<Self> {
        let host = Host::start(HostOptions {
            data_dir: app_data_dir,
            plugin_state_dir: PluginHostConfig::state_home_from_environment(),
            max_root_runs: MAX_CONCURRENT_ROOT_RUNS,
            codex_signed_in: codex_login_status().await.ok(),
            cli_dir: None,
        })
        .await;
        Self::with_host(host, notifier)
    }

    pub fn failed(diagnostic: StartupDiagnostic, plugins: Option<PluginHost>) -> Arc<Self> {
        Self::with_host(Host::failed(diagnostic, plugins), Arc::new(NoopNotifier))
    }

    /// A state without conversations whose execution settings use `execution`, for tests of the
    /// commands that read and change them.
    #[cfg(test)]
    pub(crate) fn for_execution_tests(
        plugins: Option<PluginHost>,
        execution: prompting_time_core::execution::Execution,
    ) -> Arc<Self> {
        Self::with_host(
            Host::new(Handler::new(None, Vec::new(), None, plugins, Ok(execution))),
            Arc::new(NoopNotifier),
        )
    }

    fn with_host(host: Host, notifier: Arc<dyn NotificationSink>) -> Arc<Self> {
        Arc::new(Self {
            host,
            event_task: Mutex::new(None),
            focused: AtomicBool::new(true),
            notifications: Mutex::new(NotificationTracker::new(notifier)),
        })
    }

    pub fn handler(&self) -> &Handler {
        self.host.handler()
    }

    /// Forwards the host's changes to the window. Only the first call does anything: a second
    /// would forward every change twice.
    pub fn start_event_forwarding<R: Runtime>(self: &Arc<Self>, app: AppHandle<R>) {
        let mut event_task = self
            .event_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if event_task.is_some() {
            return;
        }
        let mut changes = self.host.subscribe();
        let state = Arc::clone(self);
        let task = tauri::async_runtime::spawn(async move {
            let mut events = AppEventSequencer::new();
            let service = state.handler().core().ok();
            if let Some(service) = &service {
                state.resync_notifications(service, false).await;
            }
            loop {
                match changes.recv().await {
                    Ok(HostEvent::Changed(invalidation)) => {
                        let conversation_id = match &invalidation {
                            AppInvalidation::Conversation { conversation_id }
                            | AppInvalidation::Run {
                                conversation_id, ..
                            } => Some(*conversation_id),
                            AppInvalidation::Plugin { .. } => None,
                        };
                        events.emit(&app, invalidation);
                        if let Some(service) = &service
                            && let Some(conversation_id) = conversation_id
                            && let Ok(overview) =
                                service.load_conversation_overview(conversation_id).await
                        {
                            state.observe_notification(&overview, true);
                        }
                    }
                    Ok(HostEvent::Lagged) | Err(RecvError::Lagged(_)) => {
                        events.emit_reload(&app);
                        if let Some(service) = &service {
                            state.resync_notifications(service, true).await;
                        }
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });
        *event_task = Some(task);
    }

    fn observe_notification(&self, overview: &ConversationOverview, allow_notification: bool) {
        let mut notifications = self
            .notifications
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if overview.conversation.archived {
            notifications.forget(overview.conversation.id);
            return;
        }
        let status = match overview.rollup_status {
            Some(RollupStatus::NeedsAttention) => NotificationStatus::NeedsAttention,
            Some(RollupStatus::Failed) => NotificationStatus::Failed,
            Some(RollupStatus::Completed) => NotificationStatus::Completed,
            Some(RollupStatus::Interrupted) => NotificationStatus::Interrupted,
            Some(RollupStatus::Active) | None => NotificationStatus::Active,
        };
        notifications.observe(
            overview.conversation.id,
            status,
            !allow_notification || self.focused.load(Ordering::Acquire),
        );
    }

    async fn resync_notifications(&self, service: &PromptingTime, allow_notification: bool) {
        let mut cursor = None;
        let mut active_conversation_ids = HashSet::new();
        loop {
            let Ok(page) = service
                .list_conversation_overviews(cursor, NOTIFICATION_RESYNC_PAGE_SIZE)
                .await
            else {
                return;
            };
            for overview in page.items {
                active_conversation_ids.insert(overview.conversation.id);
                self.observe_notification(&overview, allow_notification);
            }
            let Some(next_cursor) = page.next_cursor else {
                self.notifications
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .observed
                    .retain(|conversation_id, _| active_conversation_ids.contains(conversation_id));
                return;
            };
            cursor = Some(next_cursor);
        }
    }

    pub fn set_focused(&self, focused: bool) {
        self.focused.store(focused, Ordering::Release);
    }

    pub async fn shutdown(&self) {
        let event_task = self
            .event_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(event_task) = event_task {
            event_task.abort();
            let _ = event_task.await;
        }
        self.host.shutdown().await;
    }
}

struct AppEventSequencer {
    next_sequence: u64,
}

impl AppEventSequencer {
    fn new() -> Self {
        Self { next_sequence: 1 }
    }

    fn next(&mut self, invalidation: AppInvalidation) -> AppEvent {
        let (sequence, reload_required) = self.take_sequence();
        if reload_required {
            return AppEvent::ReloadRequired {
                sequence: sequence.to_string(),
            };
        }
        match invalidation {
            AppInvalidation::Conversation { conversation_id } => AppEvent::ConversationChanged {
                sequence: sequence.to_string(),
                conversation_id: conversation_id.to_string(),
            },
            AppInvalidation::Run {
                conversation_id,
                run_id,
            } => AppEvent::RunChanged {
                sequence: sequence.to_string(),
                conversation_id: conversation_id.to_string(),
                run_id: run_id.to_string(),
            },
            AppInvalidation::Plugin { plugin, files } => AppEvent::PluginChanged {
                sequence: sequence.to_string(),
                plugin,
                files,
            },
        }
    }

    fn emit<R: Runtime>(&mut self, app: &AppHandle<R>, invalidation: AppInvalidation) {
        let _ = app.emit(APP_EVENT_NAME, self.next(invalidation));
    }

    fn emit_reload<R: Runtime>(&mut self, app: &AppHandle<R>) {
        let (sequence, _) = self.take_sequence();
        let _ = app.emit(
            APP_EVENT_NAME,
            AppEvent::ReloadRequired {
                sequence: sequence.to_string(),
            },
        );
    }

    fn take_sequence(&mut self) -> (u64, bool) {
        let sequence = self.next_sequence;
        if sequence == u64::MAX {
            self.next_sequence = 1;
            (sequence, true)
        } else {
            self.next_sequence = sequence + 1;
            (sequence, false)
        }
    }
}

async fn codex_login_status() -> Result<bool, ()> {
    let mut command = provider_command("codex");
    command.args(["login", "status"]).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(5), command.output())
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
    Ok(output.status.success())
}

#[cfg(test)]
mod tests {
    use prompting_time_core::router::Router;
    use prompting_time_core::store::Store;
    use prompting_time_core::workspace::WorkspaceManager;
    use tempfile::tempdir;

    use super::*;

    #[derive(Default)]
    struct FakeNotifier(Mutex<Vec<NotificationMessage>>);

    impl NotificationSink for FakeNotifier {
        fn notify(&self, message: NotificationMessage) {
            self.0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(message);
        }
    }

    #[test]
    fn background_notifications_are_terminal_actionable_and_deduplicated() {
        let notifier = Arc::new(FakeNotifier::default());
        let mut tracker = NotificationTracker::new(notifier.clone());
        let conversation_id = prompting_time_core::domain::ConversationId::new();

        tracker.observe(conversation_id, NotificationStatus::Active, false);
        tracker.observe(conversation_id, NotificationStatus::NeedsAttention, false);
        tracker.observe(conversation_id, NotificationStatus::NeedsAttention, false);
        tracker.observe(conversation_id, NotificationStatus::Completed, true);
        tracker.observe(conversation_id, NotificationStatus::Failed, false);
        tracker.observe(
            prompting_time_core::domain::ConversationId::new(),
            NotificationStatus::Completed,
            false,
        );

        assert_eq!(
            *notifier
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            vec![
                NotificationMessage {
                    title: "Prompting Time".to_owned(),
                    body: "Needs attention".to_owned(),
                },
                NotificationMessage {
                    title: "Prompting Time".to_owned(),
                    body: "Failed".to_owned(),
                },
                NotificationMessage {
                    title: "Prompting Time".to_owned(),
                    body: "Completed".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn notification_payload_is_limited_to_title_and_fixed_status() {
        let notifier = Arc::new(FakeNotifier::default());
        let mut tracker = NotificationTracker::new(notifier.clone());
        let conversation_id = prompting_time_core::domain::ConversationId::new();

        tracker.observe(conversation_id, NotificationStatus::Active, false);
        tracker.observe(conversation_id, NotificationStatus::Completed, false);

        let messages = notifier
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].title, "Prompting Time");
        assert_eq!(messages[0].body, "Completed");
    }

    #[test]
    fn notification_deduplication_survives_repeated_full_resyncs() {
        let notifier = Arc::new(FakeNotifier::default());
        let mut tracker = NotificationTracker::new(notifier.clone());
        let conversation_ids = (0..513)
            .map(|_| prompting_time_core::domain::ConversationId::new())
            .collect::<Vec<_>>();

        for conversation_id in &conversation_ids {
            tracker.observe(*conversation_id, NotificationStatus::Completed, false);
        }
        for conversation_id in &conversation_ids {
            tracker.observe(*conversation_id, NotificationStatus::Completed, false);
        }

        assert_eq!(
            notifier
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .len(),
            conversation_ids.len()
        );
    }

    #[tokio::test]
    async fn notification_resync_pages_beyond_one_sidebar_batch() {
        let temporary = tempdir().unwrap();
        let service = PromptingTime::new(
            Store::open_in_memory().await.unwrap(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            Vec::new(),
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let mut conversation_ids = Vec::new();
        for index in 0..201 {
            let conversation = service
                .create_conversation(prompting_time_core::app::ConversationRequest::projectless(
                    format!("notification resync {index}"),
                ))
                .await
                .unwrap();
            conversation_ids.push(conversation.id);
        }
        let notifier = Arc::new(FakeNotifier::default());
        let state = AppState::with_host(
            Host::new(Handler::new(None, Vec::new(), None, None, Err("HOME"))),
            notifier.clone(),
        );
        state.set_focused(false);

        state.resync_notifications(&service, false).await;

        assert_eq!(
            state
                .notifications
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .observed
                .len(),
            201
        );
        assert!(
            notifier
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_empty()
        );
        service.archive(conversation_ids[0]).await.unwrap();

        state.resync_notifications(&service, true).await;
        state.resync_notifications(&service, true).await;

        {
            let notifications = state
                .notifications
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert_eq!(notifications.observed.len(), 200);
            assert!(!notifications.observed.contains_key(&conversation_ids[0]));
        }
        assert!(
            notifier
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_empty()
        );
        service.shutdown().await.unwrap();
    }

    #[test]
    fn one_sequencer_orders_all_invalidation_sources() {
        let conversation_id = prompting_time_core::domain::ConversationId::new();
        let run_id = prompting_time_core::domain::RunId::new();
        let mut sequencer = AppEventSequencer::new();

        assert_eq!(
            sequencer.next(AppInvalidation::Conversation { conversation_id }),
            AppEvent::ConversationChanged {
                sequence: "1".to_owned(),
                conversation_id: conversation_id.to_string(),
            }
        );
        assert_eq!(
            sequencer.next(AppInvalidation::Run {
                conversation_id,
                run_id,
            }),
            AppEvent::RunChanged {
                sequence: "2".to_owned(),
                conversation_id: conversation_id.to_string(),
                run_id: run_id.to_string(),
            }
        );
        assert_eq!(
            sequencer.next(AppInvalidation::Plugin {
                plugin: "fixture-agent".to_owned(),
                files: Some(vec!["runs/run-1/drafts.json".to_owned()]),
            }),
            AppEvent::PluginChanged {
                sequence: "3".to_owned(),
                plugin: "fixture-agent".to_owned(),
                files: Some(vec!["runs/run-1/drafts.json".to_owned()]),
            }
        );
    }

    #[test]
    fn sequence_exhaustion_emits_reload_before_resetting_without_wrapping() {
        let conversation_id = prompting_time_core::domain::ConversationId::new();
        let mut sequencer = AppEventSequencer {
            next_sequence: u64::MAX,
        };

        assert_eq!(
            sequencer.next(AppInvalidation::Conversation { conversation_id }),
            AppEvent::ReloadRequired {
                sequence: u64::MAX.to_string(),
            }
        );
        assert_eq!(
            sequencer.next(AppInvalidation::Conversation { conversation_id }),
            AppEvent::ConversationChanged {
                sequence: "1".to_owned(),
                conversation_id: conversation_id.to_string(),
            }
        );
    }
}
