//! Prompting Time's host for background-agent plugins, such as Whooper. A plugin is a folder with a
//! manifest (`manifest.rs`) and the commands it names. PT installs it from a release archive pinned
//! by its SHA-256, or, for development, from a local archive or folder; checks the programs it
//! needs; starts its start command when PT opens, unless a copy already holds the plugin's run lock;
//! runs its actions and returns their output and exit code; serves its page's files; watches its
//! state folder; stops and starts the start command on demand; reads the end of its output; and
//! stops the process group it started when PT quits, leaving a copy started elsewhere running.
//!
//! Beyond the manifest (`docs/prompting-time-plugin.schema.json`), PT relies on the conventions in
//! `docs/plugin-contract.md`: the state folder, the run lock, the action names with a meaning of
//! their own, `--item`, the progress file, and the `--print` and `--expect` flags of a confirm
//! action.

mod install;
pub mod manifest;
mod page;
mod prerequisites;
mod run;
mod storage_helper;
pub(crate) mod user;
mod watcher;

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::forge_key;
use crate::owned_process::OwnedProcess;
use crate::providers::child_path;
use install::Installed;
pub use install::{Grant, MAX_ARCHIVE_BYTES};
pub(crate) use install::{STAGING_DIR, fetch_and_unpack};
use manifest::Action;
pub use manifest::{
    ExecutionConfig, ExecutionJob, ExecutionSetting, GET_SETTINGS_ACTION, Manifest, ManifestError,
    Need, SAVE_SETTINGS_ACTION,
};
pub use page::{PAGE_FILE_LIMIT, PageFileError, is_openable};
pub use prerequisites::PrerequisiteStatus;
pub use run::ACTION_OUTPUT_LIMIT;
pub use storage_helper::{
    LogLimits as StorageHelperLogLimits, SOCKET_VARIABLE as STORAGE_HELPER_VARIABLE,
    StorageHelperConfig,
};
use user::PluginUser;
pub use user::socket_folder;
use watcher::StateWatcher;

const CHANGE_CHANNEL_CAPACITY: usize = 64;
/// The largest request file PT reads for a confirmation. Whooper's review requests are a few
/// kilobytes; a request past this cannot be confirmed.
const PREVIEW_LIMIT: u64 = 1024 * 1024;
/// The most of a start command's log PT returns for its Logs tab. Whooper writes a few lines per
/// round, so this holds days of rounds; the whole file stays on disk for an editor.
const LOG_READ_LIMIT: u64 = 256 * 1024;
/// The most bytes of arguments PT adds after an action's command, such as the settings
/// save-settings gets as one JSON argument. macOS refuses to start a command whose arguments and
/// environment hold more than 1 MiB, so PT refuses well below that with a message saying why.
const ARGUMENTS_LIMIT: usize = 256 * 1024;
/// The flags with which PT previews a confirm action and runs what the user confirmed.
const CONFIRM_FLAGS: [&str; 2] = ["--print", "--expect"];
/// How many requests PT keeps, of those it showed for confirmation and of those the user
/// confirmed, for the storage helper's `remove` (`Confirmations`).
const CONFIRMATIONS_KEPT: usize = 64;

pub struct PluginHostConfig {
    /// Where PT keeps installed plugins and its records of them, such as
    /// `<Application Support>/plugins`.
    pub plugins_dir: PathBuf,
    /// The XDG state home under which each plugin keeps its state folder.
    pub state_home: PathBuf,
    /// The XDG cache home under which each plugin keeps what it can make again, such as
    /// `/var/cache/prompting-time/plugins` on the cloud instance, outside the data folder
    /// snapshots capture. With users, its parent becomes traverse-only and the parent's other
    /// entries the server's alone, as the data folder's do.
    pub cache_home: PathBuf,
    /// The program that downloads release archives: `curl`, found on the PATH plugin commands get,
    /// or a fake in tests.
    pub downloader: PathBuf,
    /// Variables of PT's environment that plugin commands don't get, such as the cloud instance's
    /// own secrets; none on the Mac.
    pub withheld_variables: &'static [&'static str],
    /// Whether each plugin runs as a user of its own (`user.rs`), as on the cloud instance; false on
    /// the Mac. With users, the host keeps the plugins folder's parent, the server's data folder,
    /// from them, and sets this process's umask to 077, so the server's files made later are its
    /// own alone too.
    pub plugin_users: bool,
    /// Files and folders under the plugins folder's parent that plugin users may read, such as
    /// eevee's config, which says where each plugin's jobs run, and its providers folder, whose
    /// providers those jobs run: with users, each becomes 0644, or 0755 for a folder, the folders
    /// on the way to it traverse-only, and their other entries the server's alone. Empty on the
    /// Mac.
    pub readable: Vec<PathBuf>,
    /// The storage helper (`storage_helper.rs`), which measures and removes files under the data
    /// folder and /tmp for plugins the user allowed `machine_storage`: on the cloud instance, with
    /// plugin users; None on the Mac, where plugins run as the user and need no helper.
    pub storage_helper: Option<StorageHelperConfig>,
    /// The file the cloud instance keeps the user's Forge key in (`forge_key`): with it, each
    /// command of a plugin allowed `forge_key` gets the key as `WANDB_API_KEY`. None on the Mac,
    /// where the CoreWeave provider reads the Keychain, so the need gives nothing. No other plugin
    /// command gets the variable, even when PT's own environment has it.
    pub forge_key_file: Option<PathBuf>,
}

impl PluginHostConfig {
    /// State folders under `state_home`, caches under `cache_home`, and downloads with curl.
    pub fn new(plugins_dir: PathBuf, state_home: PathBuf, cache_home: PathBuf) -> Self {
        Self {
            plugins_dir,
            state_home,
            cache_home,
            downloader: PathBuf::from("curl"),
            withheld_variables: &[],
            plugin_users: false,
            readable: Vec::new(),
            storage_helper: None,
            forge_key_file: None,
        }
    }

    /// `$XDG_STATE_HOME`, else `~/.local/state`, as Whooper finds its own. None without an
    /// absolute HOME or XDG_STATE_HOME.
    pub fn state_home_from_environment() -> Option<PathBuf> {
        xdg_home("XDG_STATE_HOME", ".local/state")
    }

    /// `$XDG_CACHE_HOME`, else `~/.cache`. None without an absolute HOME or XDG_CACHE_HOME.
    pub fn cache_home_from_environment() -> Option<PathBuf> {
        xdg_home("XDG_CACHE_HOME", ".cache")
    }
}

/// The absolute folder `variable` names, else `default` in HOME.
fn xdg_home(variable: &str, default: &str) -> Option<PathBuf> {
    let absolute = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute(variable).or_else(|| absolute("HOME").map(|home| home.join(default)))
}

/// Where a plugin comes from. Release and archive installs copy the plugin into PT's plugins folder;
/// a folder install runs the folder in place.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PluginSource {
    /// A release archive downloaded over HTTPS, such as the asset of a GitHub release for a version
    /// tag, refused unless its SHA-256 is `sha256`.
    Release { url: String, sha256: String },
    /// A release archive on this Mac, such as one Whooper's `scripts/build-release` built.
    Archive { path: PathBuf, sha256: String },
    /// A plugin folder on this Mac, for developing a plugin.
    Folder { path: PathBuf },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PluginSnapshot {
    pub manifest: Manifest,
    pub source: PluginSource,
    /// Where the plugin's files are.
    pub folder: PathBuf,
    /// The folder PT watches for the plugin's state.
    pub state_folder: PathBuf,
    /// The settings' JSON Schema, as the plugin's file holds it.
    pub settings_schema: String,
    pub prerequisites: Vec<PrerequisiteStatus>,
    /// Why PT could not read the settings that decide which prerequisites are needed. PT does not
    /// start a plugin whose settings it cannot read.
    pub settings_error: Option<String>,
    pub process: PluginProcess,
    /// What the user allowed of the plugin's needs, for where it now comes from.
    pub grants: Vec<Grant>,
    /// Whether the plugin runs as a user of its own, as on the cloud instance, so what it's allowed
    /// matters; on the Mac it runs as the user and can already do what any need would allow.
    pub own_user: bool,
    /// How many entries the storage helper holds for the plugin, and the bytes they use, from the
    /// holding folder's index; none on the Mac.
    pub held: (u64, u64),
}

/// What an install did: installed the plugin, or stopped to ask the user about needs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InstallOutcome {
    Installed(Box<PluginSnapshot>),
    /// Nothing changed: install again with the user's answer (`PluginHost::install`'s `access`).
    Asks(AccessQuestion),
}

/// The needs an install asks the user about before it installs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccessQuestion {
    pub name: String,
    pub title: String,
    pub version: String,
    /// The version installed now, which the install would replace.
    pub replaces: Option<String>,
    /// For a new plugin, or one from another origin, every need it declares; for an update, only
    /// those its installed version didn't declare. Needs the user allowed before aren't asked again,
    /// nor needs an earlier install was refused.
    pub asks: Vec<Need>,
    /// Whether the plugin runs as a user of its own here, so allowing a need gives it something;
    /// false on the Mac, where it runs as the user.
    pub own_user: bool,
}

