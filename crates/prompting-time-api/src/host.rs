use crate::moving::SessionPlace;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use prompting_time_core::ai_config::AiConfig;
use prompting_time_core::app::PromptingTime;
use prompting_time_core::execution::{Execution, ExecutionPaths};
use prompting_time_core::plugins::{PluginHost, PluginHostConfig, StorageHelperConfig};
use prompting_time_core::providers::eevee::{
    EeveeAdapter, Sandboxes, TRANSCRIPT_RETENTION, remove_old_transcripts,
};
use prompting_time_core::providers::{
    ApprovalResponse, ProviderAdapter, ProviderCapabilities, ProviderError, ProviderErrorCategory,
    ProviderHealth, ProviderId, ProviderInstallation, ProviderSession, ProviderTurn, ResumeSession,
    StartSession, TurnRequest, discover_provider, withhold_from_providers,
};
use prompting_time_core::router::Router;
use prompting_time_core::store::{CheckpointedFile, Store};
use prompting_time_core::workspace::WorkspaceManager;
use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::{OwnedRwLockWriteGuard, broadcast, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::handler::RefusingChanges;
use crate::{CommandError, Handler, ProviderDiagnostic, StartupDiagnostic, StateError};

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
const EVENT_CHANNEL_CAPACITY: usize = 256;
/// How long `Host::hold_writes_to_replace` waits for interrupted turns to record it: a CLI confirms an
/// interrupt within seconds, and Codex's grace is 30.
const INTERRUPT_GRACE: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum AppInvalidation {
    Conversation {
        #[specta(type = String)]
        conversation_id: prompting_time_core::domain::ConversationId,
    },
    Run {
        #[specta(type = String)]
        conversation_id: prompting_time_core::domain::ConversationId,
        #[specta(type = String)]
        run_id: prompting_time_core::domain::RunId,
    },
    Plugin {
        plugin: String,
        files: Option<Vec<String>>,
    },
    /// The cloud's secrets: a row, a status, or a refresh due.
    Secrets,
}

pub struct HostOptions {
    pub data_dir: PathBuf,
    /// The XDG state home plugins keep their state under; None leaves plugins unavailable.
    pub plugin_state_dir: Option<PathBuf>,
    /// The XDG cache home plugins keep what they can make again under; None leaves plugins
    /// unavailable.
    pub plugin_cache_dir: Option<PathBuf>,
    /// Variables of this process's environment that plugin commands
    /// (`PluginHostConfig::withheld_variables`) and the agent CLIs (`withhold_from_providers`)
    /// don't get. Withholding keeps them out of what those log or hand their children; it isn't a
    /// boundary while they run as this process's user, who can read them from /proc.
    pub withheld_variables: &'static [&'static str],
    /// Whether each plugin runs as a user of its own (`PluginHostConfig::plugin_users`), as on the
    /// cloud instance; false on the Mac.
    pub plugin_users: bool,
    /// The file the cloud instance keeps the Forge key in for its CoreWeave provider and the
    /// plugins the user allows `forge_key` (`prompting_time_core::forge_key`); None on the Mac.
    pub forge_key_file: Option<PathBuf>,
    /// The storage helper for plugins the user allows `machine_storage`
    /// (`PluginHostConfig::storage_helper`), with plugin users; the host adds the database and its
    /// `-wal`, `-journal`, and `-shm` files to what it keeps. None on the Mac.
    pub storage_helper: Option<StorageHelperConfig>,
    pub max_root_runs: usize,
    /// What `codex login status` said: whether Codex is signed in, or None when it couldn't tell.
    pub codex_signed_in: Option<bool>,
    /// The folder holding the `claude`, `codex` and `devin` the host runs, such as a test's
    /// stand-ins; None finds them on PATH.
    pub cli_dir: Option<PathBuf>,
    /// What Claude's health check says, at the start and before each turn, taken as said instead
    /// of starting the `claude` it checks: for a test whose stand-in a loaded machine can't start
    /// within the check's 5 s. None, as in the app, runs the check.
    pub claude_health: Option<ProviderHealth>,
    /// Where the cloud instance's agents run: each Claude and Codex chat in a sandbox of its own,
    /// and no agent as a process of the instance: a chat on a repo starts from its dependency
    /// store, and a chat on a folder is refused, as are each CLI's turns until its login is
    /// saved. None on the Mac, whose agents run as today and a chat on a repo is refused.
    pub sandboxes: Option<Sandboxes>,
    /// The home the agent CLIs keep their sessions in, which a move packs a chat's from and
    /// unpacks one into: a test's own; None is `$HOME` (Codex's `CODEX_HOME`, else `~/.codex`).
    /// With `sandboxes`, moves use the sandboxes' session archives instead.
    pub cli_home: Option<PathBuf>,
    /// Where the cloud instance saves Matt's secrets (`PT_FORGE_KEY`); None on the Mac, where
    /// secrets requests are refused.
    pub forge: Option<prompting_time_core::forge::Forge>,
}

