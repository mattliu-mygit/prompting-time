use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use prompting_time_core::ai_config::{AiConfig, Engine};
use prompting_time_core::app::{ConversationOverview, PromptingTime};
use prompting_time_core::domain::{ConversationId, RollupStatus};
use prompting_time_core::execution::{Execution, ExecutionPaths};
use prompting_time_core::plugins::{PluginHost, PluginHostConfig};
use prompting_time_core::providers::claude::ClaudeAdapter;
use prompting_time_core::providers::codex::CodexAdapter;
use prompting_time_core::providers::devin::DevinAdapter;
use prompting_time_core::providers::eevee::{
    EeveeAdapter, TRANSCRIPT_RETENTION, remove_old_transcripts,
};
use prompting_time_core::providers::{
    ApprovalResponse, ProviderAdapter, ProviderCapabilities, ProviderError, ProviderErrorCategory,
    ProviderHealth, ProviderId, ProviderInstallation, ProviderSession, ProviderTurn, ResumeSession,
    StartSession, TurnRequest, discover_provider, provider_command,
};
use prompting_time_core::router::Router;
use prompting_time_core::store::Store;
use prompting_time_core::workspace::WorkspaceManager;
use tauri::{AppHandle, Emitter, Runtime};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::commands::{APP_EVENT_NAME, AppEvent};

const DATABASE_FILE: &str = "prompting-time.sqlite3";
const PLUGINS_DIR: &str = "plugins";
/// Where eevee writes the transcripts of the chats that run on it, a week's worth
/// (`remove_old_transcripts` as Prompting Time opens).
const EEVEE_TRANSCRIPTS_DIR: &str = "eevee-transcripts";
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const STARTUP_RECOVERY_TIMEOUT: Duration = Duration::from_secs(10);
const STALE_RECOVERY_INTERVAL: Duration = Duration::from_secs(120);
/// How often Prompting Time removes the worktrees of chats archived longer than config.json's
/// archivedWorktreeDays, besides once as it opens.
const ARCHIVED_WORKTREE_SWEEP_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const NOTIFICATION_RESYNC_PAGE_SIZE: u32 = 200;