/// The requests a plugin's confirm actions showed (`--print`) and those the user confirmed
/// (`--expect`), newest last, each as its fingerprint and text: the storage helper removes only an
/// entry a confirmed request names. Kept in memory: a request confirmed before PT restarted is
/// confirmed again for the helper to act on it.
#[derive(Default)]
struct Confirmations {
    shown: Vec<(String, String, String)>,
    confirmed: Vec<(String, String, String)>,
    /// Each (plugin, fingerprint, id) the storage helper removed or tried to, once each: only for
    /// requests still in `confirmed`.
    spent: BTreeSet<(String, String, String)>,
}

impl Confirmations {
    fn keep(list: &mut Vec<(String, String, String)>, entry: (String, String, String)) {
        list.retain(|kept| kept != &entry);
        list.push(entry);
        if list.len() > CONFIRMATIONS_KEPT {
            list.remove(0);
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PluginProcess {
    /// PT started the start command, which runs; PT stops its process group when PT quits.
    Started { pid: u32 },
    /// Another copy holds the run lock, such as one started from a terminal; PT leaves it alone.
    RunningElsewhere { pid: u32 },
    /// Nothing runs. `exit` is how the copy PT last started ended, if it did.
    NotRunning { exit: Option<PluginExit> },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PluginExit {
    /// None when a signal ended the process.
    pub code: Option<i32>,
    /// The end of the start command's output.
    pub output: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionRequest {
    pub plugin: String,
    pub action: String,
    /// Arguments after the action's fixed ones, such as a run ID.
    pub args: Vec<String>,
    /// For an action with `confirm: true`: None runs it with `--print`, which changes nothing and
    /// returns the request and its fingerprint for the user to confirm; the confirmed fingerprint
    /// then runs it for real with `--expect <fingerprint>`.
    pub confirmed_fingerprint: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionOutput {
    /// None when a signal ended the command.
    pub exit_code: Option<i32>,
    /// The start of what the action printed, at most `ACTION_OUTPUT_LIMIT` bytes.
    pub stdout: String,
    /// Whether the action printed more than `ACTION_OUTPUT_LIMIT` bytes, so `stdout` is cut off.
    pub stdout_truncated: bool,
    pub stderr: String,
    /// The fingerprint a `--print` run printed, for the confirmation.
    pub fingerprint: Option<String>,
    /// What a `--print` run will do, for the confirmation: the text of the file it saved, whose
    /// SHA-256 is the fingerprint, such as Whooper's `submit-request.json`.
    pub preview: Option<String>,
}

/// Something about a plugin changed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PluginChange {
    pub plugin: String,
    /// The files that changed in the plugin's state folder, relative to it, such as
    /// `runs/<run>/drafts.json`. Empty when the change is PT's own: an install, a prerequisite
    /// check, or the start command starting or ending. None when more files changed than one change
    /// lists, or the watch lost track.
    pub files: Option<Vec<String>>,
}

/// The end of what a plugin's start command printed since PT last started it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PluginLog {
    /// `<plugins folder>/<name>.log`, which each start empties.
    pub path: PathBuf,
    /// The end of the file, from its first whole line; empty when the file does not exist.
    pub text: String,
    /// Whether the file holds more than `text`.
    pub truncated: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("{0}")]
    InvalidRequest(String),
    #[error("the download failed: {0}")]
    Download(String),
    #[error("the archive's SHA-256 is {actual}, not the expected {expected}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("the archive could not be unpacked: {0}")]
    Archive(String),
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("no plugin named {0} is installed")]
    UnknownPlugin(String),
    #[error("{plugin} has no action named {action}")]
    UnknownAction { plugin: String, action: String },
    #[error("{0} printed no fingerprint line, so there is nothing to confirm")]
    MissingFingerprint(String),
    #[error(
        "{0} printed more than Prompting Time reads for a confirmation, so there is nothing to confirm"
    )]
    PreviewTooLarge(String),
    #[error(
        "{0} named no file in its state folder whose SHA-256 is its fingerprint, so there is nothing to show for confirmation"
    )]
    MissingPreview(String),
    #[error(
        "{plugin} runs as process {pid}, which Prompting Time did not start, so it leaves that copy running"
    )]
    StartedElsewhere { plugin: String, pid: u32 },
    #[error("Prompting Time is quitting")]
    Quitting,
    /// An install found an action with no time limit running from the copy it would replace.
    #[error("{plugin}'s {action} runs with no time limit, so install it again once that ends")]
    UnlimitedActionRuns { plugin: String, action: String },
    /// The action ran past its time limit (`Action::time_limit`), so PT killed its process group.
    #[error("{action} took longer than {seconds} s and was stopped")]
    TimedOut { action: String, seconds: u64 },
    /// The plugin's user isn't ready or isn't kept apart, so none of its commands runs.
    #[error("{plugin} runs as a user of its own here, which isn't ready: {reason}")]
    UserRefused { plugin: String, reason: String },
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
}

/// Installs, starts, runs, watches, and stops plugins. Clones share one host.
#[derive(Clone)]
pub struct PluginHost {
    inner: Arc<Inner>,
}

struct Inner {
    config: PluginHostConfig,
    plugins: Mutex<BTreeMap<String, Plugin>>,
    /// Serializes installs, starts, and shutdown, which replace and start processes.
    operations: tokio::sync::Mutex<()>,
    /// One lock per plugin name, kept across installs: each action holds it shared while it runs,
    /// and an install holds it exclusively while it replaces the plugin's files, so no action runs
    /// from files an install deletes.
    action_locks: Mutex<BTreeMap<String, Arc<tokio::sync::RwLock<()>>>>,
    changes: broadcast::Sender<PluginChange>,
    quitting: watch::Sender<bool>,
    /// Each command PT runs holds a clone until it ends; shutdown takes this one and waits until the
    /// channel closes.
    runs: Mutex<Option<mpsc::Sender<()>>>,
    runs_finished: tokio::sync::Mutex<mpsc::Receiver<()>>,
    generations: AtomicU64,
    /// The actions with no time limit that run now, by plugin, which an install refuses to wait
    /// for (`PluginHost::install`).
    unlimited_runs: Mutex<Vec<(String, String)>>,
    /// The plugin users shown kept apart, with their folders ready, since PT opened.
    ready_users: Mutex<BTreeSet<u32>>,
    /// The commands PT runs as plugin users, whose last one's end kills what they left.
    commands: Arc<user::Commands>,
    /// The storage helper's socket, once it listens.
    storage_socket: OnceLock<PathBuf>,
    confirmations: Mutex<Confirmations>,
}

struct Plugin {
    installed: Installed,
    state_dir: PathBuf,
    prerequisites: Vec<PrerequisiteStatus>,
    settings_error: Option<String>,
    started: Option<Started>,
    last_exit: Option<PluginExit>,
    watcher: Option<StateWatcher>,
}

/// The start command PT started, owned by its supervising task.
struct Started {
    pid: u32,
    generation: u64,
    stop: oneshot::Sender<()>,
    supervisor: JoinHandle<()>,
}

impl PluginHost {
    /// Reads the installed plugins; nothing starts until `start_installed`.
    pub fn new(config: PluginHostConfig) -> io::Result<Self> {
        fs::create_dir_all(&config.plugins_dir)?;
        let staging = config.plugins_dir.join(STAGING_DIR);
        // Leftovers of an install PT quit in the middle of.
        match fs::remove_dir_all(&staging) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        fs::create_dir(&staging)?;
        if config.plugin_users {
            rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
            fs::create_dir_all(&config.state_home)?;
            fs::create_dir_all(&config.cache_home)?;
            if let Some(parent) = config.cache_home.parent() {
                user::seal(parent, &[config.cache_home.as_path()], &[])?;
            }
            let passages = [config.plugins_dir.as_path(), config.state_home.as_path()];
            let readable: Vec<&Path> = config.readable.iter().map(PathBuf::as_path).collect();
            if let Some(data) = config.plugins_dir.parent() {
                user::seal(data, &passages, &readable)?;
                for path in &readable {
                    let below = |folder: &&Path| folder.starts_with(data) && *folder != data;
                    for folder in path.ancestors().skip(1).take_while(below) {
                        if folder.is_dir() {
                            user::seal(folder, &[], &readable)?;
                        }
                    }
                }
            }
            user::seal(&config.plugins_dir, &[staging.as_path()], &[])?;
            user::seal(&staging, &[], &[])?;
            user::seal(&config.state_home, &[], &[])?;
            user::seal(&config.cache_home, &[], &[])?;
        }
        let (changes, _) = broadcast::channel(CHANGE_CHANNEL_CAPACITY);
        let (runs, runs_finished) = mpsc::channel(1);
        let mut installed = install::load_records(&config.plugins_dir);
        if config.plugin_users {
            for installed in &mut installed {
                if installed.uid.is_none()
                    && !matches!(installed.source, PluginSource::Folder { .. })
                {
                    // One it can't adopt has no user and never runs (`Inner::user`).
                    let _ = install::adopt(&config.plugins_dir, installed);
                }
            }
        }
        let inner = Arc::new(Inner {
            config,
            plugins: Mutex::new(BTreeMap::new()),
            operations: tokio::sync::Mutex::new(()),
            action_locks: Mutex::new(BTreeMap::new()),
            changes,
            quitting: watch::channel(false).0,
            runs: Mutex::new(Some(runs)),
            runs_finished: tokio::sync::Mutex::new(runs_finished),
            generations: AtomicU64::new(1),
            unlimited_runs: Mutex::new(Vec::new()),
            ready_users: Mutex::new(BTreeSet::new()),
            commands: user::Commands::new(),
            storage_socket: OnceLock::new(),
            confirmations: Mutex::new(Confirmations::default()),
        });
        for installed in installed {
            inner.insert(installed);
        }
        // Before any plugin starts, so no plugin's user can make the socket's folder first. A
        // helper that can't start leaves plugins without it, which they're told by its absence.
        if let Some(helper) = inner.config.storage_helper.as_ref() {
            let grants: Arc<dyn storage_helper::Grants> = Arc::new(Arc::downgrade(&inner));
            match inner
                .config
                .plugin_users
                .then(|| storage_helper::listen(helper, grants))
            {
                Some(Ok(())) => {
                    let _ = inner.storage_socket.set(helper.socket.clone());
                }
                Some(Err(error)) => eprintln!(
                    "prompting-time: the storage helper can't listen on {}: {error}",
                    helper.socket.display()
                ),
                None => {}
            }
        }
        Ok(Self { inner })
    }