/// Why Devin doesn't run on the cloud instance, where nothing runs but in a sandbox: eevee runs
/// Devin's sessions there only at `auto` and `full`, and Prompting Time's chats run at `ask`.
const DEVIN_ASKS_ONLY_HERE: &str = "devin-asks-before-commands-only-on-the-mac";
/// The CLIs whose chats run in the cloud instance's sandboxes, by the name a saved login has, in
/// the order the Mac lists them.
const IN_SANDBOXES: [(ProviderId, &str); 2] =
    [(ProviderId::Codex, "codex"), (ProviderId::Claude, "claude")];

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(tag = "event", content = "change", rename_all = "snake_case")]
pub enum HostEvent {
    Changed(AppInvalidation),
    Lagged,
}

/// What `Host::hold_writes` returns: until it's dropped, the requests that change the data folder
/// wait, or, from `Host::hold_writes_to_replace`, are refused with plugin actions.
pub struct WriteHold {
    /// Dropped before `_changes`, so a request arriving as a failed replacement lets go waits
    /// for the lock rather than being refused.
    _refusing: Option<RefusingChanges>,
    _changes: OwnedRwLockWriteGuard<()>,
    core: Option<Arc<PromptingTime>>,
    database: Option<CheckpointedFile>,
}

impl WriteHold {
    /// Checkpoints the database into its file and keeps the file as it is until the hold is
    /// dropped, so a copy of the data folder taken meanwhile holds the whole database
    /// (`Store::checkpoint`).
    pub async fn checkpoint(&mut self) -> Result<(), CommandError> {
        let core = self.core.as_ref().ok_or(StateError::Unavailable)?;
        // An earlier checkpoint's read would keep this one from emptying the log.
        self.database = None;
        self.database = Some(core.checkpoint_database().await?);
        Ok(())
    }
}

pub struct Host {
    handler: Handler,
    events: broadcast::Sender<HostEvent>,
    first_subscriber: Mutex<Option<broadcast::Receiver<HostEvent>>>,
    shutting_down: AtomicBool,
    loop_shutdown: watch::Sender<bool>,
    loop_task: Mutex<Option<JoinHandle<()>>>,
}

impl Host {
    pub async fn start(options: HostOptions) -> Host {
        withhold_from_providers(options.withheld_variables);
        // Plugins read eevee's config, which says where their jobs run, and the providers it names.
        let eevee_paths = ExecutionPaths::from_environment()
            .ok()
            .filter(|_| options.plugin_users)
            .map(|paths| [paths.config, paths.providers_dir]);
        // Plugins stay unavailable when their folder cannot be set up; conversations work.
        let homes = options
            .plugin_state_dir
            .clone()
            .zip(options.plugin_cache_dir.clone());
        let plugins = homes.and_then(|(state_home, cache_home)| {
            PluginHost::new(PluginHostConfig {
                withheld_variables: options.withheld_variables,
                plugin_users: options.plugin_users,
                readable: eevee_paths.into_iter().flatten().collect(),
                forge_key_file: options.forge_key_file.clone(),
                storage_helper: options.storage_helper.clone().map(|mut helper| {
                    let database = options.data_dir.join(DATABASE_FILE);
                    helper.protected.push(database.clone());
                    for suffix in ["-wal", "-journal", "-shm"] {
                        let mut name = database.clone().into_os_string();
                        name.push(suffix);
                        helper.protected.push(name.into());
                    }
                    helper
                }),
                ..PluginHostConfig::new(options.data_dir.join(PLUGINS_DIR), state_home, cache_home)
            })
            .ok()
        });
        let execution = execution(options.forge_key_file.clone(), options.plugin_users);
        let host = match try_initialize(&options).await {
            Ok((service, providers)) => {
                let mut handler = Handler::new(Some(service), providers, None, plugins, execution);
                handler.sessions = match &options.sandboxes {
                    Some(sandboxes) => SessionPlace::Archives(sandboxes.sessions.clone()),
                    None => SessionPlace::Home(options.cli_home.clone()),
                };
                handler.cli_dir = options.cli_dir.clone();
                handler.forge = options.forge.clone();
                handler.server_secrets = options.withheld_variables;
                Self::new(handler)
            }
            Err(diagnostic) => Self::failed_with(diagnostic, plugins, execution),
        };
        host.start_loops();
        host
    }

    /// A host whose conversations cannot start. Plugins, if their folder could be set up, still
    /// run.
    pub fn failed(diagnostic: StartupDiagnostic, plugins: Option<PluginHost>) -> Host {
        Self::failed_with(diagnostic, plugins, execution(None, false))
    }

