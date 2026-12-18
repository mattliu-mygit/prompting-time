//! Where agent work runs: the jobs of Whooper, Golem, and Prompting Time in eevee's config
//! (`~/.config/eevee/config.toml`, or the file `$EEVEE_CONFIG` names), and the providers installed
//! in eevee's providers folder (`~/.local/share/eevee`, or `$EEVEE_PROVIDERS_HOME`), which
//! Prompting Time installs from a release archive, checks, and gives an API key.
//!
//! Every change loads the config right before it and saves it at once, through eevee's
//! `Document`, which keeps the file's comments and the keys the Settings screen doesn't know. A
//! provider's key goes once to `<provider> set-key` on its stdin; Prompting Time keeps no copy.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use eevee_sandbox::config::{CONFIG_VARIABLE, Document};
use eevee_sandbox::installed::{self, InstalledProvider};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::watch;

use crate::owned_process::OwnedProcess;
use crate::plugins::{PluginError, PluginSource, STAGING_DIR, fetch_and_unpack};
use crate::providers::child_path;

/// How long a provider's `check` or `set-key` may take before Prompting Time stops its process
/// group and says it didn't answer.
pub const CHECK_LIMIT: Duration = Duration::from_secs(30);
/// The end of a provider's stderr Prompting Time keeps, which holds its reason for failing.
const STDERR_KEEP: usize = 64 * 1024;
/// The reserved name for a product's own code path.
const LOCAL: &str = "local";
/// The product name Golem reads its settings under.
const GOLEM: &str = "golem";

/// Each job the Settings screen lists: its product's table in the config, its key, its label, and
/// whether the product can run it on a provider yet.
const JOBS: [(&str, &str, &str, bool); 7] = [
    ("whooper", "review", "Reviews", true),
    ("whooper", "ask", "Asks", false),
    ("whooper", "swarm", "Swarms", false),
    (GOLEM, "draft_calls", "Draft calls", true),
    (GOLEM, "judge_calls", "Judge calls", true),
    (GOLEM, "tool_calls", "Tool-using calls", true),
    ("prompting-time", "chats", "Chats", false),
];

/// Where the config and the providers are, and the program that downloads release archives.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionPaths {
    pub config: PathBuf,
    pub providers_dir: PathBuf,
    /// `/usr/bin/curl`, or a fake in tests.
    pub downloader: PathBuf,
}

impl ExecutionPaths {
    /// The paths eevee's products read: the config `$EEVEE_CONFIG` names, else
    /// `~/.config/eevee/config.toml`, and `installed::providers_dir()`. None without an absolute
    /// HOME, or when either variable names a relative path.
    pub fn from_environment() -> Option<Self> {
        let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let config = match set(CONFIG_VARIABLE) {
            Some(path) => PathBuf::from(path),
            None => PathBuf::from(set("HOME")?).join(".config/eevee/config.toml"),
        };
        let providers_dir = installed::providers_dir();
        (config.is_absolute() && providers_dir.is_absolute()).then(|| Self {
            config,
            providers_dir,
            downloader: PathBuf::from("/usr/bin/curl"),
        })
    }
}

/// What the Settings screen shows of where agent work runs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionSettings {
    /// The top-level `default`: the provider a job runs on when nothing else names one.
    pub default: Option<String>,
    pub jobs: Vec<JobSetting>,
    pub golem_images: GolemImages,
    /// The installed providers and any the config names that aren't installed, by name.
    pub providers: Vec<ProviderEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobSetting {
    /// The product's table in the config, such as `whooper`.
    pub product: String,
    /// The job's key in it, such as `review`.
    pub job: String,
    /// What the screen calls it, such as "Reviews".
    pub label: String,
    /// The provider the job's own key names, `local` included; None falls back to the defaults.
    pub provider: Option<String>,
    /// False for a job its product runs only locally for now.
    pub editable: bool,
}

/// The images Golem's environments start from on a provider.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GolemImages {
    /// `[golem] calls_image`, for draft and judge calls.
    pub calls_image: Option<String>,
    /// `[golem] tools_image`, for tool-using calls.
    pub tools_image: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderEntry {
    pub name: String,
    /// The manifest's title; the name for a provider that isn't installed.
    pub title: String,
    /// None for a provider that isn't installed.
    pub version: Option<String>,
    pub needs_key: bool,
    /// False for a provider the config names that isn't in the providers folder.
    pub installed: bool,
}