    /// Where installs keep what they fetch and unpack until it's installed, such as an archive the
    /// Mac uploads; emptied when the host is made, and the server's alone with plugin users.
    pub fn staging_dir(&self) -> PathBuf {
        self.inner.staging()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<PluginChange> {
        self.inner.changes.subscribe()
    }

    /// What PT does for each installed plugin when it opens: watch its state folder, check its
    /// prerequisites, and start its start command unless a copy holds the run lock.
    pub async fn start_installed(&self) {
        let _operations = self.inner.operations.lock().await;
        let names: Vec<String> = self.inner.plugins().keys().cloned().collect();
        for name in names {
            if *self.inner.quitting.borrow() {
                return;
            }
            self.inner.watch(&name);
            self.inner.apply_start_rule(&name).await;
        }
    }

    /// Installs a plugin in place of any plugin of the same name, then starts it as PT does when it
    /// opens. Nothing changes when the download, checksum, archive, or manifest fails. The
    /// replacement waits until the actions running from the copy it replaces end, and actions
    /// called meanwhile, such as the window's status reads, wait for the new copy; an action that
    /// runs for minutes, such as a question to a coding agent, holds the install up that long, but
    /// no longer than its time limit. While an action with no time limit runs, the install is
    /// refused instead, since it and the reads behind it could wait for hours.
    ///
    /// `access` is the user's answer about the plugin's needs (`Manifest::needs`): None when the
    /// user hasn't been asked, which returns `InstallOutcome::Asks`, installing nothing, when the
    /// plugin declares a need the user hasn't answered for its origin; else the needs the user
    /// allows, any others refused. Grants of the copy it replaces carry over when it comes from
    /// the same origin (`install::origin`); from another, none do.
    pub async fn install_asking(
        &self,
        source: PluginSource,
        access: Option<BTreeSet<Need>>,
    ) -> Result<InstallOutcome, PluginError> {
        let _run = self.inner.begin_run()?;
        // Its user would have to own the folder, which isn't PT's to give.
        if self.inner.config.plugin_users && matches!(source, PluginSource::Folder { .. }) {
            return Err(PluginError::InvalidRequest(
                "This instance runs each plugin as a user of its own, so it installs from a release, not a folder in place.".to_owned(),
            ));
        }
        let mut prepared =
            install::prepare(&self.inner.config, source, self.inner.quitting.subscribe()).await?;
        let name = prepared.installed.manifest.name.clone();
        let replaced = self.inner.installed(&name).ok();
        let (asks, grants) =
            install::grants(&prepared.installed, replaced.as_ref(), access.as_ref());
        if access.is_none() && !asks.is_empty() {
            let manifest = &prepared.installed.manifest;
            return Ok(InstallOutcome::Asks(AccessQuestion {
                name,
                title: manifest.title.clone(),
                version: manifest.version.clone(),
                replaces: replaced.map(|installed| installed.manifest.version),
                asks,
                own_user: self.inner.config.plugin_users,
            }));
        }
        prepared.installed.grants = grants;
        // The plugin's lock comes first, so waiting for its actions holds up no other plugin's
        // start or stop. Nothing takes a plugin's lock while it holds `operations`.
        if let Some(action) = self.inner.unlimited_run(&name) {
            return Err(PluginError::UnlimitedActionRuns {
                plugin: name,
                action,
            });
        }
        // An action that starts after the check waits behind this lock, so none slips in.
        let actions = self.inner.action_lock(&name).write_owned().await;
        let _operations = self.inner.operations.lock().await;
        if *self.inner.quitting.borrow() {
            return Err(PluginError::Quitting);
        }
        // The copy being replaced stops first, so its process never runs on files that are gone.
        self.inner.remove(&name).await;
        let installed = install::commit(
            &self.inner.config.plugins_dir,
            prepared,
            self.inner.config.plugin_users,
        )?;
        self.inner.insert(installed);
        drop(actions);
        self.inner.watch(&name);
        self.inner.apply_start_rule(&name).await;
        self.inner
            .snapshot(&name)
            .await
            .map(|snapshot| InstallOutcome::Installed(Box::new(snapshot)))
            .ok_or(PluginError::UnknownPlugin(name))
    }

    /// `install_asking` without access: the plugin keeps what the user allowed the copy it replaces
    /// from the same origin, and gets no need besides.
    pub async fn install(&self, source: PluginSource) -> Result<PluginSnapshot, PluginError> {
        match self.install_asking(source, Some(BTreeSet::new())).await? {
            InstallOutcome::Installed(snapshot) => Ok(*snapshot),
            InstallOutcome::Asks(_) => unreachable!("an install with an answer asks nothing"),
        }
    }

    /// Takes back what the user allowed the plugin of `need`. The storage helper refuses its next
    /// request. For `forge_key` on the cloud instance, every process of the plugin stops, and its
    /// start command, if it ran, starts again without the key.
    pub async fn remove_access(
        &self,
        name: &str,
        need: Need,
    ) -> Result<PluginSnapshot, PluginError> {
        self.change_grants(name, need, |installed| {
            installed.grants.retain(|grant| grant.need != need);
            Ok(())
        })
        .await
    }

    /// Gives the plugin `need`, which its manifest declares, for where it now comes from, as the
    /// user chose in Settings → the plugin → Access after refusing it at install or taking it back.
    /// The storage helper answers its next request. For `forge_key` on the cloud instance, the
    /// plugin restarts as `remove_access` does, so its start command gets the key.
    pub async fn allow_access(
        &self,
        name: &str,
        need: Need,
    ) -> Result<PluginSnapshot, PluginError> {
        self.change_grants(name, need, |installed| {
            if !installed.manifest.needs().contains(&need) {
                return Err(PluginError::InvalidRequest(format!(
                    "{} doesn't ask for {}, so there is nothing to allow.",
                    installed.manifest.title,
                    need.as_str()
                )));
            }
            if !installed.allowed(need) {
                installed.grants.retain(|grant| grant.need != need);
                installed.grants.push(Grant {
                    need,
                    origin: install::origin(&installed.source),
                    granted_at: install::now(),
                    last_used: None,
                });
            }
            Ok(())
        })
        .await
    }

    /// Changes plugin `name`'s grant of `need` with `change`, records it, and tells the window.
    /// A change of `forge_key` where commands get the key stops every process of the plugin, which
    /// keeps the environment it started with, and starts its start command again if it ran.
    async fn change_grants(
        &self,
        name: &str,
        need: Need,
        change: impl FnOnce(&mut Installed) -> Result<(), PluginError>,
    ) -> Result<PluginSnapshot, PluginError> {
        let _operations = self.inner.operations.lock().await;
        let (installed, running) = {
            let mut plugins = self.inner.plugins();
            let plugin = plugins
                .get_mut(name)
                .ok_or_else(|| PluginError::UnknownPlugin(name.to_owned()))?;
            let mut changed = plugin.installed.clone();
            change(&mut changed)?;
            plugin.installed = changed.clone();
            (changed, plugin.started.is_some())
        };
        install::write_record(&self.inner.config.plugins_dir, &installed)?;
        if need == Need::ForgeKey && self.inner.config.forge_key_file.is_some() {
            self.inner
                .stop_started(name)
                .await
                .map_err(|source| PluginError::Io {
                    context: format!("could not stop every process of {name}'s user"),
                    source,
                })?;
            if running {
                self.inner.apply_start_rule(name).await;
            }
        }
        self.inner.notify(name);
        self.inner
            .snapshot(name)
            .await
            .ok_or_else(|| PluginError::UnknownPlugin(name.to_owned()))
    }

    pub async fn list(&self) -> Vec<PluginSnapshot> {
        let names: Vec<String> = self.inner.plugins().keys().cloned().collect();
        let mut snapshots = Vec::with_capacity(names.len());
        for name in names {
            if let Some(snapshot) = self.inner.snapshot(&name).await {
                snapshots.push(snapshot);
            }
        }
        snapshots
    }

    /// Runs one of a plugin's actions to its end and returns its output and exit code, which say
    /// how it went: Whooper's submit exits 10 to 13 for its refusals, for example. An action that
    /// runs past its time limit (`Action::time_limit`) is killed with its process group and returns
    /// `TimedOut`.
    pub async fn run_action(&self, request: ActionRequest) -> Result<ActionOutput, PluginError> {
        self.run_action_with_progress(request, &|_| {}).await
    }

    /// `run_action`, passing `report` each new line the action writes to its progress file
    /// (`PROMPTING_TIME_PROGRESS`), in order, while it runs.
    pub async fn run_action_with_progress(
        &self,
        request: ActionRequest,
        report: &(dyn Fn(String) + Sync),
    ) -> Result<ActionOutput, PluginError> {
        let _running = self.inner.lock_actions(&request.plugin).await?;
        self.run_action_locked(request, report).await
    }

    /// `run_action_with_progress` for a caller that holds the plugin's action lock.
    async fn run_action_locked(
        &self,
        request: ActionRequest,
        report: &(dyn Fn(String) + Sync),
    ) -> Result<ActionOutput, PluginError> {
        // Read under the lock: an install may have replaced the plugin while the caller waited.
        let installed = self.inner.installed(&request.plugin)?;
        let action = installed
            .manifest
            .action(&request.action)
            .cloned()
            .ok_or_else(|| PluginError::UnknownAction {
                plugin: request.plugin.clone(),
                action: request.action.clone(),
            })?;
        let mut args = request.args;
        // PT adds these flags itself, so no caller, such as a page or a row's item ID, can run a
        // confirm action unconfirmed or with a fingerprint the user never saw. A `--` would make
        // the action read PT's flags as plain arguments.
        if action.confirm
            && let Some(flag) = args.iter().find(|arg| {
                *arg == "--"
                    || CONFIRM_FLAGS.iter().any(|flag| {
                        arg.strip_prefix(flag)
                            .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
                    })
            })
        {
            return Err(PluginError::InvalidRequest(format!(
                "{} asks to confirm first, so Prompting Time adds --print and --expect itself; its arguments may not hold {flag}.",
                action.name
            )));
        }
        if args.iter().map(|arg| arg.len() + 1).sum::<usize>() > ARGUMENTS_LIMIT {
            return Err(PluginError::InvalidRequest(format!(
                "The arguments for {} hold more than {} KiB, the most Prompting Time passes to a plugin's command.",
                action.name,
                ARGUMENTS_LIMIT / 1024
            )));
        }
        let preview = match (action.confirm, request.confirmed_fingerprint) {
            (false, None) => false,
            (false, Some(_)) => {
                return Err(PluginError::InvalidRequest(format!(
                    "{} runs without a confirmation, so it takes no fingerprint.",
                    action.name
                )));
            }
            (true, None) => {
                args.push("--print".to_owned());
                true
            }
            (true, Some(fingerprint)) => {
                if !is_sha256_hex(&fingerprint) {
                    return Err(PluginError::InvalidRequest(
                        "The confirmed fingerprint must be 64 lowercase hexadecimal digits."
                            .to_owned(),
                    ));
                }
                self.inner.confirmed(&request.plugin, &fingerprint);
                args.extend(["--expect".to_owned(), fingerprint]);
                false
            }
        };
        let _unlimited = action
            .time_limit()
            .is_none()
            .then(|| UnlimitedRun::begin(&self.inner, &request.plugin, &action.name));
        let finished = self
            .inner
            .run_command(&installed, &action, args, report)
            .await?;
        let output = ActionOutput {
            exit_code: finished.status.code(),
            stdout: String::from_utf8_lossy(&finished.stdout).into_owned(),
            stdout_truncated: finished.stdout_truncated,
            stderr: String::from_utf8_lossy(&finished.stderr).into_owned(),
            fingerprint: None,
            preview: None,
        };
        if preview && output.exit_code == Some(0) {
            // The fingerprint is the last line, which a cut-off output lacks.
            if output.stdout_truncated {
                return Err(PluginError::PreviewTooLarge(action.name));
            }
            let fingerprint = printed_fingerprint(&output.stdout)
                .ok_or_else(|| PluginError::MissingFingerprint(action.name.clone()))?;
            let state_dir = self.inner.config.state_home.join(&installed.manifest.name);
            let preview = saved_preview(&output.stdout, &state_dir, &fingerprint, installed.uid)
                .ok_or(PluginError::MissingPreview(action.name))?;
            Confirmations::keep(
                &mut self.inner.confirmations().shown,
                (request.plugin.clone(), fingerprint.clone(), preview.clone()),
            );
            return Ok(ActionOutput {
                fingerprint: Some(fingerprint),
                preview: Some(preview),
                ..output
            });
        }
        Ok(output)
    }

    /// Stops the start command PT started for `name`, as quitting does: SIGTERM to its process
    /// group, then SIGKILL after the grace period, which ends a review in progress. It stays stopped
    /// until `start` or the next time PT opens. On the Mac, PT refuses to stop a copy started
    /// elsewhere, and stopping a plugin that does not run changes nothing. With plugin users, only
    /// PT runs anything as the plugin's user, so a copy that holds the run lock is one that left
    /// PT's group; every process of that user stops (`Inner::stop_started`), the plugin's running
    /// actions too, whether or not the start command runs.
    pub async fn stop(&self, name: &str) -> Result<PluginSnapshot, PluginError> {
        let _operations = self.inner.operations.lock().await;
        let (state_dir, start_program, started, uid) = {
            let plugins = self.inner.plugins();
            let plugin = plugins
                .get(name)
                .ok_or_else(|| PluginError::UnknownPlugin(name.to_owned()))?;
            (
                plugin.state_dir.clone(),
                plugin.installed.manifest.start_program().to_owned(),
                plugin.started.is_some(),
                plugin.installed.uid,
            )
        };
        if !started
            && !self.inner.config.plugin_users
            && let Some(pid) = run::run_lock_holder(&state_dir, &start_program, uid).await
        {
            return Err(PluginError::StartedElsewhere {
                plugin: name.to_owned(),
                pid,
            });
        }
        self.inner
            .stop_started(name)
            .await
            .map_err(|source| PluginError::Io {
                context: format!("could not stop every process of {name}'s user"),
                source,
            })?;
        self.inner
            .snapshot(name)
            .await
            .ok_or_else(|| PluginError::UnknownPlugin(name.to_owned()))
    }

    /// Starts the start command of a plugin that is stopped or exited, as PT does when it opens:
    /// unless a needed program is missing, its settings cannot be read, or a copy holds the run
    /// lock. The snapshot says whether it started, and why not.
    pub async fn start(&self, name: &str) -> Result<PluginSnapshot, PluginError> {
        let _operations = self.inner.operations.lock().await;
        if *self.inner.quitting.borrow() {
            return Err(PluginError::Quitting);
        }
        self.inner.installed(name)?;
        self.inner.apply_start_rule(name).await;
        self.inner
            .snapshot(name)
            .await
            .ok_or_else(|| PluginError::UnknownPlugin(name.to_owned()))
    }

    /// The end of what the plugin's start command printed since PT last started it, for its Logs
    /// tab. A copy started elsewhere prints where it was started, not here.
    pub fn read_log(&self, name: &str) -> Result<PluginLog, PluginError> {
        self.inner.installed(name)?;
        let path = self.inner.log_path(name);
        let (text, truncated) = run::log_tail(&path, LOG_READ_LIMIT);
        Ok(PluginLog {
            path,
            text,
            truncated,
        })
    }

    /// Runs the plugin's save-settings action with `values`, a JSON object of the settings to
    /// change. The plugin checks and saves them; a refusal comes back as its exit code and stderr.
    /// A saved change can change which prerequisites are needed, so PT checks them again.
    pub async fn save_settings(
        &self,
        plugin: &str,
        values: &str,
    ) -> Result<ActionOutput, PluginError> {
        let values: serde_json::Map<String, Value> =
            serde_json::from_str(values).map_err(|_| {
                PluginError::InvalidRequest("The settings must be a JSON object.".to_owned())
            })?;
        // The check after a save runs get-settings, so it holds the lock as the save does.
        let _running = self.inner.lock_actions(plugin).await?;
        let output = self
            .run_action_locked(
                ActionRequest {
                    plugin: plugin.to_owned(),
                    action: SAVE_SETTINGS_ACTION.to_owned(),
                    args: vec![Value::Object(values).to_string()],
                    confirmed_fingerprint: None,
                },
                &|_| {},
            )
            .await?;
        if output.exit_code == Some(0) {
            let installed = self.inner.installed(plugin)?;
            let (prerequisites, settings_error) = self.inner.check_prerequisites(&installed).await;
            if let Some(entry) = self.inner.plugins().get_mut(plugin) {
                entry.prerequisites = prerequisites;
                entry.settings_error = settings_error;
            }
            self.inner.notify(plugin);
        }
        Ok(output)
    }

    /// What PT does when it quits: stop every command it runs and every start command it started,
    /// each with SIGTERM to its process group and SIGKILL after a grace period, and stop watching.
    /// A copy started elsewhere keeps running. With plugin users, every process of each plugin's
    /// user then stops, such as one that left its group.
    pub async fn shutdown(&self) {
        let inner = &self.inner;
        inner.quitting.send_replace(true);
        drop(inner.runs_sender().take());
        let _operations = inner.operations.lock().await;
        let uids = inner.plugin_uids();
        let (started, watchers): (Vec<Started>, Vec<StateWatcher>) = {
            let mut plugins = inner.plugins();
            let started = plugins
                .values_mut()
                .filter_map(|plugin| plugin.started.take())
                .collect();
            let watchers = plugins
                .values_mut()
                .filter_map(|plugin| plugin.watcher.take())
                .collect();
            (started, watchers)
        };
        drop(watchers);
        // Each supervisor stops its own process group, so the groups stop at the same time.
        let supervisors: Vec<JoinHandle<()>> = started
            .into_iter()
            .map(|started| {
                let _ = started.stop.send(());
                started.supervisor
            })
            .collect();
        for supervisor in supervisors {
            let _ = supervisor.await;
        }
        let mut runs_finished = inner.runs_finished.lock().await;
        let _ = tokio::time::timeout(
            run::STOP_GRACE + Duration::from_secs(3),
            runs_finished.recv(),
        )
        .await;
        for uid in uids {
            let _ = inner.commands.stop_all(uid).await;
        }
    }
}

impl Inner {
    fn plugins(&self) -> MutexGuard<'_, BTreeMap<String, Plugin>> {
        self.plugins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn runs_sender(&self) -> MutexGuard<'_, Option<mpsc::Sender<()>>> {
        self.runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn action_lock(&self, name: &str) -> Arc<tokio::sync::RwLock<()>> {
        let mut locks = self
            .action_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(locks.entry(name.to_owned()).or_default())
    }