    fn failed_with(
        diagnostic: StartupDiagnostic,
        plugins: Option<PluginHost>,
        execution: Result<Execution, &'static str>,
    ) -> Host {
        Self::new(Handler::new(
            None,
            unavailable_provider_diagnostics(),
            Some(diagnostic),
            plugins,
            execution,
        ))
    }

    /// A host around `handler` that runs no background loops.
    pub fn new(handler: Handler) -> Host {
        let (events, first_subscriber) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Host {
            handler,
            events,
            first_subscriber: Mutex::new(Some(first_subscriber)),
            shutting_down: AtomicBool::new(false),
            loop_shutdown: watch::channel(false).0,
            loop_task: Mutex::new(None),
        }
    }

    pub fn handler(&self) -> &Handler {
        &self.handler
    }

    /// Waits for the requests changing the data folder that are running to finish, such as a
    /// conversation's change, a plugin's install or start, or execution settings, then holds the
    /// next ones until the returned hold is dropped. Running turns keep going and keep writing to
    /// the database, which `WriteHold::checkpoint` allows for. Plugin actions aren't held, and
    /// plugins keep running: a snapshot can catch a plugin's state file halfway through a write
    /// unless the plugin writes it whole (a temporary file renamed into place), and between two
    /// files it writes together. Pause plugins here if a restored plugin is ever found with torn
    /// state. Replacing the instance stops them once writes are held (the server's
    /// `Upkeep::replace`).
    pub async fn hold_writes(&self) -> WriteHold {
        WriteHold {
            _refusing: None,
            _changes: self.handler.hold_changes().await,
            core: self.handler.core().ok(),
            database: None,
        }
    }

    /// For a replacement, which can take an hour: lets the turns running or queued end within
    /// `turns_wait`, then interrupts the rest through the core's own interrupt, so a snapshot taken
    /// next records how each ended rather than a turn that goes on here after it; then holds writes
    /// as `hold_writes` does. Answers the hold and how many turns it interrupted. Meanwhile the
    /// requests that change a conversation, those already waiting included, are answered at once
    /// with "cloud-restarting" rather than wait, so a client hears to try again soon, which reaches
    /// the successor; until the hold, answers to approvals and interrupts still run, since a turn
    /// waiting on one could otherwise only end interrupted. From the hold, every request changing
    /// the data folder and every plugin action is refused too.
    pub async fn hold_writes_to_replace(&self, turns_wait: Duration) -> (WriteHold, usize) {
        let refusing = self.handler.refuse_changes();
        let interrupted = match self.handler.core() {
            Ok(core) => core.settle_runs(turns_wait, INTERRUPT_GRACE).await,
            Err(_) => 0,
        };
        refusing.hold();
        let hold = WriteHold {
            _refusing: Some(refusing),
            ..self.hold_writes().await
        };
        (hold, interrupted)
    }

    /// The host's changes. The first subscriber also gets those since the host started, such as
    /// the installed plugins starting.
    pub fn subscribe(&self) -> broadcast::Receiver<HostEvent> {
        self.first_subscriber
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
            .unwrap_or_else(|| self.events.subscribe())
    }

    /// Forwards conversation and plugin changes to subscribers and starts the installed plugins,
    /// which start even when conversations could not.
    fn start_loops(&self) {
        let service = self.handler.core().ok();
        let plugins = self.handler.plugins().ok();
        if service.is_none() && plugins.is_none() {
            return;
        }
        let mut changes = service.as_ref().map(|service| service.subscribe_changes());
        let mut plugin_changes = plugins.map(PluginHost::subscribe);
        let mut secrets = self.handler.secrets.subscribe();
        // Plugins start once the window can hear about them, as Prompting Time opens.
        let mut plugin_start = plugins
            .cloned()
            .map(|plugins| Box::pin(async move { plugins.start_installed().await }));
        let mut shutdown = self.loop_shutdown.subscribe();
        let events = self.events.clone();
        let task = tokio::spawn(async move {
            let first_recovery = tokio::time::Instant::now() + STALE_RECOVERY_INTERVAL;
            let mut recovery_ticks =
                tokio::time::interval_at(first_recovery, STALE_RECOVERY_INTERVAL);
            recovery_ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut recoveries = JoinSet::new();
            // The first tick is immediate, so the first sweep runs as Prompting Time opens.
            let mut sweep_ticks = tokio::time::interval(ARCHIVED_WORKTREE_SWEEP_INTERVAL);
            sweep_ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut sweeps = JoinSet::new();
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
                    Ok(()) = secrets.recv() => {
                        let _ = events.send(HostEvent::Changed(AppInvalidation::Secrets));
                    }
                    change = async {
                        match &mut plugin_changes {
                            Some(changes) => changes.recv().await,
                            None => std::future::pending().await,
                        }
                    } => match change {
                        Ok(change) => {
                            let _ = events.send(HostEvent::Changed(AppInvalidation::Plugin {
                                plugin: change.plugin,
                                files: change.files,
                            }));
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            let _ = events.send(HostEvent::Lagged);
                        }
                        Err(broadcast::error::RecvError::Closed) => {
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
                            let _ = events.send(HostEvent::Changed(invalidation));
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            let _ = events.send(HostEvent::Lagged);
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                }
            }
            recoveries.abort_all();
            while recoveries.join_next().await.is_some() {}
        });
        *self
            .loop_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(task);
    }