#[derive(Clone, Debug, Eq, PartialEq)]
enum AppInvalidation {
    Conversation {
        conversation_id: prompting_time_core::domain::ConversationId,
    },
    Run {
        conversation_id: prompting_time_core::domain::ConversationId,
        run_id: prompting_time_core::domain::RunId,
    },
    Plugin {
        plugin: String,
        files: Option<Vec<String>>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderDiagnostic {
    pub id: ProviderId,
    pub installed: bool,
    pub available: bool,
    pub version: Option<String>,
    pub diagnostic: Option<String>,
    pub action: Option<String>,
    pub capabilities: ProviderCapabilities,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StartupDiagnostic {
    pub code: &'static str,
    pub message: String,
    pub action: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("application services are unavailable")]
    Unavailable,
    #[error("plugins are unavailable")]
    PluginsUnavailable,
    /// `variable` is the environment variable that keeps eevee's paths from being found.
    #[error("execution settings are unavailable: {variable} isn't an absolute path")]
    ExecutionUnavailable { variable: &'static str },
}

pub struct AppState {
    service: Mutex<Option<Arc<PromptingTime>>>,
    providers: Vec<ProviderDiagnostic>,
    startup_diagnostic: Option<StartupDiagnostic>,
    shutting_down: AtomicBool,
    event_shutdown: watch::Sender<bool>,
    event_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    focused: AtomicBool,
    notifications: Mutex<NotificationTracker>,
    plugins: Option<PluginHost>,
    /// Where agent work runs; the environment variable at fault when eevee's paths can't be
    /// found, such as HOME when it isn't absolute.
    execution: Result<Execution, &'static str>,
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
    /// The state when conversations cannot start. Plugins, if their folder could be set up, still
    /// run.
    pub fn failed(diagnostic: StartupDiagnostic, plugins: Option<PluginHost>) -> Arc<Self> {
        let (event_shutdown, _) = watch::channel(false);
        Arc::new(Self {
            service: Mutex::new(None),
            providers: unavailable_provider_diagnostics(),
            startup_diagnostic: Some(diagnostic),
            shutting_down: AtomicBool::new(false),
            event_shutdown,
            event_task: Mutex::new(None),
            focused: AtomicBool::new(true),
            notifications: Mutex::new(NotificationTracker::new(Arc::new(NoopNotifier))),
            plugins,
            execution: execution(),
        })
    }

    /// A state without conversations whose execution settings use `execution`, for tests of the
    /// commands that read and change them.
    #[cfg(test)]
    pub(crate) fn for_execution_tests(
        plugins: Option<PluginHost>,
        execution: Execution,
    ) -> Arc<Self> {
        let (event_shutdown, _) = watch::channel(false);
        Arc::new(Self {
            service: Mutex::new(None),
            providers: unavailable_provider_diagnostics(),
            startup_diagnostic: None,
            shutting_down: AtomicBool::new(false),
            event_shutdown,
            event_task: Mutex::new(None),
            focused: AtomicBool::new(true),
            notifications: Mutex::new(NotificationTracker::new(Arc::new(NoopNotifier))),
            plugins,
            execution: Ok(execution),
        })
    }

    pub async fn initialize(app_data_dir: PathBuf) -> Arc<Self> {
        Self::initialize_with_notifier(app_data_dir, Arc::new(NoopNotifier)).await
    }

    pub(crate) async fn initialize_with_notifier(
        app_data_dir: PathBuf,
        notifier: Arc<dyn NotificationSink>,
    ) -> Arc<Self> {
        // Plugins stay unavailable when their folder cannot be set up; conversations work.
        let plugins = PluginHostConfig::from_environment(app_data_dir.join(PLUGINS_DIR))
            .and_then(|config| PluginHost::new(config).ok());
        Self::initialize_with_plugins(&app_data_dir, notifier, plugins).await
    }

    async fn initialize_with_plugins(
        app_data_dir: &Path,
        notifier: Arc<dyn NotificationSink>,
        plugins: Option<PluginHost>,
    ) -> Arc<Self> {
        match Self::try_initialize(app_data_dir).await {
            Ok((service, providers)) => Arc::new(Self {
                event_shutdown: watch::channel(false).0,
                service: Mutex::new(Some(Arc::new(service))),
                providers,
                startup_diagnostic: None,
                shutting_down: AtomicBool::new(false),
                event_task: Mutex::new(None),
                focused: AtomicBool::new(true),
                notifications: Mutex::new(NotificationTracker::new(notifier)),
                plugins,
                execution: execution(),
            }),
            Err(diagnostic) => Self::failed(diagnostic, plugins),
        }
    }

    async fn try_initialize(
        app_data_dir: &Path,
    ) -> Result<(PromptingTime, Vec<ProviderDiagnostic>), StartupDiagnostic> {
        let store = Store::open(&app_data_dir.join(DATABASE_FILE))
            .await
            .map_err(|_| StartupDiagnostic {
                code: "storage-error",
                message: "Prompting Time could not open its local conversation database."
                    .to_owned(),
                action: Some(
                    "Check that Application Support is writable, then restart Prompting Time."
                        .to_owned(),
                ),
            })?;

        let config = AiConfig::load(app_data_dir).map_err(|message| StartupDiagnostic {
            code: "config-error",
            message,
            action: Some(format!(
                "Fix {} in {}, then restart Prompting Time.",
                prompting_time_core::ai_config::CONFIG_FILE,
                app_data_dir.display()
            )),
        })?;
        let codex_installation = installation("codex", ProviderId::Codex).await;
        let mut adapters: Vec<Arc<dyn ProviderAdapter>> = Vec::new();
        let transcripts = app_data_dir.join(EEVEE_TRANSCRIPTS_DIR);
        if [ProviderId::Claude, ProviderId::Devin, ProviderId::Codex]
            .into_iter()
            .any(|provider| config.engine(provider) == Engine::Eevee)
        {
            remove_old_transcripts(&transcripts, TRANSCRIPT_RETENTION);
        }
        let codex = match &codex_installation {
            Ok(installation) => match codex_login_status().await {
                Ok(true) => match codex_adapter(&config, &transcripts).await {
                    Ok(adapter) => {
                        let capabilities = adapter.capabilities();
                        adapters.push(adapter);
                        available_diagnostic(installation, capabilities)
                    }
                    Err(ProviderError::Protocol { category })
                        if category
                            == prompting_time_core::providers::eevee::EEVEE_CODEX_VERSION_CATEGORY =>
                    {
                        unavailable_installed_diagnostic(
                            installation,
                            "Codex is older than the eevee engine runs.",
                            "Update Codex, or set engine.codex to \"native\" in config.json, then restart Prompting Time.".to_owned(),
                        )
                    }
                    Err(error) => unavailable_installed_diagnostic(
                        installation,
                        "Codex App Server could not be initialized.",
                        provider_action(error),
                    ),
                },
                Ok(false) => unavailable_installed_diagnostic(
                    installation,
                    "Codex is installed but is not authenticated.",
                    "Run `codex login`, then restart Prompting Time.".to_owned(),
                ),
                Err(()) => unavailable_installed_diagnostic(
                    installation,
                    "Codex authentication status could not be verified.",
                    "Run `codex login status`, then restart Prompting Time.".to_owned(),
                ),
            },
            Err(diagnostic) => diagnostic.clone(),
        };
        let claude_model = config.model(ProviderId::Claude).map(str::to_owned);
        let (claude_adapter, claude) = match config.engine(ProviderId::Claude) {
            Engine::Native => claude_provider(PathBuf::from("claude"), claude_model).await,
            Engine::Eevee => {
                provider_with(Arc::new(EeveeAdapter::claude(
                    PathBuf::from("claude"),
                    claude_model,
                    transcripts.clone(),
                )))
                .await
            }
        };
        adapters.push(claude_adapter);
        let devin_model = config.model(ProviderId::Devin).map(str::to_owned);
        let (devin_adapter, devin) = devin_provider(match config.engine(ProviderId::Devin) {
            Engine::Native => Arc::new(DevinAdapter::new(PathBuf::from("devin"), devin_model)),
            Engine::Eevee => Arc::new(EeveeAdapter::devin(
                PathBuf::from("devin"),
                devin_model,
                transcripts,
            )),
        })
        .await;
        adapters.push(devin_adapter);

        if !adapters
            .iter()
            .any(|adapter| adapter.id() == ProviderId::Codex)
        {
            adapters.push(Arc::new(UnavailableAdapter::new(
                ProviderId::Codex,
                codex.diagnostic.as_deref().unwrap_or("codex-unavailable"),
            )));
        }

        let app = PromptingTime::new(
            store,
            Router::with_default_provider(config.ai),
            WorkspaceManager::new(app_data_dir),
            adapters,
        )
        .map_err(|_| StartupDiagnostic {
            code: "runtime-error",
            message: "Prompting Time could not start its local run supervisor.".to_owned(),
            action: Some("Restart Prompting Time and inspect provider diagnostics.".to_owned()),
        })?
        .with_archived_worktree_ttl(config.archived_worktree_ttl());
        if !recover_or_shutdown(
            app.reconcile_startup(),
            STARTUP_RECOVERY_TIMEOUT,
            app.shutdown_with_grace(SHUTDOWN_TIMEOUT),
        )
        .await
        {
            return Err(StartupDiagnostic {
                code: "recovery-error",
                message: "Prompting Time could not reconcile unfinished local runs.".to_owned(),
                action: Some(
                    "Restart Prompting Time before submitting more work; existing data was retained."
                        .to_owned(),
                ),
            });
        }
        Ok((app, vec![codex, claude, devin]))
    }

    pub fn service(&self) -> Result<Arc<PromptingTime>, StateError> {
        self.service
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(StateError::Unavailable)
    }

    pub fn plugins(&self) -> Result<&PluginHost, StateError> {
        self.plugins.as_ref().ok_or(StateError::PluginsUnavailable)
    }

    pub fn execution(&self) -> Result<&Execution, StateError> {
        self.execution
            .as_ref()
            .map_err(|&variable| StateError::ExecutionUnavailable { variable })
    }

    pub fn providers(&self) -> &[ProviderDiagnostic] {
        &self.providers
    }

    pub fn startup_diagnostic(&self) -> Option<&StartupDiagnostic> {
        self.startup_diagnostic.as_ref()
    }

    /// Forwards conversation and plugin changes to the window and starts the installed plugins,
    /// which start even when conversations could not. Only the first call does anything: a second
    /// would forward every change twice and start the plugins again.
    pub fn start_event_forwarding<R: Runtime>(self: &Arc<Self>, app: AppHandle<R>) {
        let mut event_task = self
            .event_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if event_task.is_some() {
            return;
        }
        let service = self.service().ok();
        if service.is_none() && self.plugins.is_none() {
            return;
        }
        let mut changes = service.as_ref().map(|service| service.subscribe_changes());
        let mut plugin_changes = self.plugins.as_ref().map(PluginHost::subscribe);
        // Plugins start once the window can hear about them, as Prompting Time opens.
        let mut plugin_start = self
            .plugins
            .clone()
            .map(|plugins| Box::pin(async move { plugins.start_installed().await }));
        let mut shutdown = self.event_shutdown.subscribe();
        let state = Arc::clone(self);
        let task = tauri::async_runtime::spawn(async move {
            let mut events = AppEventSequencer::new();
            let first_recovery = tokio::time::Instant::now() + STALE_RECOVERY_INTERVAL;
            let mut recovery_ticks =
                tokio::time::interval_at(first_recovery, STALE_RECOVERY_INTERVAL);
            recovery_ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut recoveries = JoinSet::new();
            // The first tick is immediate, so the first sweep runs as Prompting Time opens.
            let mut sweep_ticks = tokio::time::interval(ARCHIVED_WORKTREE_SWEEP_INTERVAL);
            sweep_ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut sweeps = JoinSet::new();
            if let Some(service) = &service {
                state.resync_notifications(service, false).await;
            }
            loop {
                tokio::select! {
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            break;
                        }
                    }
                    _ = recovery_ticks.tick(), if recoveries.is_empty() => {
                        let Some(recovery_service) = service.clone() else {
                            continue;
                        };
                        recoveries.spawn(async move {
                            let _ = tokio::time::timeout(
                                STARTUP_RECOVERY_TIMEOUT,
                                recovery_service.reconcile_abandoned_dispatches(),
                            )
                            .await;
                        });
                    }
                    _ = recoveries.join_next(), if !recoveries.is_empty() => {}
                    _ = sweep_ticks.tick(), if sweeps.is_empty() => {
                        let Some(sweep_service) = service.clone() else {
                            continue;
                        };
                        // Each worktree it keeps records why; a failed sweep runs again next tick.
                        sweeps.spawn(async move {
                            let _ = sweep_service.remove_expired_worktrees().await;
                        });
                    }
                    _ = sweeps.join_next(), if !sweeps.is_empty() => {}
                    _ = async {
                        match &mut plugin_start {
                            Some(start) => start.await,
                            None => std::future::pending().await,
                        }
                    } => plugin_start = None,
                    change = async {
                        match &mut plugin_changes {
                            Some(changes) => changes.recv().await,
                            None => std::future::pending().await,
                        }
                    } => match change {
                        Ok(change) => events.emit(&app, AppInvalidation::Plugin {
                            plugin: change.plugin,
                            files: change.files,
                        }),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            events.emit_reload(&app);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            plugin_changes = None;
                        }
                    },
                    change = async {
                        match &mut changes {
                            Some(changes) => changes.recv().await,
                            None => std::future::pending().await,
                        }
                    } => match change {
                        Ok(change) => {
                            let invalidation = match change.run_id {
                                Some(run_id) => AppInvalidation::Run {
                                    conversation_id: change.conversation_id,
                                    run_id,
                                },
                                None => AppInvalidation::Conversation {
                                    conversation_id: change.conversation_id,
                                },
                            };
                            events.emit(&app, invalidation);
                            if let Some(service) = &service
                                && let Ok(overview) = service
                                    .load_conversation_overview(change.conversation_id)
                                    .await
                            {
                                state.observe_notification(&overview, true);
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            events.emit_reload(&app);
                            if let Some(service) = &service {
                                state.resync_notifications(service, true).await;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    },
                }
            }
            recoveries.abort_all();
            while recoveries.join_next().await.is_some() {}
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
        if self.shutting_down.swap(true, Ordering::AcqRel) {
            return;
        }
        self.event_shutdown.send_replace(true);
        let event_task = self
            .event_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(event_task) = event_task {
            let _ = finish_owned_task(event_task, SHUTDOWN_TIMEOUT).await;
        }
        let service = self
            .service
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let service_shutdown = async {
            if let Some(service) = service {
                let shutdown_service = Arc::clone(&service);
                let task =
                    tauri::async_runtime::spawn(async move { shutdown_service.shutdown().await });
                if !matches!(finish_owned_task(task, SHUTDOWN_TIMEOUT).await, Ok(Ok(()))) {
                    let _ = service.force_shutdown().await;
                }
            }
        };
        // Plugins stop the process groups Prompting Time started, within their own grace period.
        let plugin_shutdown = async {
            if let Some(plugins) = &self.plugins {
                plugins.shutdown().await;
            }
        };
        // A provider install stops its download or unpacking and removes its staging folder.
        let execution_shutdown = async {
            if let Ok(execution) = &self.execution {
                execution.shutdown().await;
            }
        };
        tokio::join!(service_shutdown, plugin_shutdown, execution_shutdown);
    }
}

/// Reads and changes eevee's config and providers where Golem and Whooper read them.
fn execution() -> Result<Execution, &'static str> {
    ExecutionPaths::from_environment().map(Execution::new)
}

async fn recover_or_shutdown<F, S>(recovery: F, deadline: Duration, shutdown: S) -> bool
where
    F: Future<Output = Result<usize, prompting_time_core::app::AppError>>,
    S: Future<Output = Result<(), prompting_time_core::app::AppError>>,
{
    if matches!(tokio::time::timeout(deadline, recovery).await, Ok(Ok(_))) {
        true
    } else {
        let _ = shutdown.await;
        false
    }
}

async fn finish_owned_task<T>(
    mut task: tauri::async_runtime::JoinHandle<T>,
    grace: Duration,
) -> Result<T, OwnedTaskError> {
    match tokio::time::timeout(grace, &mut task).await {
        Ok(result) => return result.map_err(|_| OwnedTaskError::Join),
        Err(_) => task.abort(),
    }
    let _ = task.await;
    Err(OwnedTaskError::TimedOut)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OwnedTaskError {
    TimedOut,
    Join,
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

struct UnavailableAdapter {
    id: ProviderId,
    category: String,
}

impl UnavailableAdapter {
    fn new(id: ProviderId, category: &str) -> Self {
        Self {
            id,
            category: category.to_owned(),
        }
    }

    fn rejected() -> ProviderError {
        ProviderError::NotDispatched {
            category: ProviderErrorCategory::Rejected,
        }
    }
}

#[async_trait::async_trait]
impl ProviderAdapter for UnavailableAdapter {
    fn id(&self) -> ProviderId {
        self.id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::default()
    }

    async fn health(&self) -> Result<ProviderHealth, ProviderError> {
        Ok(ProviderHealth::Unavailable {
            category: self.category.clone(),
        })
    }

    async fn start_session(&self, _: StartSession) -> Result<ProviderSession, ProviderError> {
        Err(Self::rejected())
    }

    async fn resume_session(
        &self,
        _: &str,
        _: ResumeSession,
    ) -> Result<ProviderSession, ProviderError> {
        Err(Self::rejected())
    }

    async fn start_turn(
        &self,
        _: &ProviderSession,
        _: TurnRequest,
    ) -> Result<ProviderTurn, ProviderError> {
        Err(Self::rejected())
    }

    async fn steer(&self, _: &ProviderSession, _: &str, _: &str) -> Result<(), ProviderError> {
        Err(Self::rejected())
    }

    async fn respond(
        &self,
        _: &ProviderSession,
        _: &str,
        _: ApprovalResponse,
    ) -> Result<(), ProviderError> {
        Err(Self::rejected())
    }

    async fn interrupt(&self, _: &ProviderSession, _: &str) -> Result<(), ProviderError> {
        Err(Self::rejected())
    }
}

async fn installation(
    binary: &str,
    id: ProviderId,
) -> Result<ProviderInstallation, ProviderDiagnostic> {
    discover_provider(binary, id)
        .await
        .map_err(|error| ProviderDiagnostic {
            id,
            installed: false,
            available: false,
            version: None,
            diagnostic: Some(format!(
                "{binary} is not installed or could not be inspected."
            )),
            action: Some(match error {
                ProviderError::NotInstalled { .. } => {
                    format!("Install {binary} and restart Prompting Time.")
                }
                _ => format!("Run `{binary} --version` in Terminal, then restart Prompting Time."),
            }),
            capabilities: ProviderCapabilities::default(),
        })
}

/// Codex's adapter on the engine config.json picks, its app-server started and initialized
/// within 10 s.
async fn codex_adapter(
    config: &AiConfig,
    transcripts: &Path,
) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
    let binary = PathBuf::from("codex");
    let model = config.model(ProviderId::Codex);
    let limit = Duration::from_secs(10);
    Ok(match config.engine(ProviderId::Codex) {
        Engine::Native => Arc::new(CodexAdapter::connect_with_model(binary, limit, model).await?),
        Engine::Eevee => Arc::new(
            EeveeAdapter::codex(
                binary,
                model.map(str::to_owned),
                transcripts.to_path_buf(),
                limit,
            )
            .await?,
        ),
    })
}

async fn claude_provider(
    binary: PathBuf,
    model: Option<String>,
) -> (Arc<dyn ProviderAdapter>, ProviderDiagnostic) {
    provider_with(Arc::new(ClaudeAdapter::with_model(binary, model))).await
}

/// Claude's provider on `adapter`, either engine's, by its health.
async fn provider_with(
    adapter: Arc<dyn ProviderAdapter>,
) -> (Arc<dyn ProviderAdapter>, ProviderDiagnostic) {
    let health = adapter.health().await;
    if let Ok(ProviderHealth::Healthy { version }) = &health {
        let diagnostic = available_diagnostic(
            &ProviderInstallation {
                id: ProviderId::Claude,
                installed: true,
                version: Some(version.clone()),
                diagnostic: None,
            },
            adapter.capabilities(),
        );
        return (adapter, diagnostic);
    }
    let category = match &health {
        Ok(ProviderHealth::Unavailable { category }) => category.as_str(),
        _ => "claude-inspection-failed",
    };
    let (installed, message, action) = match category {
        "claude-requires-major-2-version-2.1.205-or-newer" => (
            true,
            "Claude Code requires major 2, version 2.1.205 or newer.",
            "Update to a supported Claude Code version, then restart Prompting Time.",
        ),
        prompting_time_core::providers::eevee::EEVEE_VERSION_CATEGORY => (
            true,
            "Claude Code is older than the eevee engine runs.",
            "Update Claude Code (`claude update`), or set engine.claude to \"native\" in config.json, then restart Prompting Time.",
        ),
        "claude-login-required-run-claude-auth-login" => (
            true,
            "Claude Code is installed but is not authenticated.",
            "Run `claude auth login`, then restart Prompting Time.",
        ),
        "claude-auth-status-unavailable-run-claude-auth-login" => (
            true,
            "Claude Code authentication status could not be verified.",
            "Run `claude auth status --json` and `claude auth login`, then restart Prompting Time.",
        ),
        _ => (
            false,
            "Claude Code is not installed or could not be inspected.",
            "Install Claude Code and verify `claude --version`, then restart Prompting Time.",
        ),
    };
    let diagnostic = unavailable_installed_diagnostic(
        &ProviderInstallation {
            id: ProviderId::Claude,
            installed,
            version: None,
            diagnostic: None,
        },
        message,
        action.into(),
    );
    (
        Arc::new(UnavailableAdapter::new(ProviderId::Claude, category)),
        diagnostic,
    )
}

/// Devin's provider on `adapter`, either engine's, by its health.
async fn devin_provider(
    adapter: Arc<dyn ProviderAdapter>,
) -> (Arc<dyn ProviderAdapter>, ProviderDiagnostic) {
    let health = adapter.health().await;
    if let Ok(ProviderHealth::Healthy { version }) = &health {
        let diagnostic = available_diagnostic(
            &ProviderInstallation {
                id: ProviderId::Devin,
                installed: true,
                version: Some(version.clone()),
                diagnostic: None,
            },
            adapter.capabilities(),
        );
        return (adapter, diagnostic);
    }
    let category = match &health {
        Ok(ProviderHealth::Unavailable { category }) => category.as_str(),
        _ => "devin-inspection-failed",
    };
    let (installed, message, action) = match category {
        "devin-login-required-run-devin-auth-login" => (
            true,
            "Devin is installed but is not signed in.",
            "Run `devin auth login`, then restart Prompting Time.",
        ),
        "devin-auth-status-unavailable-run-devin-auth-login" => (
            true,
            "Devin's sign-in could not be verified.",
            "Run `devin auth status` and `devin auth login`, then restart Prompting Time.",
        ),
        prompting_time_core::providers::eevee::EEVEE_DEVIN_VERSION_CATEGORY => (
            true,
            "Devin is older than the eevee engine runs.",
            "Update Devin (`devin update`), or set engine.devin to \"native\" in config.json, then restart Prompting Time.",
        ),
        _ => (
            false,
            "Devin is not installed or could not be inspected.",
            "Install Devin and verify `devin --version`, then restart Prompting Time.",
        ),
    };
    let diagnostic = unavailable_installed_diagnostic(
        &ProviderInstallation {
            id: ProviderId::Devin,
            installed,
            version: None,
            diagnostic: None,
        },
        message,
        action.into(),
    );
    (
        Arc::new(UnavailableAdapter::new(ProviderId::Devin, category)),
        diagnostic,
    )
}

fn available_diagnostic(
    installation: &ProviderInstallation,
    capabilities: ProviderCapabilities,
) -> ProviderDiagnostic {
    ProviderDiagnostic {
        id: installation.id,
        installed: installation.installed,
        available: true,
        version: installation.version.clone(),
        diagnostic: None,
        action: None,
        capabilities,
    }
}

fn unavailable_installed_diagnostic(
    installation: &ProviderInstallation,
    diagnostic: &str,
    action: String,
) -> ProviderDiagnostic {
    ProviderDiagnostic {
        id: installation.id,
        installed: installation.installed,
        available: false,
        version: installation.version.clone(),
        diagnostic: Some(diagnostic.to_owned()),
        action: Some(action),
        capabilities: ProviderCapabilities::default(),
    }
}

fn provider_action(error: ProviderError) -> String {
    match error {
        ProviderError::Protocol { .. } | ProviderError::NotDispatched { .. } => {
            "Update Codex and verify authentication, then restart Prompting Time.".to_owned()
        }
        _ => "Run `codex --version` and `codex login status`, then restart Prompting Time."
            .to_owned(),
    }
}

fn unavailable_provider_diagnostics() -> Vec<ProviderDiagnostic> {
    [ProviderId::Codex, ProviderId::Claude, ProviderId::Devin]
        .into_iter()
        .map(|id| ProviderDiagnostic {
            id,
            installed: false,
            available: false,
            version: None,
            diagnostic: Some(
                "Provider discovery was skipped because application initialization failed."
                    .to_owned(),
            ),
            action: Some("Resolve the startup diagnostic and restart Prompting Time.".to_owned()),
            capabilities: ProviderCapabilities::default(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicUsize;

    use tempfile::tempdir;

    use super::*;

    /// Quitting stops a provider install in progress: its download's process group is stopped and
    /// the staging folder it was writing is removed. The downloader is a stand-in script.
    #[tokio::test]
    async fn quitting_stops_a_provider_install_and_removes_its_staging_folder() {
        let directory = tempdir().unwrap();
        let providers = directory.path().join("providers");
        fs::create_dir_all(&providers).unwrap();
        let started = directory.path().join("download.started");
        let downloader = directory.path().join("slow-curl");
        fs::write(
            &downloader,
            format!(
                "#!/bin/sh\ntouch '{}'\nsleep 600 &\nwait\n",
                started.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&downloader, fs::Permissions::from_mode(0o700)).unwrap();
        let state = AppState::for_execution_tests(
            None,
            Execution::new(ExecutionPaths {
                config: directory.path().join("config.toml"),
                providers_dir: providers.clone(),
                downloader,
                check_like_eevee: false,
            }),
        );

        let install = state.execution().unwrap().install_provider(
            prompting_time_core::plugins::PluginSource::Release {
                url: "https://example.test/fake-provider.tar.gz".to_owned(),
                sha256: "a".repeat(64),
            },
        );
        let quit = async {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(providers.join(".staging").exists());
            state.shutdown().await;
        };
        let (installed, ()) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(install, quit)
        })
        .await
        .expect("quitting stops the install");

        assert!(
            matches!(
                installed,
                Err(prompting_time_core::execution::ExecutionError::Quitting)
            ),
            "{installed:?}"
        );
        assert!(!providers.join(".staging").exists());
    }

    #[tokio::test]
    async fn claude_registration_uses_adapter_health_and_exposes_supported_capabilities() {
        let directory = tempdir().unwrap();
        let binary = directory.path().join("claude-fixture");
        fs::write(&binary, "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '2.1.205 (Claude Code)'; else echo '{\"loggedIn\":true,\"account\":\"PRIVATE\"}'; fi\n").unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let (adapter, diagnostic) = claude_provider(binary, None).await;
        assert!(diagnostic.available);
        assert!(diagnostic.installed);
        assert_eq!(diagnostic.version.as_deref(), Some("2.1.205"));
        assert_eq!(diagnostic.capabilities, adapter.capabilities());
        for capability in [
            prompting_time_core::providers::ProviderCapability::Streaming,
            prompting_time_core::providers::ProviderCapability::DeferredApproval,
            prompting_time_core::providers::ProviderCapability::Interruption,
            prompting_time_core::providers::ProviderCapability::Resume,
            prompting_time_core::providers::ProviderCapability::ChildAgents,
        ] {
            assert!(diagnostic.capabilities.supports(capability));
        }
        assert!(
            !diagnostic
                .capabilities
                .supports(prompting_time_core::providers::ProviderCapability::Steering)
        );
        assert!(matches!(
            adapter.health().await.unwrap(),
            ProviderHealth::Healthy { .. }
        ));
    }

    #[tokio::test]
    async fn claude_registration_unavailable_diagnostics_are_actionable_and_private() {
        let directory = tempdir().unwrap();
        let binary = directory.path().join("claude-fixture");
        for (version, auth, installed, expected, action) in [
            (None, "", false, "could not be inspected", "--version"),
            (
                Some("2.1.204"),
                r#"{"loggedIn":true}"#,
                true,
                "2.1.205",
                "Update",
            ),
            (
                Some("3.0.0"),
                r#"{"loggedIn":true}"#,
                true,
                "major 2",
                "Update",
            ),
            (
                Some("2.1.205"),
                r#"{"loggedIn":false,"account":"PRIVATE"}"#,
                true,
                "not authenticated",
                "auth login",
            ),
            (
                Some("2.1.205"),
                r#"{"account":"PRIVATE"}"#,
                true,
                "could not be verified",
                "auth status",
            ),
            (
                Some("2.1.205"),
                "PRIVATE malformed",
                true,
                "could not be verified",
                "auth status",
            ),
        ] {
            if let Some(version) = version {
                fs::write(&binary, format!("#!/bin/sh\nif [ \"$1\" = --version ]; then echo '{version}'; else echo '{auth}'; fi\n")).unwrap();
                fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
            }
            let (adapter, diagnostic) = claude_provider(binary.clone(), None).await;
            assert!(!diagnostic.available);
            assert_eq!(diagnostic.installed, installed);
            assert!(
                diagnostic.diagnostic.as_deref().unwrap().contains(expected),
                "{diagnostic:?}"
            );
            assert!(diagnostic.action.as_deref().unwrap().contains(action));
            assert!(!format!("{diagnostic:?}").contains("PRIVATE"));
            assert_eq!(adapter.capabilities(), ProviderCapabilities::default());
            assert!(matches!(
                adapter.health().await.unwrap(),
                ProviderHealth::Unavailable { .. }
            ));
        }
    }

    struct LiveTask(Arc<AtomicUsize>);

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

    impl Drop for LiveTask {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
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
        let (event_shutdown, _) = watch::channel(false);
        let state = AppState {
            service: Mutex::new(None),
            providers: Vec::new(),
            startup_diagnostic: None,
            shutting_down: AtomicBool::new(false),
            event_shutdown,
            event_task: Mutex::new(None),
            focused: AtomicBool::new(false),
            notifications: Mutex::new(NotificationTracker::new(notifier.clone())),
            plugins: None,
            execution: Err("HOME"),
        };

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

    #[tokio::test]
    async fn owned_task_shutdown_waits_for_graceful_completion() {
        let live = Arc::new(AtomicUsize::new(1));
        let guard = LiveTask(Arc::clone(&live));
        let task = tauri::async_runtime::spawn(async move {
            let _guard = guard;
        });

        let result = finish_owned_task(task, Duration::from_secs(1)).await;

        assert!(result.is_ok());
        assert_eq!(live.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn startup_recovery_deadline_runs_and_awaits_owned_fallback() {
        let live = Arc::new(AtomicUsize::new(1));
        let fallback_ran = Arc::new(AtomicBool::new(false));
        let guard = LiveTask(Arc::clone(&live));
        let observed_fallback = Arc::clone(&fallback_ran);
        let recovered = recover_or_shutdown(
            std::future::pending::<Result<usize, prompting_time_core::app::AppError>>(),
            Duration::from_millis(1),
            async move {
                let _guard = guard;
                observed_fallback.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .await;

        assert!(!recovered);
        assert!(fallback_ran.load(Ordering::SeqCst));
        assert_eq!(live.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn owned_task_shutdown_aborts_and_awaits_after_grace_expires() {
        let live = Arc::new(AtomicUsize::new(1));
        let guard = LiveTask(Arc::clone(&live));
        let task = tauri::async_runtime::spawn(async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        });

        let result = finish_owned_task(task, Duration::from_millis(10)).await;

        assert!(matches!(result, Err(OwnedTaskError::TimedOut)));
        assert_eq!(live.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn owned_task_shutdown_preserves_inner_errors_and_join_failures() {
        let inner_error = tauri::async_runtime::spawn(async {
            Err::<(), _>(prompting_time_core::app::AppError::EmptySubmission)
        });
        assert!(matches!(
            finish_owned_task(inner_error, Duration::from_secs(1)).await,
            Ok(Err(prompting_time_core::app::AppError::EmptySubmission))
        ));

        let panic = tauri::async_runtime::spawn(async { panic!("fixture panic") });
        assert!(matches!(
            finish_owned_task(panic, Duration::from_secs(1)).await,
            Err(OwnedTaskError::Join)
        ));
    }

    #[tokio::test]
    async fn initialization_failure_is_preserved_for_bootstrap() {
        let temporary = tempdir().unwrap();
        let not_a_directory = temporary.path().join("file");
        fs::write(&not_a_directory, "fixture").unwrap();

        let state = AppState::initialize(not_a_directory).await;

        assert!(state.service().is_err());
        assert_eq!(
            state.startup_diagnostic().map(|error| error.code),
            Some("storage-error")
        );
        assert_eq!(state.providers().len(), 3);
    }

    #[tokio::test]
    async fn an_invalid_config_file_stops_conversations_and_says_what_is_wrong() {
        let temporary = tempdir().unwrap();
        fs::write(temporary.path().join("config.json"), r#"{"ai":"gemini"}"#).unwrap();

        let state = AppState::initialize(temporary.path().to_path_buf()).await;

        assert!(state.service().is_err());
        let diagnostic = state.startup_diagnostic().unwrap();
        assert_eq!(diagnostic.code, "config-error");
        assert!(
            diagnostic.message.contains("\"gemini\""),
            "{}",
            diagnostic.message
        );
    }

    #[tokio::test]
    async fn installed_plugins_start_when_the_conversation_service_fails() {
        let temporary = tempdir().unwrap();
        let app_data_dir = temporary.path().join("app");
        // A folder where the database file belongs keeps the conversation service from starting.
        fs::create_dir_all(app_data_dir.join(DATABASE_FILE)).unwrap();
        let plugin = temporary.path().join("plugin");
        fs::create_dir_all(plugin.join("bin")).unwrap();
        fs::write(
            plugin.join("prompting-time-plugin.json"),
            serde_json::json!({
                "manifest_version": 1,
                "name": "fixture-agent",
                "title": "Fixture agent",
                "version": "0.1.0",
                "description": "An invented background agent.",
                "start": ["bin/fixture-run"],
                "prerequisites": [],
                "page": { "entry": "page/index.html", "protocol": 2 },
                "settings": "settings.json",
                "actions": []
            })
            .to_string(),
        )
        .unwrap();
        fs::write(plugin.join("settings.json"), "{}").unwrap();
        let run = plugin.join("bin/fixture-run");
        fs::write(&run, "#!/bin/sh\nexec sleep 600\n").unwrap();
        fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).unwrap();
        let config = || PluginHostConfig {
            plugins_dir: app_data_dir.join(PLUGINS_DIR),
            state_home: temporary.path().join("state"),
            downloader: PathBuf::from("/usr/bin/false"),
        };
        // Installing starts the plugin; stopping this host leaves it installed and not running.
        let installer = PluginHost::new(config()).unwrap();
        installer
            .install(prompting_time_core::plugins::PluginSource::Folder { path: plugin })
            .await
            .unwrap();
        installer.shutdown().await;

        let state = AppState::initialize_with_plugins(
            &app_data_dir,
            Arc::new(NoopNotifier),
            Some(PluginHost::new(config()).unwrap()),
        )
        .await;
        assert!(state.service().is_err());
        assert_eq!(
            state.startup_diagnostic().map(|error| error.code),
            Some("storage-error")
        );
        let app = tauri::test::mock_app();
        state.start_event_forwarding(app.handle().clone());

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let plugins = state.plugins().unwrap().list().await;
            if matches!(
                plugins[0].process,
                prompting_time_core::plugins::PluginProcess::Started { .. }
            ) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the installed plugin never started: {:?}",
                plugins[0].process
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        state.shutdown().await;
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

    #[tokio::test]
    async fn unavailable_providers_remain_visible_to_routing() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let adapters: Vec<Arc<dyn ProviderAdapter>> = vec![
            Arc::new(UnavailableAdapter::new(
                ProviderId::Codex,
                "not-authenticated",
            )),
            Arc::new(UnavailableAdapter::new(ProviderId::Claude, "protocol-gate")),
        ];
        let app = PromptingTime::new(
            store,
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            adapters,
        )
        .unwrap();
        let conversation = app
            .create_conversation(prompting_time_core::app::ConversationRequest::projectless(
                "routing fixture",
            ))
            .await
            .unwrap();

        let error = match app
            .submit(prompting_time_core::app::SubmitRequest {
                context_budget: None,
                thinking: None,
                command_id: "command-1".to_owned(),
                conversation_id: conversation.id,
                content: "hello".to_owned(),
                provider_override: None,
            })
            .await
        {
            Ok(_) => panic!("unavailable providers must not receive a turn"),
            Err(error) => error,
        };

        assert!(matches!(
            error,
            prompting_time_core::app::AppError::Routing(
                prompting_time_core::router::RoutingError::NoEligibleProviders { evaluations }
            ) if evaluations.len() == 2
        ));
    }
}