    /// Holds the installed plugin's action lock shared, as an action does while it runs.
    async fn lock_actions(
        &self,
        name: &str,
    ) -> Result<tokio::sync::OwnedRwLockReadGuard<()>, PluginError> {
        self.installed(name)?;
        Ok(self.action_lock(name).read_owned().await)
    }

    fn begin_run(&self) -> Result<mpsc::Sender<()>, PluginError> {
        self.runs_sender().clone().ok_or(PluginError::Quitting)
    }

    fn staging(&self) -> PathBuf {
        self.config.plugins_dir.join(STAGING_DIR)
    }

    /// Where the start command's output goes.
    fn log_path(&self, name: &str) -> PathBuf {
        self.config.plugins_dir.join(format!("{name}.log"))
    }

    /// The user `installed`'s commands run as: none on the Mac; with plugin users, its own, once
    /// eevee's check has shown, since PT opened, that it's kept apart and its state folder and
    /// home (`<plugins folder>/<name>.home`, outside the watched state folder) are its own; else
    /// why not, as for a plugin whose files PT couldn't read.
    async fn user(&self, installed: &Installed) -> Result<Option<PluginUser>, PluginError> {
        if let Some(error) = &installed.unreadable {
            return Err(PluginError::Manifest(error.clone()));
        }
        if !self.config.plugin_users {
            return Ok(None);
        }
        let name = &installed.manifest.name;
        let refused = |reason: String| PluginError::UserRefused {
            plugin: name.clone(),
            reason,
        };
        let uid = installed.uid.ok_or_else(|| {
            refused("it has no uid, as a plugin run from a folder in place doesn't; install it from a release".to_owned())
        })?;
        let home = self.config.plugins_dir.join(format!("{name}.home"));
        if !self.ready_users().contains(&uid) {
            user::kept_apart(uid).await.map_err(refused)?;
            user::own_folder(&self.config.state_home.join(name), uid)
                .and_then(|()| user::own_folder(&self.config.cache_home.join(name), uid))
                .and_then(|()| user::own_folder(&home, uid))
                .map_err(|error| refused(format!("its folders aren't ready: {error}")))?;
            self.ready_users().insert(uid);
        }
        Ok(Some(PluginUser { uid, home }))
    }