    pub async fn shutdown(&self) {
        if self.shutting_down.swap(true, Ordering::AcqRel) {
            return;
        }
        self.loop_shutdown.send_replace(true);
        let loop_task = self
            .loop_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(loop_task) = loop_task {
            let _ = finish_owned_task(loop_task, SHUTDOWN_TIMEOUT).await;
        }
        let service = self.handler.take_core();
        let service_shutdown = async {
            if let Some(service) = service {
                let shutdown_service = Arc::clone(&service);
                let task = tokio::spawn(async move { shutdown_service.shutdown().await });
                if !matches!(finish_owned_task(task, SHUTDOWN_TIMEOUT).await, Ok(Ok(()))) {
                    let _ = service.force_shutdown().await;
                }
            }
        };
        // Plugins stop the process groups Prompting Time started, within their own grace period.
        let plugin_shutdown = async {
            if let Ok(plugins) = self.handler.plugins() {
                plugins.shutdown().await;
            }
        };
        // A provider install stops its download or unpacking and removes its staging folder.
        let execution_shutdown = async {
            if let Ok(execution) = self.handler.execution() {
                execution.shutdown().await;
            }
        };
        tokio::join!(service_shutdown, plugin_shutdown, execution_shutdown);
    }
}

async fn try_initialize(
    options: &HostOptions,
) -> Result<(PromptingTime, Vec<ProviderDiagnostic>), StartupDiagnostic> {
    let app_data_dir = options.data_dir.as_path();
    let store = Store::open(&app_data_dir.join(DATABASE_FILE))
        .await
        .map_err(|_| StartupDiagnostic {
            code: "storage-error",
            message: "Prompting Time could not open its local conversation database.".to_owned(),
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
    let cli = |name: &str| {
        options
            .cli_dir
            .as_ref()
            .map_or_else(|| PathBuf::from(name), |folder| folder.join(name))
    };
    let mut adapters: Vec<Arc<dyn ProviderAdapter>> = Vec::new();
    let claude_model = config.model(ProviderId::Claude).map(str::to_owned);
    let transcripts = app_data_dir.join(EEVEE_TRANSCRIPTS_DIR);
    if let Some(sandboxes) = &options.sandboxes {
        remove_old_transcripts(&transcripts, TRANSCRIPT_RETENTION);
        let mut diagnostics = Vec::new();
        for (provider, _) in IN_SANDBOXES {
            let (adapter, diagnostic) = provider_with(
                Arc::new(EeveeAdapter::in_sandboxes(
                    provider,
                    config.model(provider).map(str::to_owned),
                    transcripts.clone(),
                    sandboxes.clone(),
                )),
                (provider == ProviderId::Claude)
                    .then(|| options.claude_health.clone())
                    .flatten(),
            )
            .await;
            adapters.push(adapter);
            diagnostics.push(diagnostic);
        }
        adapters.push(Arc::new(UnavailableAdapter::new(
            ProviderId::Devin,
            DEVIN_ASKS_ONLY_HERE,
        )));
        diagnostics.push(ProviderDiagnostic {
            id: ProviderId::Devin,
            installed: false,
            available: false,
            version: None,
            diagnostic: Some(
                "Devin doesn't run in the cloud yet: there it can't ask before running a command."
                    .to_owned(),
            ),
            action: Some("Run this task on the Mac.".to_owned()),
            capabilities: ProviderCapabilities::default(),
        });
        let app = start_app(store, config, adapters, options)
            .await?
            .in_the_cloud(sandboxes.repos.clone());
        // A restart ended the holds of the last process: the tasks not archived hold their stores
        // again.
        if let Some(repos) = &sandboxes.repos {
            let open = app.store().open_repo_tasks().await.unwrap_or_default();
            repos.hold_again(&sandboxes.sessions, &open);
        }
        // The instance holds no login: each CLI's is the Forge secret a Slack sign-in saved.
        let saved = app.store().saved_logins().await.unwrap_or_default();
        for (provider, cli) in IN_SANDBOXES {
            if !saved.iter().any(|login| login.cli == cli) {
                app.set_login_failed(provider, true);
            }
        }
        return Ok((app, diagnostics));
    }
    remove_old_transcripts(&transcripts, TRANSCRIPT_RETENTION);
    let codex_installation = installation(&cli("codex").to_string_lossy(), ProviderId::Codex).await;
    let codex = match &codex_installation {
        Ok(installation) => match options.codex_signed_in {
            Some(true) => match codex_adapter(&config, cli("codex"), &transcripts).await {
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
                        "Codex is older than Prompting Time supports.",
                        "Update Codex, then restart Prompting Time.".to_owned(),
                    )
                }
                Err(error) => unavailable_installed_diagnostic(
                    installation,
                    "Codex App Server could not be initialized.",
                    provider_action(error),
                ),
            },
            Some(false) => unavailable_installed_diagnostic(
                installation,
                "Codex is installed but is not authenticated.",
                "Run `codex login`, then restart Prompting Time.".to_owned(),
            ),
            None => unavailable_installed_diagnostic(
                installation,
                "Codex authentication status could not be verified.",
                "Run `codex login status`, then restart Prompting Time.".to_owned(),
            ),
        },
        Err(diagnostic) => diagnostic.clone(),
    };
    let (claude_adapter, claude) = provider_with(
        Arc::new(EeveeAdapter::claude(
            cli("claude"),
            claude_model,
            transcripts.clone(),
        )),
        options.claude_health.clone(),
    )
    .await;
    adapters.push(claude_adapter);
    let devin_model = config.model(ProviderId::Devin).map(str::to_owned);
    let (devin_adapter, devin) = devin_provider(Arc::new(EeveeAdapter::devin(
        cli("devin"),
        devin_model,
        transcripts,
    )))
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

    let app = start_app(store, config, adapters, options).await?;
    Ok((app, vec![codex, claude, devin]))
}