/// The changes one save makes, all or none.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExecutionSettingsChange {
    pub changes: Vec<SettingChange>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SettingChange {
    /// Sets the top-level `default`, or removes it for None.
    Default(Option<String>),
    /// Sets an editable job's provider, or removes its key for None so it falls back to the
    /// defaults.
    Job {
        product: String,
        job: String,
        provider: Option<String>,
    },
    /// Sets one of Golem's images, or removes it for None or a blank value.
    GolemImage {
        image: GolemImage,
        value: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GolemImage {
    Calls,
    Tools,
}

impl GolemImage {
    fn key(self) -> &'static str {
        match self {
            GolemImage::Calls => "calls_image",
            GolemImage::Tools => "tools_image",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExecutionError {
    /// A change or request the screen shouldn't have made, such as a job that only runs locally.
    #[error("{0}")]
    Invalid(String),
    /// The config couldn't be read or written.
    #[error("{0}")]
    Config(String),
    #[error("the download failed: {0}")]
    Download(String),
    #[error("the archive's SHA-256 is {actual}, not the expected {expected}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("the archive could not be unpacked: {0}")]
    Archive(String),
    /// The archive's provider.json is missing, doesn't fit, or doesn't speak contract version 1.
    #[error("{0}")]
    Manifest(String),
    #[error("no provider named {0} is installed")]
    NotInstalled(String),
    /// The provider's `check` or `set-key` ran past its limit, so its process group was stopped.
    /// `provider` is its title.
    #[error("{provider} didn't answer within {}", duration_words(*limit))]
    NoAnswer { provider: String, limit: Duration },
    /// The provider's `check` or `set-key` exited unsuccessfully; `reason` is its last stderr
    /// line, with any key in it replaced by •••. `provider` is its title.
    #[error("{provider}'s {command} failed: {reason}")]
    Failed {
        provider: String,
        command: &'static str,
        reason: String,
    },
    #[error("Prompting Time is quitting")]
    Quitting,
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
}

impl From<PluginError> for ExecutionError {
    fn from(error: PluginError) -> Self {
        match error {
            PluginError::InvalidRequest(message) => Self::Invalid(message),
            PluginError::Download(detail) => Self::Download(detail),
            PluginError::ChecksumMismatch { expected, actual } => {
                Self::ChecksumMismatch { expected, actual }
            }
            PluginError::Archive(detail) => Self::Archive(detail),
            PluginError::Quitting => Self::Quitting,
            PluginError::Io { context, source } => Self::Io { context, source },
            other => Self::Invalid(other.to_string()),
        }
    }
}

/// Reads and changes where agent work runs. One per app: it serializes installs and saves.
pub struct Execution {
    paths: ExecutionPaths,
    check_limit: Duration,
    /// Held while a save or an install loads, changes, and writes the config or the providers.
    changes: tokio::sync::Mutex<()>,
    /// Never set yet; downloads and unpacking stop when it is.
    quitting: watch::Sender<bool>,
}

impl Execution {
    pub fn new(paths: ExecutionPaths) -> Self {
        Self {
            paths,
            check_limit: CHECK_LIMIT,
            changes: tokio::sync::Mutex::new(()),
            quitting: watch::channel(false).0,
        }
    }

    /// The limit for a provider's `check` and `set-key`, `CHECK_LIMIT` unless a test shortens it.
    pub fn with_check_limit(mut self, limit: Duration) -> Self {
        self.check_limit = limit;
        self
    }

    pub fn paths(&self) -> &ExecutionPaths {
        &self.paths
    }

    pub fn load_settings(&self) -> Result<ExecutionSettings, ExecutionError> {
        let document = self.document()?;
        let installed = installed::list(&self.paths.providers_dir);
        let mut providers: BTreeMap<String, ProviderEntry> = installed
            .into_iter()
            .map(|provider| (provider.name.clone(), entry(provider)))
            .collect();
        let jobs: Vec<JobSetting> = JOBS
            .iter()
            .map(|&(product, job, label, editable)| JobSetting {
                product: product.to_owned(),
                job: job.to_owned(),
                label: label.to_owned(),
                provider: document.job(product, job),
                editable,
            })
            .collect();
        let default = document.default_provider();
        let named = provider_tables(&document)
            .into_iter()
            .chain(default.clone())
            .chain(jobs.iter().filter_map(|job| job.provider.clone()))
            .filter(|name| name != LOCAL);
        for name in named {
            providers
                .entry(name.clone())
                .or_insert_with(|| ProviderEntry {
                    title: name.clone(),
                    name,
                    version: None,
                    needs_key: false,
                    installed: false,
                });
        }
        Ok(ExecutionSettings {
            default,
            jobs,
            golem_images: GolemImages {
                calls_image: document.setting(GOLEM, GolemImage::Calls.key()),
                tools_image: document.setting(GOLEM, GolemImage::Tools.key()),
            },
            providers: providers.into_values().collect(),
        })
    }

    /// Makes every change or, when any is refused, none: only `default`, the editable jobs, and
    /// Golem's images change. A job or the default may name `local`, an installed provider, or one
    /// the config has a `[providers.<name>]` table for.
    pub async fn save_settings(
        &self,
        change: &ExecutionSettingsChange,
    ) -> Result<ExecutionSettings, ExecutionError> {
        let _changing = self.changes.lock().await;
        let mut document = self.document()?;
        let known: Vec<String> = installed::list(&self.paths.providers_dir)
            .into_iter()
            .map(|provider| provider.name)
            .chain(provider_tables(&document))
            .collect();
        let provider = |key: &str,
                        value: &Option<String>|
         -> Result<Option<String>, ExecutionError> {
            let Some(value) = value else {
                return Ok(None);
            };
            plain(key, value)?;
            let value = value.trim();
            if value == LOCAL || known.iter().any(|name| name == value) {
                Ok(Some(value.to_owned()))
            } else {
                Err(ExecutionError::Invalid(format!(
                    "{key} can't run on {value}: no provider by that name is installed or in the config."
                )))
            }
        };
        for change in &change.changes {
            match change {
                SettingChange::Default(value) => {
                    let value = provider("default", value)?;
                    document.set_default(value.as_deref()).map_err(invalid)?;
                }
                SettingChange::Job {
                    product,
                    job,
                    provider: value,
                } => {
                    let key = format!("{product}.{job}");
                    match JOBS.iter().find(|(p, j, ..)| p == product && j == job) {
                        None => {
                            return Err(ExecutionError::Invalid(format!(
                                "{key} isn't a job the Settings screen sets."
                            )));
                        }
                        Some((.., label, false)) => {
                            return Err(ExecutionError::Invalid(format!(
                                "{label} run locally only for now, so {key} can't change."
                            )));
                        }
                        Some(_) => {}
                    }
                    let value = provider(&key, value)?;
                    document
                        .set_job(product, job, value.as_deref())
                        .map_err(invalid)?;
                }
                SettingChange::GolemImage { image, value } => {
                    let key = format!("{GOLEM}.{}", image.key());
                    if let Some(value) = value {
                        plain(&key, value)?;
                    }
                    let value = value
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty());
                    document
                        .set_setting(GOLEM, image.key(), value)
                        .map_err(invalid)?;
                }
            }
        }
        document
            .save(&self.paths.config)
            .map_err(|error| ExecutionError::Config(error.message))?;
        self.load_settings()
    }

    /// Installs a provider from a release archive or an archive file, refused unless its SHA-256
    /// matches, it unpacks to one folder whose links stay inside it, its provider.json fits, and it
    /// speaks contract version 1. It is unpacked in `<providers>/.staging/<random>` and swapped
    /// into `<providers>/<name>` with one rename, so a provider of the same name is replaced whole
    /// or, when anything fails, left as it was. Then the config's `[providers.<name>] command`
    /// names it.
    pub async fn install_provider(
        &self,
        source: PluginSource,
    ) -> Result<ProviderEntry, ExecutionError> {
        let _changing = self.changes.lock().await;
        let staging = self.paths.providers_dir.join(STAGING_DIR);
        std::fs::create_dir_all(&staging).map_err(|source| ExecutionError::Io {
            context: format!("could not create {}", staging.display()),
            source,
        })?;
        // Dropping it deletes the work folder, with the replaced provider once it is swapped in.
        let unpacked = fetch_and_unpack(
            &self.paths.downloader,
            &staging,
            source,
            self.quitting.subscribe(),
        )
        .await?;
        check_links(&unpacked.folder)?;
        let provider = installed::read(&unpacked.folder)
            .map_err(|error| ExecutionError::Manifest(error.message))?;
        if !provider.contract_versions.contains(&1) {
            return Err(ExecutionError::Manifest(format!(
                "{} speaks contract versions {:?}, not contract version 1, which Prompting Time speaks.",
                provider.name, provider.contract_versions
            )));
        }
        if !Path::new(&provider.command[0]).is_file() {
            return Err(ExecutionError::Manifest(format!(
                "{}'s command names {}, which the archive doesn't hold.",
                provider.name,
                Path::new(&provider.command[0])
                    .strip_prefix(&provider.folder)
                    .unwrap_or(Path::new(&provider.command[0]))
                    .display()
            )));
        }
        let target = self.paths.providers_dir.join(&provider.name);
        swap_into_place(&unpacked.folder, &target)?;
        let provider =
            installed::read(&target).map_err(|error| ExecutionError::Manifest(error.message))?;
        let mut document = self.document()?;
        document
            .set_provider_command(&provider.name, &provider.command)
            .map_err(invalid)?;
        document.save(&self.paths.config).map_err(|error| {
            ExecutionError::Config(format!(
                "{} is installed, but its command couldn't be written to the config: {}",
                provider.name, error.message
            ))
        })?;
        Ok(entry(provider))
    }

    /// Runs `<provider> check`, which says whether the provider can work, such as whether its key
    /// is accepted. A provider that doesn't answer within the limit is stopped with its process
    /// group.
    pub async fn check_provider(&self, name: &str) -> Result<(), ExecutionError> {
        let provider = self.installed(name)?;
        self.run(&provider, "check", None).await
    }

    /// Runs `<provider> set-key` and writes `key`, one line, to its stdin, then closes it. The key
    /// is never an argument, never written anywhere else, and never in an error: a failure carries
    /// the provider's last stderr line with the key replaced by •••.
    pub async fn set_provider_key(&self, name: &str, key: &str) -> Result<(), ExecutionError> {
        let key = key.trim();
        if key.is_empty() {
            return Err(ExecutionError::Invalid("Enter the key to save.".to_owned()));
        }
        if key.chars().any(char::is_control) {
            return Err(ExecutionError::Invalid(
                "A key is one line, without tabs or other control characters.".to_owned(),
            ));
        }
        let provider = self.installed(name)?;
        self.run(&provider, "set-key", Some(key)).await
    }

    fn installed(&self, name: &str) -> Result<InstalledProvider, ExecutionError> {
        installed::list(&self.paths.providers_dir)
            .into_iter()
            .find(|provider| provider.name == name)
            .ok_or_else(|| ExecutionError::NotInstalled(name.to_owned()))
    }

    /// Runs `<provider> <verb>` in its folder within the limit, writing `key` to its stdin when
    /// given, and returns its last stderr line, with `key` hidden, when it fails.
    async fn run(
        &self,
        provider: &InstalledProvider,
        verb: &'static str,
        key: Option<&str>,
    ) -> Result<(), ExecutionError> {
        let mut command = Command::new(&provider.command[0]);
        command
            .args(&provider.command[1..])
            .arg(verb)
            .current_dir(&provider.folder)
            .env("PATH", child_path())
            .stdin(if key.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut process =
            OwnedProcess::spawn(&mut command).map_err(|source| ExecutionError::Io {
                context: format!("could not start {}", provider.command[0]),
                source,
            })?;
        let stdin = process.stdin.take();
        let stderr = process.stderr.take();
        let run = async {
            let write = async move {
                if let (Some(mut stdin), Some(key)) = (stdin, key) {
                    // A provider that exits without reading says why on stderr and in its status.
                    let _ = stdin.write_all(format!("{key}\n").as_bytes()).await;
                    let _ = stdin.shutdown().await;
                }
            };
            let ((), stderr) = tokio::join!(write, read_tail(stderr));
            let status = process.wait().await;
            (status, stderr)
        };
        let Ok((status, stderr)) = tokio::time::timeout(self.check_limit, run).await else {
            let _ = process.terminate().await;
            return Err(ExecutionError::NoAnswer {
                provider: provider.title.clone(),
                limit: self.check_limit,
            });
        };
        let status = status.map_err(|source| ExecutionError::Io {
            context: format!("could not wait for {}", provider.command[0]),
            source,
        })?;
        if status.success() {
            return Ok(());
        }
        let mut reason = failure_reason(&stderr, status);
        if let Some(key) = key {
            reason = reason.replace(key, "•••");
        }
        Err(ExecutionError::Failed {
            provider: provider.title.clone(),
            command: verb,
            reason,
        })
    }

    fn document(&self) -> Result<Document, ExecutionError> {
        Document::load(&self.paths.config).map_err(|error| ExecutionError::Config(error.message))
    }
}

fn entry(provider: InstalledProvider) -> ProviderEntry {
    ProviderEntry {
        name: provider.name,
        title: provider.title,
        version: Some(provider.version),
        needs_key: provider.needs_key,
        installed: true,
    }
}

/// The names of the config's `[providers.<name>]` tables.
fn provider_tables(document: &Document) -> Vec<String> {
    let Ok(table) = document.to_string().parse::<toml::Table>() else {
        return Vec::new();
    };
    match table.get("providers") {
        Some(toml::Value::Table(providers)) => providers
            .iter()
            .filter(|(_, provider)| provider.is_table())
            .map(|(name, _)| name.clone())
            .collect(),
        _ => Vec::new(),
    }
}

/// Refuses `value` for `key` when it holds a control character, which the config doesn't take.
fn plain(key: &str, value: &str) -> Result<(), ExecutionError> {
    if value.chars().any(char::is_control) {
        return Err(ExecutionError::Invalid(format!(
            "The value for {key} holds a control character, such as a line break or a tab."
        )));
    }
    Ok(())
}

fn invalid(error: eevee_sandbox::error::Error) -> ExecutionError {
    ExecutionError::Invalid(error.message)
}

/// Refuses a folder holding a link that is absolute, leads nowhere, or leads outside the folder,
/// so an installed provider reads and runs only its own files.
fn check_links(root: &Path) -> Result<(), ExecutionError> {
    let io_error = |path: &Path| {
        let context = format!("could not read {}", path.display());
        move |source| ExecutionError::Io { context, source }
    };
    let canonical_root = root.canonicalize().map_err(io_error(root))?;
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).map_err(io_error(&folder))? {
            let entry = entry.map_err(io_error(&folder))?;
            let path = entry.path();
            let kind = entry.file_type().map_err(io_error(&path))?;
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_symlink() {
                let target = std::fs::read_link(&path).map_err(io_error(&path))?;
                let inside = !target.is_absolute()
                    && path
                        .canonicalize()
                        .is_ok_and(|resolved| resolved.starts_with(&canonical_root));
                if !inside {
                    return Err(ExecutionError::Archive(format!(
                        "{} is a link to {}, which isn't in the provider's folder",
                        path.strip_prefix(root).unwrap_or(&path).display(),
                        target.display()
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Puts `new` at `target` with one rename. A folder already at `target` is swapped with it, so
/// `target` holds the old folder or the new one, never neither, and the old one ends up at `new`.
fn swap_into_place(new: &Path, target: &Path) -> Result<(), ExecutionError> {
    let failed = |source: io::Error| ExecutionError::Io {
        context: format!("could not move the provider into {}", target.display()),
        source,
    };
    if target.symlink_metadata().is_err() {
        return std::fs::rename(new, target).map_err(failed);
    }
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        new,
        rustix::fs::CWD,
        target,
        rustix::fs::RenameFlags::EXCHANGE,
    )
    .map_err(|errno| failed(errno.into()))
}

/// Reads `stderr` to its end, keeping its last `STDERR_KEEP` bytes.
async fn read_tail(stderr: Option<tokio::process::ChildStderr>) -> Vec<u8> {
    let Some(mut stderr) = stderr else {
        return Vec::new();
    };
    let mut kept = Vec::new();
    let mut buffer = [0u8; 8192];
    while let Ok(read) = stderr.read(&mut buffer).await {
        if read == 0 {
            break;
        }
        kept.extend_from_slice(&buffer[..read]);
        if kept.len() > STDERR_KEEP {
            kept.drain(..kept.len() - STDERR_KEEP);
        }
    }
    kept
}

/// The last line a failed command wrote to stderr, or how it ended when it wrote nothing.
fn failure_reason(stderr: &[u8], status: ExitStatus) -> String {
    let text = String::from_utf8_lossy(stderr);
    match text.lines().map(str::trim).rfind(|line| !line.is_empty()) {
        Some(line) => line.to_owned(),
        None => match status.code() {
            Some(code) => format!("it exited with code {code}"),
            None => "a signal stopped it".to_owned(),
        },
    }
}

fn duration_words(limit: Duration) -> String {
    match limit.as_secs() {
        1 => "1 second".to_owned(),
        0 => format!("{} ms", limit.as_millis()),
        seconds => format!("{seconds} seconds"),
    }
}