    fn confirmations(&self) -> MutexGuard<'_, Confirmations> {
        self.confirmations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Notes that the user confirmed `plugin`'s request `fingerprint`, which PT showed it.
    fn confirmed(&self, plugin: &str, fingerprint: &str) {
        let mut confirmations = self.confirmations();
        let shown = confirmations
            .shown
            .iter()
            .position(|(name, shown, _)| name == plugin && shown == fingerprint);
        if let Some(index) = shown {
            let entry = confirmations.shown.remove(index);
            Confirmations::keep(&mut confirmations.confirmed, entry);
            // Confirmed again, as after Put back was refused: its ids can be used once more.
            confirmations
                .spent
                .retain(|(name, spent, _)| !(name == plugin && spent == fingerprint));
        }
    }

    fn ready_users(&self) -> MutexGuard<'_, BTreeSet<u32>> {
        self.ready_users
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn insert(&self, installed: Installed) {
        let name = installed.manifest.name.clone();
        let plugin = Plugin {
            state_dir: self.config.state_home.join(&name),
            // Until PT reads the settings, a program that depends on them counts as needed.
            prerequisites: prerequisites::check(
                &installed.manifest.prerequisites,
                None,
                &child_path(),
            ),
            installed,
            settings_error: None,
            started: None,
            last_exit: None,
            watcher: None,
        };
        self.plugins().insert(name, plugin);
    }

    /// An action of plugin `name` with no time limit that runs now, if any.
    fn unlimited_run(&self, name: &str) -> Option<String> {
        self.unlimited_runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .find(|(plugin, _)| plugin == name)
            .map(|(_, action)| action.clone())
    }

    fn installed(&self, name: &str) -> Result<Installed, PluginError> {
        self.plugins()
            .get(name)
            .map(|plugin| plugin.installed.clone())
            .ok_or_else(|| PluginError::UnknownPlugin(name.to_owned()))
    }

    fn notify(&self, name: &str) {
        let _ = self.changes.send(PluginChange {
            plugin: name.to_owned(),
            files: Some(Vec::new()),
        });
    }

    fn watch(&self, name: &str) {
        let mut plugins = self.plugins();
        let Some(plugin) = plugins.get_mut(name) else {
            return;
        };
        if plugin.watcher.is_none() {
            // A plugin works without the watch; the UI then hears of its files only when it asks.
            plugin.watcher =
                StateWatcher::start(name.to_owned(), &plugin.state_dir, self.changes.clone()).ok();
        }
    }

    /// Stops the plugin `name` as `stop_started` does and forgets it. A process that outlives a
    /// failed kill runs as the user of the copy that replaces it, so it gets nothing new.
    async fn remove(&self, name: &str) {
        let _ = self.stop_started(name).await;
        let removed = self.plugins().remove(name);
        // Its watch stops here, outside the lock.
        drop(removed);
    }

    /// Stops the start command PT started for `name`, if any. With plugin users, every process of
    /// the plugin's user then stops, after its group's grace period: one that left the group, its
    /// running actions, and what they left.
    async fn stop_started(&self, name: &str) -> io::Result<()> {
        let (started, uid) = self
            .plugins()
            .get_mut(name)
            .map(|plugin| (plugin.started.take(), plugin.installed.uid))
            .unwrap_or_default();
        if let Some(started) = started {
            let _ = started.stop.send(());
            let _ = started.supervisor.await;
        }
        match uid {
            Some(uid) if self.config.plugin_users => self.commands.stop_all(uid).await,
            _ => Ok(()),
        }
    }

    /// The uids of the plugins' users, with plugin users; none on the Mac.
    fn plugin_uids(&self) -> Vec<u32> {
        if !self.config.plugin_users {
            return Vec::new();
        }
        self.plugins()
            .values()
            .filter_map(|plugin| plugin.installed.uid)
            .collect()
    }

    /// Checks the prerequisites and starts the start command, unless one is missing, PT is
    /// quitting, or a copy already holds the run lock.
    async fn apply_start_rule(self: &Arc<Self>, name: &str) {
        let Some((installed, state_dir, running)) = self.plugins().get(name).map(|plugin| {
            (
                plugin.installed.clone(),
                plugin.state_dir.clone(),
                plugin.started.is_some(),
            )
        }) else {
            return;
        };
        if running {
            return;
        }
        let user = match self.user(&installed).await {
            Ok(user) => user,
            Err(error) => {
                if let Some(plugin) = self.plugins().get_mut(name) {
                    plugin.last_exit = Some(PluginExit {
                        code: None,
                        output: format!("Prompting Time didn't start it: {error}"),
                    });
                }
                self.notify(name);
                return;
            }
        };
        let (prerequisites, settings_error) = self.check_prerequisites(&installed).await;
        let ready = settings_error.is_none()
            && prerequisites
                .iter()
                .all(|prerequisite| !prerequisite.needed || prerequisite.path.is_some());
        if let Some(plugin) = self.plugins().get_mut(name) {
            plugin.prerequisites = prerequisites;
            plugin.settings_error = settings_error;
        }
        // Read before the await below: the watch's guard must not be held across it.
        let quitting = *self.quitting.borrow();
        if ready
            && !quitting
            && run::run_lock_holder(
                &state_dir,
                installed.manifest.start_program(),
                installed.uid,
            )
            .await
            .is_none()
        {
            let running = match &user {
                Some(user) => Some(self.commands.begin(user.uid).await),
                None => None,
            };
            self.start(name, &installed, user.as_ref(), running);
        }
        self.notify(name);
    }