/// The core on `adapters`, its unfinished runs reconciled.
async fn start_app(
    store: Store,
    config: AiConfig,
    adapters: Vec<Arc<dyn ProviderAdapter>>,
    options: &HostOptions,
) -> Result<PromptingTime, StartupDiagnostic> {
    let app = PromptingTime::new(
        store,
        Router::with_default_provider(config.ai),
        WorkspaceManager::new(&options.data_dir),
        adapters,
        options.max_root_runs,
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
    Ok(app)
}

/// Reads and changes eevee's config and providers where Golem and Whooper read them.
fn execution(
    forge_key_file: Option<PathBuf>,
    plugin_users: bool,
) -> Result<Execution, &'static str> {
    ExecutionPaths::from_environment().map(|paths| {
        Execution::new(paths)
            .with_forge_key_file(forge_key_file)
            .with_plugin_users(plugin_users)
    })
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
    mut task: JoinHandle<T>,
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

/// `adapter` with its health check answered by `health` (`HostOptions::claude_health`).
struct KnownHealth {
    adapter: Arc<dyn ProviderAdapter>,
    health: ProviderHealth,
}

#[async_trait::async_trait]
impl ProviderAdapter for KnownHealth {
    fn id(&self) -> ProviderId {
        self.adapter.id()
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.adapter.capabilities()
    }

    async fn health(&self) -> Result<ProviderHealth, ProviderError> {
        Ok(self.health.clone())
    }

    async fn start_session(&self, request: StartSession) -> Result<ProviderSession, ProviderError> {
        self.adapter.start_session(request).await
    }

    async fn resume_session(
        &self,
        native_id: &str,
        request: ResumeSession,
    ) -> Result<ProviderSession, ProviderError> {
        self.adapter.resume_session(native_id, request).await
    }

    async fn start_turn(
        &self,
        session: &ProviderSession,
        request: TurnRequest,
    ) -> Result<ProviderTurn, ProviderError> {
        self.adapter.start_turn(session, request).await
    }

    async fn steer(
        &self,
        session: &ProviderSession,
        active_turn: &str,
        text: &str,
    ) -> Result<(), ProviderError> {
        self.adapter.steer(session, active_turn, text).await
    }

    async fn respond(
        &self,
        session: &ProviderSession,
        request_id: &str,
        response: ApprovalResponse,
    ) -> Result<(), ProviderError> {
        self.adapter.respond(session, request_id, response).await
    }

    async fn interrupt(
        &self,
        session: &ProviderSession,
        active_turn: &str,
    ) -> Result<(), ProviderError> {
        self.adapter.interrupt(session, active_turn).await
    }

    async fn release_session(&self, native_id: &str) {
        self.adapter.release_session(native_id).await;
    }

    async fn release_conversation(
        &self,
        conversation: prompting_time_core::domain::ConversationId,
    ) {
        self.adapter.release_conversation(conversation).await;
    }

    async fn shutdown(&self) -> Result<(), ProviderError> {
        self.adapter.shutdown().await
    }

    fn force_shutdown(&self) {
        self.adapter.force_shutdown();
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

/// Codex's adapter, its app-server started and initialized within 10 s.
async fn codex_adapter(
    config: &AiConfig,
    binary: PathBuf,
    transcripts: &Path,
) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
    let model = config.model(ProviderId::Codex);
    let limit = Duration::from_secs(10);
    Ok(Arc::new(
        EeveeAdapter::codex(
            binary,
            model.map(str::to_owned),
            transcripts.to_path_buf(),
            limit,
        )
        .await?,
    ))
}

/// Claude's provider on `adapter`, by its health, which `health` gives when
/// set (`HostOptions::claude_health`).
async fn provider_with(
    adapter: Arc<dyn ProviderAdapter>,
    health: Option<ProviderHealth>,
) -> (Arc<dyn ProviderAdapter>, ProviderDiagnostic) {
    let adapter = match health {
        Some(health) => Arc::new(KnownHealth { adapter, health }),
        None => adapter,
    };
    let health = adapter.health().await;
    if let Ok(ProviderHealth::Healthy { version }) = &health {
        let diagnostic = available_diagnostic(
            &ProviderInstallation {
                id: adapter.id(),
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
        prompting_time_core::providers::eevee::EEVEE_VERSION_CATEGORY => (
            true,
            "Claude Code is older than Prompting Time supports.",
            "Update Claude Code (`claude update`), then restart Prompting Time.",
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

/// Devin's provider on `adapter`, by its health.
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
            "Run `devin models` and `devin auth login`, then restart Prompting Time.",
        ),
        prompting_time_core::providers::eevee::EEVEE_DEVIN_VERSION_CATEGORY => (
            true,
            "Devin is older than Prompting Time supports.",
            "Update Devin (`devin update`), then restart Prompting Time.",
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
    use std::io::Write;
    use std::path::Path;
    use std::sync::atomic::AtomicUsize;

    use prompting_time_core::runtime::MAX_CONCURRENT_ROOT_RUNS;
    use tempfile::tempdir;

    use super::*;
    use eevee_os::spawn::Spawn;

    /// Writes `body` to `path` as an executable through `sh`, so this process never holds `path`
    /// open for writing: a child another test thread forks meanwhile would inherit it, and Linux
    /// refuses to run a file held open for writing ("Text file busy").
    fn executable(path: &Path, body: &str) {
        let mut sh = std::process::Command::new("sh")
            .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
            .arg(path)
            .stdin(std::process::Stdio::piped())
            .spawn_locked()
            .unwrap();
        sh.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
        assert!(sh.wait().unwrap().success());
    }

    /// Quitting stops a provider install in progress: its download's process group is stopped and
    /// the staging folder it was writing is removed. The downloader is a stand-in script.
    #[tokio::test]
    async fn quitting_stops_a_provider_install_and_removes_its_staging_folder() {
        let directory = tempdir().unwrap();
        let providers = directory.path().join("providers");
        fs::create_dir_all(&providers).unwrap();
        let started = directory.path().join("download.started");
        let downloader = directory.path().join("slow-curl");
        executable(
            &downloader,
            &format!(
                "#!/bin/sh\ntouch '{}'\nsleep 600 &\nwait\n",
                started.display()
            ),
        );
        let host = Host::new(Handler::new(
            None,
            unavailable_provider_diagnostics(),
            None,
            None,
            Ok(Execution::new(ExecutionPaths {
                config: directory.path().join("config.toml"),
                providers_dir: providers.clone(),
                downloader,
                check_like_eevee: false,
            })),
        ));

        let install = host.handler().execution().unwrap().install_provider(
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
            host.shutdown().await;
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

    /// Claude's provider on the CLI `binary`, as the app registers it.
    async fn claude_provider(binary: PathBuf) -> (Arc<dyn ProviderAdapter>, ProviderDiagnostic) {
        let transcripts = binary.with_file_name("transcripts");
        provider_with(
            Arc::new(EeveeAdapter::claude(binary, None, transcripts)),
            None,
        )
        .await
    }

    #[tokio::test]
    async fn claude_registration_uses_adapter_health_and_exposes_supported_capabilities() {
        let directory = tempdir().unwrap();
        let binary = directory.path().join("claude");
        executable(
            &binary,
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '2.1.314 (Claude Code)'; else echo '{\"loggedIn\":true,\"account\":\"PRIVATE\"}'; fi\n",
        );
        let (adapter, diagnostic) = claude_provider(binary).await;
        assert!(diagnostic.available);
        assert!(diagnostic.installed);
        assert_eq!(diagnostic.version.as_deref(), Some("2.1.314"));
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
        let binary = directory.path().join("claude");
        // eevee finds the CLI on PATH, where this Mac may have a real one, so a missing CLI isn't
        // one of the cases.
        for (version, auth, expected, action) in [
            (
                "2.1.313",
                r#"{"loggedIn":true}"#,
                "older than Prompting Time supports",
                "claude update",
            ),
            (
                "2.1.314",
                r#"{"loggedIn":false,"account":"PRIVATE"}"#,
                "not authenticated",
                "auth login",
            ),
            (
                "2.1.314",
                r#"{"account":"PRIVATE"}"#,
                "could not be verified",
                "auth status",
            ),
            (
                "2.1.314",
                "PRIVATE malformed",
                "could not be verified",
                "auth status",
            ),
        ] {
            executable(
                &binary,
                &format!(
                    "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '{version}'; else echo '{auth}'; fi\n"
                ),
            );
            let (adapter, diagnostic) = claude_provider(binary.clone()).await;
            assert!(!diagnostic.available);
            assert!(diagnostic.installed);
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

    impl Drop for LiveTask {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn owned_task_shutdown_waits_for_graceful_completion() {
        let live = Arc::new(AtomicUsize::new(1));
        let guard = LiveTask(Arc::clone(&live));
        let task = tokio::spawn(async move {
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
        let task = tokio::spawn(async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        });

        let result = finish_owned_task(task, Duration::from_millis(10)).await;

        assert!(matches!(result, Err(OwnedTaskError::TimedOut)));
        assert_eq!(live.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn owned_task_shutdown_preserves_inner_errors_and_join_failures() {
        let inner_error = tokio::spawn(async {
            Err::<(), _>(prompting_time_core::app::AppError::EmptySubmission)
        });
        assert!(matches!(
            finish_owned_task(inner_error, Duration::from_secs(1)).await,
            Ok(Err(prompting_time_core::app::AppError::EmptySubmission))
        ));

        let panic = tokio::spawn(async { panic!("fixture panic") });
        assert!(matches!(
            finish_owned_task(panic, Duration::from_secs(1)).await,
            Err(OwnedTaskError::Join)
        ));
    }

    fn options(data_dir: PathBuf) -> HostOptions {
        HostOptions {
            plugin_state_dir: None,
            plugin_cache_dir: None,
            withheld_variables: &[],
            plugin_users: false,
            forge_key_file: None,
            storage_helper: None,
            max_root_runs: MAX_CONCURRENT_ROOT_RUNS,
            // Leaves this Mac's Codex App Server unstarted.
            codex_signed_in: Some(false),
            // A folder with no CLIs, so no test runs this Mac's claude, codex or devin.
            cli_dir: Some(data_dir.join("no-clis")),
            claude_health: None,
            sandboxes: None,
            cli_home: None,
            forge: None,
            data_dir,
        }
    }

    #[tokio::test]
    async fn initialization_failure_is_preserved_for_bootstrap() {
        let temporary = tempdir().unwrap();
        let not_a_directory = temporary.path().join("file");
        fs::write(&not_a_directory, "fixture").unwrap();

        let host = Host::start(options(not_a_directory)).await;

        assert!(host.handler().core().is_err());
        assert_eq!(
            host.handler().startup_diagnostic().map(|error| error.code),
            Some("storage-error")
        );
        assert_eq!(host.handler().providers().len(), 3);
    }

    #[tokio::test]
    async fn an_invalid_config_file_stops_conversations_and_says_what_is_wrong() {
        let temporary = tempdir().unwrap();
        fs::write(temporary.path().join("config.json"), r#"{"ai":"gemini"}"#).unwrap();

        let host = Host::start(options(temporary.path().to_path_buf())).await;

        assert!(host.handler().core().is_err());
        let diagnostic = host.handler().startup_diagnostic().unwrap();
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
        executable(&run, "#!/bin/sh\nexec sleep 600\n");
        let config = || PluginHostConfig {
            storage_helper: None,
            forge_key_file: None,
            plugins_dir: app_data_dir.join(PLUGINS_DIR),
            state_home: temporary.path().join("state"),
            cache_home: temporary.path().join("cache"),
            downloader: PathBuf::from("/usr/bin/false"),
            withheld_variables: &[],
            plugin_users: false,
            readable: Vec::new(),
        };
        // Installing starts the plugin; stopping this host leaves it installed and not running.
        let installer = PluginHost::new(config()).unwrap();
        installer
            .install(prompting_time_core::plugins::PluginSource::Folder { path: plugin })
            .await
            .unwrap();
        installer.shutdown().await;

        let host = Host::start(HostOptions {
            plugin_state_dir: Some(temporary.path().join("state")),
            plugin_cache_dir: Some(temporary.path().join("cache")),
            ..options(app_data_dir)
        })
        .await;
        assert!(host.handler().core().is_err());
        assert_eq!(
            host.handler().startup_diagnostic().map(|error| error.code),
            Some("storage-error")
        );

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let plugins = host.handler().plugins().unwrap().list().await;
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
        host.shutdown().await;
    }

    #[tokio::test]
    async fn a_conversation_created_during_a_write_hold_lands_after_its_release() {
        let temporary = tempdir().unwrap();
        let host = Arc::new(Host::start(options(temporary.path().to_path_buf())).await);
        let listed = || async {
            let page: crate::ConversationPage = host
                .handler()
                .handle(
                    crate::Request::ListConversations(crate::ListConversationsRequest {
                        cursor: None,
                        limit: 10,
                    }),
                    &|_| {},
                )
                .await
                .unwrap()
                .try_into()
                .unwrap();
            page.items.len()
        };

        let mut hold = host.hold_writes().await;
        hold.checkpoint().await.unwrap();
        let creating = tokio::spawn({
            let host = Arc::clone(&host);
            async move {
                host.handler()
                    .handle(
                        crate::Request::CreateConversation(crate::CreateConversationRequest {
                            title: "held".to_owned(),
                            objective: String::new(),
                            constraints: Vec::new(),
                            workspace: crate::ConversationWorkspaceRequest::Projectless,
                            routing_profile: crate::RoutingProfile::Balanced,
                        }),
                        &|_| {},
                    )
                    .await
                    .map(|_| ())
            }
        });
        // Time enough for an unheld create to land, which would fail the test; a held one passes
        // however long this takes.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!creating.is_finished());
        assert_eq!(listed().await, 0, "reads aren't held");

        drop(hold);
        creating.await.unwrap().unwrap();
        assert_eq!(listed().await, 1);
        host.shutdown().await;
    }

    #[tokio::test]
    async fn a_replacements_hold_refuses_changes_at_once_those_waiting_included() {
        let temporary = tempdir().unwrap();
        let host = Arc::new(Host::start(options(temporary.path().to_path_buf())).await);
        let create = || {
            let host = Arc::clone(&host);
            tokio::spawn(async move {
                let request =
                    crate::Request::CreateConversation(crate::CreateConversationRequest {
                        title: "held".to_owned(),
                        objective: String::new(),
                        constraints: Vec::new(),
                        workspace: crate::ConversationWorkspaceRequest::Projectless,
                        routing_profile: crate::RoutingProfile::Balanced,
                    });
                host.handler().handle(request, &|_| {}).await.map(drop)
            })
        };
        let refused = |creating: JoinHandle<Result<(), CommandError>>| async move {
            let answer = tokio::time::timeout(Duration::from_secs(10), creating)
                .await
                .expect("the create waited for the replacement");
            answer.unwrap().unwrap_err().code
        };

        // A snapshot's hold, which the replacement's waits behind, as a create does.
        let snapshot = host.hold_writes().await;
        let waiting = create();
        let replacing = tokio::spawn({
            let host = Arc::clone(&host);
            async move { host.hold_writes_to_replace(Duration::ZERO).await }
        });
        assert_eq!(refused(waiting).await, "cloud-restarting");
        drop(snapshot);
        let replacement = replacing.await.unwrap();
        assert_eq!(refused(create()).await, "cloud-restarting");

        // A replacement that failed lets go, and writes run again.
        drop(replacement);
        create().await.unwrap().unwrap();
        host.shutdown().await;
    }

    #[tokio::test]
    async fn a_conversation_created_through_the_handler_arrives_as_a_change() {
        let temporary = tempdir().unwrap();
        let host = Host::start(options(temporary.path().to_path_buf())).await;
        let mut events = host.subscribe();

        let created: crate::ConversationSummary = host
            .handler()
            .handle(
                crate::Request::CreateConversation(crate::CreateConversationRequest {
                    title: "host fixture".to_owned(),
                    objective: String::new(),
                    constraints: Vec::new(),
                    workspace: crate::ConversationWorkspaceRequest::Projectless,
                    routing_profile: crate::RoutingProfile::Balanced,
                }),
                &|_| {},
            )
            .await
            .unwrap()
            .try_into()
            .unwrap();

        let event = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let HostEvent::Changed(AppInvalidation::Conversation { conversation_id }) =
                    events.recv().await.unwrap()
                    && conversation_id.to_string() == created.id
                {
                    return conversation_id;
                }
            }
        })
        .await;
        assert!(event.is_ok(), "no change arrived for the new conversation");
        host.shutdown().await;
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
            MAX_CONCURRENT_ROOT_RUNS,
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