    /// Starts the start command, which `running` counts as its user's until it ends.
    fn start(
        self: &Arc<Self>,
        name: &str,
        installed: &Installed,
        user: Option<&PluginUser>,
        running: Option<user::Running>,
    ) {
        let start = &installed.manifest.start;
        let mut command = run::plugin_command(
            &installed.folder.join(&start[0]),
            &start[1..],
            &installed.folder,
            &self.config.state_home,
            &self.config.cache_home,
            self.config.withheld_variables,
            user,
        );
        self.give_needs(installed, &mut command);
        let log = self.log_path(name);
        // The lock stays held from the spawn until Started is stored, so the supervisor cannot
        // record an exit before PT records the start.
        let mut plugins = self.plugins();
        let Some(plugin) = plugins.get_mut(name) else {
            return;
        };
        match run::spawn_start(command, &log, user.map(|user| user.uid)) {
            Ok(process) => {
                let generation = self.generations.fetch_add(1, Ordering::Relaxed);
                let (stop, stopped) = oneshot::channel();
                plugin.started = Some(Started {
                    pid: process.id().unwrap_or_default(),
                    generation,
                    stop,
                    supervisor: tokio::spawn(supervise(
                        Arc::downgrade(self),
                        name.to_owned(),
                        generation,
                        process,
                        stopped,
                        log,
                        running,
                    )),
                });
                plugin.last_exit = None;
            }
            Err(error) => {
                plugin.last_exit = Some(PluginExit {
                    code: None,
                    output: format!("Prompting Time could not start {}: {error}", start[0]),
                });
            }
        }
    }

    /// Records how the copy PT started ended: `None` when PT stopped it on purpose.
    fn record_exit(&self, name: &str, generation: u64, exit: Option<PluginExit>) {
        let mut plugins = self.plugins();
        let Some(plugin) = plugins.get_mut(name) else {
            return;
        };
        match &plugin.started {
            // A newer copy runs, so this exit is old news.
            Some(started) if started.generation != generation => return,
            Some(_) => plugin.started = None,
            None => {}
        }
        plugin.last_exit = exit;
    }

    /// Gives `command` what the user allowed the plugin: where the storage helper listens, to a
    /// plugin allowed `machine_storage`, as the helper checks the grant again at each request; and
    /// the Forge key file's key, read now, to one allowed `forge_key`. No other command gets
    /// `WANDB_API_KEY`, not even from PT's own environment, such as a Mac app started from a
    /// terminal that set it.
    fn give_needs(&self, installed: &Installed, command: &mut tokio::process::Command) {
        command.env_remove(STORAGE_HELPER_VARIABLE);
        if let Some(socket) = self.storage_socket.get()
            && installed.allowed(Need::MachineStorage)
        {
            command.env(STORAGE_HELPER_VARIABLE, socket);
        }
        command.env_remove(forge_key::VARIABLE);
        if let Some(file) = &self.config.forge_key_file
            && installed.allowed(Need::ForgeKey)
            && let Some(key) = forge_key::read(file)
        {
            command.env(forge_key::VARIABLE, key);
        }
    }
    async fn check_prerequisites(
        &self,
        installed: &Installed,
    ) -> (Vec<PrerequisiteStatus>, Option<String>) {
        let manifest = &installed.manifest;
        let depends_on_settings = manifest
            .prerequisites
            .iter()
            .any(|prerequisite| prerequisite.only_when.is_some());
        let (settings, settings_error) = if depends_on_settings {
            match self.read_settings(installed).await {
                Ok(settings) => (Some(settings), None),
                Err(error) => (None, Some(error)),
            }
        } else {
            (None, None)
        };
        (
            prerequisites::check(&manifest.prerequisites, settings.as_ref(), &child_path()),
            settings_error,
        )
    }

    async fn read_settings(&self, installed: &Installed) -> Result<Value, String> {
        let action = installed
            .manifest
            .action(GET_SETTINGS_ACTION)
            .expect("a manifest whose prerequisites depend on settings has get-settings");
        let finished = self
            .run_command(installed, action, Vec::new(), &|_| {})
            .await
            .map_err(|error| error.to_string())?;
        if !finished.status.success() {
            let stderr = String::from_utf8_lossy(&finished.stderr).trim().to_owned();
            return Err(if stderr.is_empty() {
                format!("{GET_SETTINGS_ACTION} failed with {}", finished.status)
            } else {
                stderr
            });
        }
        serde_json::from_slice::<Value>(&finished.stdout)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| format!("{GET_SETTINGS_ACTION} did not print the settings as JSON"))
    }

    /// Runs `action`'s command (a path in the plugin's folder and its fixed arguments), then
    /// `extra`, as the plugin's user, and kills its process group once it runs past the action's
    /// time limit. Each line the command writes to its progress file goes to `report`; the file is
    /// removed when the command ends.
    async fn run_command(
        &self,
        installed: &Installed,
        action: &Action,
        extra: Vec<String>,
        report: &(dyn Fn(String) + Sync),
    ) -> Result<run::Finished, PluginError> {
        let _run = self.begin_run()?;
        let user = self.user(installed).await?;
        let owner = user.as_ref().map(|user| user.uid);
        // Declared before the run, so it ends after the run's process group is killed.
        let _running = match owner {
            Some(uid) => Some(self.commands.begin(uid).await),
            None => None,
        };
        let folder = &installed.folder;
        let mut args = action.command[1..].to_vec();
        args.extend(extra);
        let mut command = run::plugin_command(
            &folder.join(&action.command[0]),
            &args,
            folder,
            &self.config.state_home,
            &self.config.cache_home,
            self.config.withheld_variables,
            user.as_ref(),
        );
        self.give_needs(installed, &mut command);
        let staging = self.staging();
        // Declared before the run, so it outlives a run dropped at the deadline below.
        let progress =
            run::ProgressFile::create(&staging, owner).map_err(|source| PluginError::Io {
                context: format!("could not prepare the progress file of {}", action.name),
                source,
            })?;
        command.env(run::PROGRESS_VARIABLE, progress.path());
        let run = progress.watch(
            run::run_to_end(command, &staging, self.quitting.subscribe(), owner),
            report,
        );
        // An action with no limit runs until it ends, or until the app quits.
        let Some(limit) = action.time_limit() else {
            return run.await;
        };
        // Dropping the run at the deadline drops its OwnedProcess, which sends SIGKILL to the whole
        // process group; the caller then drops the plugin's action lock as it returns the error.
        tokio::time::timeout(limit, run)
            .await
            .map_err(|_| PluginError::TimedOut {
                action: action.name.clone(),
                seconds: limit.as_secs(),
            })?
    }

    async fn snapshot(&self, name: &str) -> Option<PluginSnapshot> {
        let (mut snapshot, started_pid, last_exit, uid) = {
            let plugins = self.plugins();
            let plugin = plugins.get(name)?;
            (
                PluginSnapshot {
                    manifest: plugin.installed.manifest.clone(),
                    source: plugin.installed.source.clone(),
                    folder: plugin.installed.folder.clone(),
                    state_folder: plugin.state_dir.clone(),
                    settings_schema: plugin.installed.settings_schema.clone(),
                    prerequisites: plugin.prerequisites.clone(),
                    settings_error: plugin.settings_error.clone(),
                    process: PluginProcess::NotRunning { exit: None },
                    grants: plugin.installed.grants.clone(),
                    own_user: self.config.plugin_users,
                    held: self
                        .config
                        .storage_helper
                        .as_ref()
                        .filter(|_| self.config.plugin_users)
                        .map_or((0, 0), |helper| storage_helper::held_by(&helper.held, name)),
                },
                plugin.started.as_ref().map(|started| started.pid),
                plugin.last_exit.clone(),
                plugin.installed.uid,
            )
        };
        snapshot.process = match started_pid {
            Some(pid) => PluginProcess::Started { pid },
            None => match run::run_lock_holder(
                &snapshot.state_folder,
                snapshot.manifest.start_program(),
                uid,
            )
            .await
            {
                Some(pid) => PluginProcess::RunningElsewhere { pid },
                None => PluginProcess::NotRunning { exit: last_exit },
            },
        };
        Some(snapshot)
    }
}

/// How often, in milliseconds, a plugin's record takes its last use of the storage helper.
const USED_EVERY: i64 = 60_000;

/// The plugin host as the storage helper sees it, which it outlives at quit.
impl storage_helper::Grants for Weak<Inner> {
    fn allowed(&self, uid: u32) -> Option<String> {
        let inner = self.upgrade()?;
        let plugins = inner.plugins();
        plugins
            .iter()
            .find(|(_, plugin)| {
                plugin.installed.uid == Some(uid)
                    && plugin.installed.unreadable.is_none()
                    && plugin.installed.allowed(Need::MachineStorage)
            })
            .map(|(name, _)| name.clone())
    }

    fn confirmed(&self, plugin: &str, fingerprint: &str) -> Option<String> {
        let inner = self.upgrade()?;
        let confirmations = inner.confirmations();
        confirmations
            .confirmed
            .iter()
            .find(|(name, confirmed, _)| name == plugin && confirmed == fingerprint)
            .map(|(_, _, text)| text.clone())
    }

    /// Uses `id` of the confirmed request `fingerprint` up, as [`storage_helper::Grants::spend`]
    /// says, first forgetting the uses of requests no longer confirmed.
    fn spend(&self, plugin: &str, fingerprint: &str, id: &str) -> bool {
        let Some(inner) = self.upgrade() else {
            return false;
        };
        let mut confirmations = inner.confirmations();
        let Confirmations {
            confirmed, spent, ..
        } = &mut *confirmations;
        spent.retain(|(name, kept, _)| {
            confirmed
                .iter()
                .any(|(other, fingerprint, _)| other == name && fingerprint == kept)
        });
        spent.insert((plugin.to_owned(), fingerprint.to_owned(), id.to_owned()))
    }

    /// Records `at` as the plugin's last use of `machine_storage` in its record, at most once a
    /// minute (`USED_EVERY`), so Access shows it after a restart. It writes under the lock installs
    /// and access changes hold, so it never writes over theirs; while one runs, it leaves this use
    /// to the next.
    fn used(&self, plugin: &str, at: i64) {
        let Some(inner) = self.upgrade() else {
            return;
        };
        let Ok(_operations) = inner.operations.try_lock() else {
            return;
        };
        let installed = {
            let mut plugins = inner.plugins();
            let Some(grant) = plugins.get_mut(plugin).and_then(|plugin| {
                plugin
                    .installed
                    .grants
                    .iter_mut()
                    .find(|grant| grant.need == Need::MachineStorage)
            }) else {
                return;
            };
            if grant.last_used.is_some_and(|last| at < last + USED_EVERY) {
                return;
            }
            grant.last_used = Some(at);
            plugins[plugin].installed.clone()
        };
        if let Err(error) = install::write_record(&inner.config.plugins_dir, &installed) {
            eprintln!("prompting-time: {error}");
        }
        inner.notify(plugin);
    }
}

/// Owns the start command PT started until it exits or PT stops it, then records how it ended.
/// `_running` counts it as its user's command until then.
async fn supervise(
    host: Weak<Inner>,
    name: String,
    generation: u64,
    mut process: OwnedProcess,
    mut stop: oneshot::Receiver<()>,
    log: PathBuf,
    _running: Option<user::Running>,
) {
    let (status, stopped) = tokio::select! {
        status = process.wait() => (status, false),
        // A dropped sender stops the process too, so no copy outlives its record.
        _ = &mut stop => (process.stop(run::STOP_GRACE).await, true),
    };
    let exit = match status {
        // PT stopped it on purpose: on request, on quitting, or to replace it, so it did not fail.
        Ok(_) if stopped => None,
        Ok(status) => Some(PluginExit {
            code: status.code(),
            output: run::log_tail(&log, run::EXIT_LOG_LIMIT).0,
        }),
        Err(error) => Some(PluginExit {
            code: None,
            output: format!("Prompting Time could not wait for the process: {error}"),
        }),
    };
    if let Some(host) = host.upgrade() {
        host.record_exit(&name, generation, exit);
        host.notify(&name);
    }
}

pub fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// The fingerprint on the last line a `--print` run printed, as `fingerprint: <hex>`.
fn printed_fingerprint(stdout: &str) -> Option<String> {
    let line = stdout.lines().rev().find(|line| !line.trim().is_empty())?;
    let fingerprint = line.trim().strip_prefix("fingerprint: ")?;
    is_sha256_hex(fingerprint).then(|| fingerprint.to_owned())
}

/// The text of the file a `--print` run saved its request in: a file inside the plugin's state
/// folder that the output names by its absolute path, as Whooper's submit prints `printed the
/// request to <path>; nothing posted`, and whose SHA-256 is the printed fingerprint. The checksum
/// means the confirmation shows exactly the request that `--expect <fingerprint>` runs. A path is
/// read up to the next whitespace, so a state folder whose path holds a space has no preview, and
/// its confirm actions cannot run. The file is read as `user::open_own` opens it for `owner`, the
/// plugin's user, if not PT's.
fn saved_preview(
    stdout: &str,
    state_dir: &Path,
    fingerprint: &str,
    owner: Option<u32>,
) -> Option<String> {
    // The state folder and the printed path can name the same place differently, such as /var
    // and /private/var on macOS.
    let root = state_dir.canonicalize().ok()?;
    stdout
        .split_whitespace()
        .map(|word| word.trim_end_matches([';', ',', ':', '.']))
        .filter(|word| word.starts_with('/'))
        .find_map(|word| {
            let file = Path::new(word).canonicalize().ok()?;
            if !file.starts_with(&root) {
                return None;
            }
            let mut bytes = Vec::new();
            user::open_own(&file, owner)
                .ok()?
                .take(PREVIEW_LIMIT + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() as u64 > PREVIEW_LIMIT {
                return None;
            }
            if format!("{:x}", Sha256::digest(&bytes)) != fingerprint {
                return None;
            }
            String::from_utf8(bytes).ok()
        })
}

/// An action with no time limit that runs, listed in `Inner::unlimited_runs` until it ends.
struct UnlimitedRun {
    inner: Arc<Inner>,
    entry: (String, String),
}

impl UnlimitedRun {
    fn begin(inner: &Arc<Inner>, plugin: &str, action: &str) -> Self {
        let entry = (plugin.to_owned(), action.to_owned());
        inner
            .unlimited_runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(entry.clone());
        Self {
            inner: Arc::clone(inner),
            entry,
        }
    }
}

impl Drop for UnlimitedRun {
    fn drop(&mut self) {
        let mut runs = self
            .inner
            .unlimited_runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(index) = runs.iter().position(|run| run == &self.entry) {
            runs.remove(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    #[test]
    fn the_fingerprint_comes_from_the_last_line_only() {
        let hex = "a".repeat(64);
        assert_eq!(
            printed_fingerprint(&format!(
                "printed the request to submit-request.json; nothing posted\nfingerprint: {hex}\n\n"
            )),
            Some(hex.clone())
        );
        assert_eq!(
            printed_fingerprint(&format!("fingerprint: {hex}\nmore output\n")),
            None
        );
        assert_eq!(
            printed_fingerprint(&format!("fingerprint: {}", "A".repeat(64))),
            None
        );
        assert_eq!(printed_fingerprint("fingerprint: abc"), None);
        assert_eq!(printed_fingerprint(""), None);
    }
    /// A state folder holding `request`, and the --print output that names its file.
    fn saved(request: &[u8]) -> (tempfile::TempDir, PathBuf, String) {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir_all(state.join("runs/run-1")).unwrap();
        let file = state.join("runs/run-1/submit-request.json");
        fs::write(&file, request).unwrap();
        (root, file, format!("{:x}", Sha256::digest(request)))
    }

    #[test]
    fn a_preview_is_the_named_file_in_the_state_folder_whose_sha256_is_the_fingerprint() {
        let (root, file, fingerprint) = saved(b"request for run-1");
        let state = root.path().join("state");
        for stdout in [
            format!(
                "printed the request to {}; nothing posted\n",
                file.display()
            ),
            format!("saved {}.\nfingerprint: {fingerprint}\n", file.display()),
            format!("{},", file.display()),
        ] {
            assert_eq!(
                saved_preview(&stdout, &state, &fingerprint, None).as_deref(),
                Some("request for run-1"),
                "{stdout}"
            );
        }
        // A path that names the file another way, through `..`, is the same file.
        let roundabout = state.join("runs/../runs/run-1/submit-request.json");
        assert_eq!(
            saved_preview(
                &roundabout.display().to_string(),
                &state,
                &fingerprint,
                None
            )
            .as_deref(),
            Some("request for run-1")
        );
        for stdout in [
            String::new(),
            "printed the request to runs/run-1/submit-request.json".to_owned(),
            format!("printed the request to {}x", file.display()),
            format!("printed the request to {}", state.display()),
        ] {
            assert_eq!(
                saved_preview(&stdout, &state, &fingerprint, None),
                None,
                "{stdout}"
            );
        }
        assert_eq!(
            saved_preview(&file.display().to_string(), &state, &"0".repeat(64), None),
            None,
            "a file whose SHA-256 is not the fingerprint"
        );
        assert_eq!(
            saved_preview(
                &file.display().to_string(),
                &root.path().join("missing"),
                &fingerprint,
                None
            ),
            None,
            "a state folder that does not exist"
        );
    }

    #[test]
    fn a_preview_is_never_a_pipe_or_another_users_file() {
        let (root, file, fingerprint) = saved(b"request for run-1");
        let state = root.path().join("state");
        let uid = fs::metadata(&file).unwrap().uid();
        let named = file.display().to_string();
        assert!(saved_preview(&named, &state, &fingerprint, Some(uid)).is_some());
        assert_eq!(
            saved_preview(&named, &state, &fingerprint, Some(uid + 1)),
            None
        );

        let pipe = state.join("runs/run-1/pipe.json");
        user::tests::fifo(&pipe);
        let named = pipe.display().to_string();
        let preview =
            user::tests::promptly(move || saved_preview(&named, &state, &fingerprint, None));
        assert_eq!(preview, None);
    }

    #[test]
    fn a_preview_is_never_a_file_outside_the_state_folder_too_large_or_not_text() {
        let (root, _, fingerprint) = saved(b"request for run-1");
        let state = root.path().join("state");
        let outside = root.path().join("outside.json");
        fs::write(&outside, b"request for run-1").unwrap();
        let link = state.join("runs/run-1/link.json");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        for file in [&outside, &link] {
            assert_eq!(
                saved_preview(&file.display().to_string(), &state, &fingerprint, None),
                None,
                "{}",
                file.display()
            );
        }

        let large = vec![b'x'; usize::try_from(PREVIEW_LIMIT).unwrap() + 1];
        let (root, file, fingerprint) = saved(&large);
        assert_eq!(
            saved_preview(
                &file.display().to_string(),
                &root.path().join("state"),
                &fingerprint,
                None
            ),
            None,
            "larger than the preview limit"
        );
        let (root, file, fingerprint) = saved(&[0xff, 0xfe]);
        assert_eq!(
            saved_preview(
                &file.display().to_string(),
                &root.path().join("state"),
                &fingerprint,
                None
            ),
            None,
            "not UTF-8"
        );
    }

    /// A request the user confirms again, once PT showed it again, can be used again by the
    /// storage helper, once more; without that, a second use is refused.
    #[tokio::test]
    async fn a_request_confirmed_again_can_be_used_again() {
        use storage_helper::Grants;

        let root = tempfile::tempdir().unwrap();
        let host = PluginHost::new(PluginHostConfig::new(
            root.path().join("plugins"),
            root.path().join("state"),
            root.path().join("cache"),
        ))
        .unwrap();
        let grants = Arc::downgrade(&host.inner);
        let fingerprint = "c".repeat(64);
        let confirm = || {
            let shown = (
                "cleaner".to_owned(),
                fingerprint.clone(),
                "{\"restore\":[\"held-1-1\"]}".to_owned(),
            );
            Confirmations::keep(&mut host.inner.confirmations().shown, shown);
            host.inner.confirmed("cleaner", &fingerprint);
        };
        confirm();
        assert!(grants.spend("cleaner", &fingerprint, "held-1-1"));
        assert!(!grants.spend("cleaner", &fingerprint, "held-1-1"));
        confirm();
        assert!(grants.spend("cleaner", &fingerprint, "held-1-1"));
        // Run again without being shown and confirmed again: still used.
        host.inner.confirmed("cleaner", &fingerprint);
        assert!(!grants.spend("cleaner", &fingerprint, "held-1-1"));
    }

    /// The storage helper's view of the host: a plugin's user is allowed while its grant holds,
    /// so taking access back refuses its next request; and `remove` acts only on a request the user
    /// confirmed after PT showed it.
    #[tokio::test]
    async fn the_storage_helper_sees_each_grant_and_confirmation_as_it_is_now() {
        use storage_helper::Grants;

        let root = tempfile::tempdir().unwrap();
        let host = PluginHost::new(PluginHostConfig::new(
            root.path().join("plugins"),
            root.path().join("state"),
            root.path().join("cache"),
        ))
        .unwrap();
        let folder = root.path().join("cleaner");
        let manifest = serde_json::json!({
            "manifest_version": 1, "name": "cleaner", "title": "Cleaner", "version": "0.1.0",
            "description": "Invented.", "start": ["bin/run"], "prerequisites": [],
            "page": { "entry": "page/index.html", "protocol": 2 }, "settings": "settings.json",
            "actions": [], "needs": ["machine_storage"]
        });
        let source = PluginSource::Folder {
            path: folder.clone(),
        };
        host.inner.insert(Installed {
            grants: vec![Grant {
                need: Need::MachineStorage,
                origin: install::origin(&source),
                granted_at: 1,
                last_used: None,
            }],
            source,
            folder,
            manifest: Manifest::parse(manifest.to_string().as_bytes()).unwrap(),
            settings_schema: "{}".to_owned(),
            uid: Some(20001),
            unreadable: None,
        });
        let grants = Arc::downgrade(&host.inner);
        assert_eq!(grants.allowed(20001).as_deref(), Some("cleaner"));
        assert_eq!(grants.allowed(20002), None);

        // Shown, then confirmed: only then does the helper see the request.
        let fingerprint = "a".repeat(64);
        let shown = (
            "cleaner".to_owned(),
            fingerprint.clone(),
            "{\"remove\":[\"id\"]}".to_owned(),
        );
        Confirmations::keep(&mut host.inner.confirmations().shown, shown);
        assert_eq!(grants.confirmed("cleaner", &fingerprint), None);
        host.inner.confirmed("cleaner", &"b".repeat(64));
        host.inner.confirmed("cleaner", &fingerprint);
        assert_eq!(
            grants.confirmed("cleaner", &fingerprint).as_deref(),
            Some("{\"remove\":[\"id\"]}")
        );
        assert_eq!(grants.confirmed("other", &fingerprint), None);
        assert!(grants.spend("cleaner", &fingerprint, "id"));
        assert!(!grants.spend("cleaner", &fingerprint, "id"));
        assert!(grants.spend("cleaner", &fingerprint, "other-id"));

        // Its last use goes to its record, at most once a minute, so a restart keeps it however
        // much another plugin used the helper since.
        let record = || {
            let text = fs::read_to_string(root.path().join("plugins/cleaner.json")).unwrap();
            serde_json::from_str::<serde_json::Value>(&text).unwrap()["grants"][0]["lastUsed"]
                .as_i64()
        };
        grants.used("cleaner", 100_000);
        assert_eq!(record(), Some(100_000));
        grants.used("cleaner", 130_000);
        grants.used("cleaner", 5);
        assert_eq!(record(), Some(100_000));
        let busy = PluginSource::Folder {
            path: root.path().join("busy"),
        };
        let mut other = host.inner.plugins()["cleaner"].installed.clone();
        other.manifest.name = "busy".to_owned();
        other.uid = Some(20002);
        other.source = busy.clone();
        other.grants[0].origin = install::origin(&busy);
        host.inner.insert(other);
        for minute in 0..4000 {
            grants.used("busy", 200_000 + minute * USED_EVERY);
        }
        assert_eq!(record(), Some(100_000));
        let snapshot = host.inner.snapshot("cleaner").await.unwrap();
        assert_eq!(snapshot.grants[0].last_used, Some(100_000));
        let restarted = install::load_records(&root.path().join("plugins"));
        let cleaner = restarted
            .iter()
            .find(|plugin| plugin.manifest.name == "cleaner")
            .unwrap();
        assert_eq!(cleaner.grants[0].last_used, Some(100_000));
        grants.used("cleaner", 161_000);
        assert_eq!(record(), Some(161_000));

        let removed = host
            .remove_access("cleaner", Need::MachineStorage)
            .await
            .unwrap();
        assert!(removed.grants.is_empty());
        assert_eq!(grants.allowed(20001), None);
        let record = fs::read_to_string(root.path().join("plugins/cleaner.json")).unwrap();
        assert!(record.contains("\"grants\": []"), "{record}");

        // Allowed again from Access: the next request is answered, and the record keeps it.
        let allowed = host
            .allow_access("cleaner", Need::MachineStorage)
            .await
            .unwrap();
        assert_eq!(allowed.grants.len(), 1);
        assert!(allowed.grants[0].granted_at > 1);
        assert_eq!(grants.allowed(20001).as_deref(), Some("cleaner"));
        let record = fs::read_to_string(root.path().join("plugins/cleaner.json")).unwrap();
        assert!(record.contains("machine_storage"), "{record}");
        // Twice is still one grant; a need the manifest doesn't declare is refused.
        let again = host
            .allow_access("cleaner", Need::MachineStorage)
            .await
            .unwrap();
        assert_eq!(again.grants, allowed.grants);
        let mut plain = host.inner.plugins()["cleaner"].installed.clone();
        plain.manifest.name = "plain".to_owned();
        plain.manifest.needs.clear();
        plain.grants.clear();
        plain.uid = Some(20003);
        host.inner.insert(plain);
        assert!(matches!(
            host.allow_access("plain", Need::MachineStorage).await,
            Err(PluginError::InvalidRequest(_))
        ));
    }
}
