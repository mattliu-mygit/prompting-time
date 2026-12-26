//! Where agent work runs: the jobs of Prompting Time and of each plugin whose manifest declares an
//! `execution` block, in eevee's config (`~/.config/eevee/config.toml`, or the file
//! `$EEVEE_CONFIG` names), and the providers installed in eevee's providers folder
//! (`~/.local/share/eevee`, or `$EEVEE_PROVIDERS_HOME`), which Prompting Time installs from a
//! release archive, checks, and gives an API key. Prompting Time keeps no plugin's jobs: each
//! plugin names its table, jobs, and settings in its manifest, and only Prompting Time's own
//! `chats` job is declared here.
//!
//! Every change loads the config right before it and saves it at once, through eevee's
//! `Document`, which keeps the file's comments and the keys the Settings screen doesn't know.
//! Check speaks eevee's contract through eevee-sandbox's client, as a job does. A provider whose
//! manifest says it needs a key gets it once on the stdin of `<provider> set-key`, which the
//! manifest, not the contract, defines; Prompting Time keeps no copy, except on the cloud
//! instance, which keeps the CoreWeave provider's key in its Forge key file (`forge_key`) instead.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};

use eevee_sandbox::client::Provider;
use eevee_sandbox::config::{CONFIG_VARIABLE, Config, Document};
use eevee_sandbox::error::ErrorKind;
use eevee_sandbox::installed::{self, InstalledProvider, PROVIDERS_VARIABLE};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::watch;

use crate::forge_key;
use crate::owned_process::OwnedProcess;
use crate::plugins::{
    ExecutionConfig, ExecutionJob, Manifest, PluginError, PluginSource, STAGING_DIR,
    fetch_and_unpack, user,
};
use crate::providers::child_path;

/// How long a provider's `initialize`, its `check`, each on its own, or its `set-key` may take
/// before Prompting Time says it didn't answer and stops it: the 60 seconds eevee's contract
/// gives a provider to answer `initialize` and, again, `check` ("How long a provider has to
/// answer").
pub const CHECK_LIMIT: Duration = Duration::from_secs(60);
/// The end of a provider's stderr Prompting Time keeps, which holds its reason for failing.
const STDERR_KEEP: usize = 64 * 1024;
/// The reserved name for a product's own code path.
const LOCAL: &str = "local";
/// Prompting Time's own table in the config.
const PROMPTING_TIME: &str = "prompting-time";

/// Where the config and the providers are, and the program that downloads release archives.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionPaths {
    pub config: PathBuf,
    pub providers_dir: PathBuf,
    /// `curl`, found on the PATH plugin commands get, or a fake in tests.
    pub downloader: PathBuf,
    /// True for the paths eevee's products find from the environment: then every load first runs
    /// eevee's own loader, `Config::load`, so the screen shows what the products refuse, such as a
    /// `[providers.local]` table, rather than save to a file the products wouldn't read. False in
    /// tests that name their own paths.
    pub check_like_eevee: bool,
}

impl ExecutionPaths {
    /// The paths eevee's products read: the config `$EEVEE_CONFIG` names, else
    /// `~/.config/eevee/config.toml`, and `installed::providers_dir()`. Without an absolute HOME,
    /// or when either variable names a relative path, the variable at fault.
    pub fn from_environment() -> Result<Self, &'static str> {
        Self::from_variables(|name| std::env::var_os(name), installed::providers_dir())
    }

    /// The paths from the environment `variable` reads and the providers folder eevee found in
    /// it, or the variable at fault: `EEVEE_CONFIG` or `EEVEE_PROVIDERS_HOME` when it names a
    /// relative path, else `HOME`.
    fn from_variables(
        variable: impl Fn(&str) -> Option<std::ffi::OsString>,
        providers_dir: PathBuf,
    ) -> Result<Self, &'static str> {
        let set = |name: &str| variable(name).filter(|value| !value.is_empty());
        let config = match set(CONFIG_VARIABLE) {
            Some(path) => PathBuf::from(path),
            None => {
                PathBuf::from(set("HOME").unwrap_or_default()).join(".config/eevee/config.toml")
            }
        };
        if !config.is_absolute() {
            return Err(match set(CONFIG_VARIABLE) {
                Some(_) => CONFIG_VARIABLE,
                None => "HOME",
            });
        }
        if !providers_dir.is_absolute() {
            return Err(match set(PROVIDERS_VARIABLE) {
                Some(_) => PROVIDERS_VARIABLE,
                None => "HOME",
            });
        }
        Ok(Self {
            config,
            providers_dir,
            downloader: PathBuf::from("curl"),
            check_like_eevee: true,
        })
    }
}

/// A product whose jobs the Settings screen lists: the name it shows and the table, jobs, and
/// settings the product declares.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionProduct {
    pub title: String,
    pub execution: ExecutionConfig,
}

impl ExecutionProduct {
    /// Prompting Time's own jobs: its chats, which run on this Mac only for now.
    pub fn prompting_time() -> Self {
        Self {
            title: "Prompting Time".to_owned(),
            execution: ExecutionConfig {
                section: PROMPTING_TIME.to_owned(),
                jobs: vec![ExecutionJob {
                    key: "chats".to_owned(),
                    label: "Chats".to_owned(),
                    local_only: true,
                }],
                settings: Vec::new(),
            },
        }
    }

    /// The jobs a plugin's manifest declares, named by its title; None without an `execution`
    /// block.
    pub fn from_manifest(manifest: &Manifest) -> Option<Self> {
        manifest.execution.clone().map(|execution| Self {
            title: manifest.title.clone(),
            execution,
        })
    }
}

/// Prompting Time's own product, then each plugin's that declares one, in their order.
pub fn products<'a>(manifests: impl IntoIterator<Item = &'a Manifest>) -> Vec<ExecutionProduct> {
    std::iter::once(ExecutionProduct::prompting_time())
        .chain(
            manifests
                .into_iter()
                .filter_map(ExecutionProduct::from_manifest),
        )
        .collect()
}

/// What the Settings screen shows of where agent work runs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionSettings {
    /// The top-level `default`: the provider a job runs on when nothing else names one.
    pub default: Option<String>,
    /// Each product's jobs and settings, in the order given, each table's under the first product
    /// that claims it.
    pub products: Vec<ProductSettings>,
    /// The installed providers and any the config names that aren't installed, by name.
    pub providers: Vec<ProviderEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProductSettings {
    /// The product's table in the config, such as `wooper`.
    pub section: String,
    /// What the screen calls the product: a plugin's title.
    pub title: String,
    /// The table's own `default`: the provider its unset jobs run on before the top-level one.
    pub default: Option<String>,
    pub jobs: Vec<JobSetting>,
    pub settings: Vec<TextSetting>,
    /// For a product whose table an earlier product claims too, that product's title: the table's
    /// jobs and settings are listed under it, so this one lists none.
    pub shares_with: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobSetting {
    /// The job's key in its product's table, such as `review`.
    pub key: String,
    /// What the screen calls it, such as "Reviews".
    pub label: String,
    /// The provider the job's own key names, `local` included; None falls back to the defaults.
    pub provider: Option<String>,
    /// False for a job its product runs only locally for now.
    pub editable: bool,
}

/// A text setting a product declares, such as the image a job's environment starts from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextSetting {
    pub key: String,
    pub label: String,
    pub value: Option<String>,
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
    /// True for a provider that isn't installed but that the config sets up by hand, as eevee's
    /// README shows: its `[providers.<name>]` table names a command that is there to run. Jobs
    /// can run on it and its `check` runs, like an installed one's.
    pub configured: bool,
    /// True for an installed provider whose `[providers.<name>]` table names a program outside
    /// its folder, set by hand, so jobs, Check, and Set key run that program instead.
    pub runs_other_program: bool,
    /// For the provider whose key this instance keeps in its Forge key file (`forge_key`), on the
    /// cloud instance, whether a key is set; None for a provider that keeps its own key.
    pub forge_key_set: Option<bool>,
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
        section: String,
        job: String,
        provider: Option<String>,
    },
    /// Sets the `default` of a product with an editable job, which its unset jobs run on before
    /// the top-level one, or removes it for None.
    ProductDefault {
        section: String,
        provider: Option<String>,
    },
    /// Sets a declared text setting, or removes it for None or a blank value.
    Setting {
        section: String,
        key: String,
        value: Option<String>,
    },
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
    /// The provider's `initialize` or `check`, during a check, or its `set-key` ran past its
    /// limit, so it was stopped: `set-key`'s process group at once, a check's provider through
    /// eevee's client. `provider` is its title, and `step` the request or command it didn't
    /// answer.
    #[error("{provider} didn't answer {step} within {}", duration_words(*limit))]
    NoAnswer {
        provider: String,
        step: &'static str,
        limit: Duration,
    },
    /// The provider's `check` failed, `reason` being the contract's error message, or its
    /// `set-key` exited unsuccessfully, `reason` being its last stderr line with any key in it
    /// replaced by •••. `provider` is its title.
    #[error("{provider}'s {command} failed: {reason}")]
    Failed {
        provider: String,
        command: &'static str,
        reason: String,
    },
    /// The provider's `initialize` or `check`, during a check, failed with eevee's `auth` kind:
    /// it needs its user to sign in, or its key was refused. `reason` is the provider's message,
    /// and `provider` its title.
    #[error("{provider} needs sign-in: {reason}")]
    NeedsSignIn { provider: String, reason: String },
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
    /// The file the cloud instance keeps the CoreWeave provider's key in (`forge_key`); None on
    /// the Mac, where the provider's `set-key` keeps it.
    forge_key_file: Option<PathBuf>,
    /// Whether plugins run as users of their own, who read the config and the installed providers,
    /// as on the cloud instance.
    plugin_users: bool,
}

impl Execution {
    pub fn new(paths: ExecutionPaths) -> Self {
        Self {
            paths,
            check_limit: CHECK_LIMIT,
            changes: tokio::sync::Mutex::new(()),
            quitting: watch::channel(false).0,
            forge_key_file: None,
            plugin_users: false,
        }
    }

    /// Keeps the CoreWeave provider's key in `file` rather than through its `set-key`, and gives
    /// it to the provider's check, as the cloud instance does.
    pub fn with_forge_key_file(mut self, file: Option<PathBuf>) -> Self {
        self.forge_key_file = file;
        self
    }

    /// Lets plugin users read the config again after each save, and each provider installed, as
    /// the cloud instance does, where each plugin runs as a user of its own
    /// (`PluginHostConfig::readable`).
    pub fn with_plugin_users(mut self, plugin_users: bool) -> Self {
        self.plugin_users = plugin_users;
        self
    }

    /// The Forge key file, when this instance keeps the key of the provider `name`.
    fn forge_key_file(&self, name: &str) -> Option<&Path> {
        self.forge_key_file
            .as_deref()
            .filter(|_| name == forge_key::PROVIDER)
    }

    /// The limit for a provider's `initialize` and `check`, and its `set-key`, `CHECK_LIMIT`
    /// unless a test shortens it.
    pub fn with_check_limit(mut self, limit: Duration) -> Self {
        self.check_limit = limit;
        self
    }

    /// What Prompting Time does as it quits: stops a provider's download or unpacking, with its
    /// process group, waits for that install to end, and removes the staging folder. An install
    /// asked for after this is refused.
    pub async fn shutdown(&self) {
        self.quitting.send_replace(true);
        let _changing = self.changes.lock().await;
        // Nothing is left to say it to; the next install clears what stays.
        let _ = std::fs::remove_dir_all(self.paths.providers_dir.join(STAGING_DIR));
    }

    pub fn paths(&self) -> &ExecutionPaths {
        &self.paths
    }

    /// Each product's jobs and settings as the config says now, and the providers.
    pub fn load_settings(
        &self,
        products: &[ExecutionProduct],
    ) -> Result<ExecutionSettings, ExecutionError> {
        let document = self.document()?;
        let installed = installed::list(&self.paths.providers_dir);
        let mut providers: BTreeMap<String, ProviderEntry> = installed
            .into_iter()
            .map(|provider| {
                let mut entry = entry(provider, &document);
                entry.forge_key_set = self
                    .forge_key_file(&entry.name)
                    .filter(|_| entry.needs_key)
                    .map(|file| forge_key::read(file).is_some());
                (entry.name.clone(), entry)
            })
            .collect();
        let products: Vec<ProductSettings> = owners(products)
            .into_iter()
            .map(|(product, shares_with)| {
                let section = &product.execution.section;
                if let Some(owner) = shares_with {
                    return ProductSettings {
                        section: section.clone(),
                        title: product.title.clone(),
                        default: None,
                        jobs: Vec::new(),
                        settings: Vec::new(),
                        shares_with: Some(owner.to_owned()),
                    };
                }
                ProductSettings {
                    section: section.clone(),
                    title: product.title.clone(),
                    default: document.job(section, "default"),
                    jobs: product
                        .execution
                        .jobs
                        .iter()
                        .map(|job| JobSetting {
                            key: job.key.clone(),
                            label: job.label.clone(),
                            provider: document.job(section, &job.key),
                            editable: !job.local_only,
                        })
                        .collect(),
                    settings: product
                        .execution
                        .settings
                        .iter()
                        .map(|setting| TextSetting {
                            key: setting.key.clone(),
                            label: setting.label.clone(),
                            value: document.setting(section, &setting.key),
                        })
                        .collect(),
                    shares_with: None,
                }
            })
            .collect();
        let default = document.default_provider();
        let named = document
            .provider_names()
            .unwrap_or_default()
            .into_iter()
            .chain(default.clone())
            .chain(
                products
                    .iter()
                    .filter_map(|product| product.default.clone()),
            )
            .chain(
                products
                    .iter()
                    .flat_map(|product| &product.jobs)
                    .filter_map(|job| job.provider.clone()),
            )
            .filter(|name| name != LOCAL);
        for name in named {
            providers
                .entry(name.clone())
                .or_insert_with(|| ProviderEntry {
                    title: name.clone(),
                    configured: configured(&document, &name),
                    name,
                    version: None,
                    needs_key: false,
                    installed: false,
                    runs_other_program: false,
                    forge_key_set: None,
                });
        }
        Ok(ExecutionSettings {
            default,
            products,
            providers: providers.into_values().collect(),
        })
    }

    /// Makes every change or, when any is refused, none: only `default`, the editable jobs and
    /// settings `products` declare, and the `default` of a product with an editable job change. A job or the default may name `local`, an installed
    /// provider, or one the config has a `[providers.<name>]` table for. An installed provider
    /// without a table gets one naming the command in its manifest, which eevee needs to run it.
    pub async fn save_settings(
        &self,
        products: &[ExecutionProduct],
        change: &ExecutionSettingsChange,
    ) -> Result<ExecutionSettings, ExecutionError> {
        let _changing = self.changes.lock().await;
        let mut document = self.document()?;
        let listed = listed(products);
        let product = |section: &str| {
            listed
                .iter()
                .find(|product| product.execution.section == section)
        };
        let installed = installed::list(&self.paths.providers_dir);
        let tables = document.provider_names().unwrap_or_default();
        // The providers whose `[providers.<name>]` table names a command eevee reads.
        let commanded: Vec<String> = tables
            .iter()
            .filter(|name| matches!(document.provider_command(name), Ok(Some(_))))
            .cloned()
            .collect();
        // eevee runs a provider only through the command its `[providers.<name>]` table names, so
        // a job set to an installed provider without one, whether it has no table, as an install
        // that couldn't write the config leaves, or a table of options only, gets the command the
        // provider's manifest names, as an install writes it.
        let mut commands: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut provider = |key: &str,
                            value: &Option<String>|
         -> Result<Option<String>, ExecutionError> {
            let Some(value) = value else {
                return Ok(None);
            };
            plain(key, value)?;
            let value = value.trim();
            if value == LOCAL || commanded.iter().any(|name| name == value) {
                return Ok(Some(value.to_owned()));
            }
            match installed.iter().find(|provider| provider.name == value) {
                Some(provider) => {
                    commands.insert(provider.name.clone(), provider.command.clone());
                    Ok(Some(value.to_owned()))
                }
                None if tables.iter().any(|name| name == value) => {
                    Err(ExecutionError::Invalid(format!(
                        "{key} can't run on {value}: it isn't installed, and its [providers.{value}] table in the config names no command eevee can run."
                    )))
                }
                None => Err(ExecutionError::Invalid(format!(
                    "{key} can't run on {value}: no provider by that name is installed or in the config."
                ))),
            }
        };
        for change in &change.changes {
            match change {
                SettingChange::Default(value) => {
                    let value = provider("default", value)?;
                    document.set_default(value.as_deref()).map_err(invalid)?;
                }
                SettingChange::Job {
                    section,
                    job,
                    provider: value,
                } => {
                    let key = format!("{section}.{job}");
                    let declared = product(section)
                        .and_then(|product| {
                            product.execution.jobs.iter().find(|item| item.key == *job)
                        })
                        .ok_or_else(|| {
                            ExecutionError::Invalid(format!(
                                "{key} isn't a job the Settings screen sets."
                            ))
                        })?;
                    if declared.local_only {
                        return Err(ExecutionError::Invalid(format!(
                            "{} run locally only for now, so {key} can't change.",
                            declared.label
                        )));
                    }
                    let value = provider(&key, value)?;
                    document
                        .set_job(section, job, value.as_deref())
                        .map_err(invalid)?;
                }
                SettingChange::ProductDefault {
                    section,
                    provider: value,
                } => {
                    let key = format!("{section}.default");
                    let editable = product(section).is_some_and(|product| {
                        product.execution.jobs.iter().any(|job| !job.local_only)
                    });
                    if !editable {
                        return Err(ExecutionError::Invalid(format!(
                            "{key} isn't a default the Settings screen sets."
                        )));
                    }
                    let value = provider(&key, value)?;
                    document
                        .set_job(section, "default", value.as_deref())
                        .map_err(invalid)?;
                }
                SettingChange::Setting {
                    section,
                    key: name,
                    value,
                } => {
                    let key = format!("{section}.{name}");
                    let declared = product(section).is_some_and(|product| {
                        product
                            .execution
                            .settings
                            .iter()
                            .any(|setting| setting.key == *name)
                    });
                    if !declared {
                        return Err(ExecutionError::Invalid(format!(
                            "{key} isn't a setting the Settings screen sets."
                        )));
                    }
                    if let Some(value) = value {
                        plain(&key, value)?;
                    }
                    let value = value
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty());
                    document
                        .set_setting(section, name, value)
                        .map_err(invalid)?;
                }
            }
        }
        for (name, command) in &commands {
            document
                .set_provider_command(name, command)
                .map_err(invalid)?;
        }
        document
            .save(&self.paths.config)
            .map_err(|error| ExecutionError::Config(error.message))?;
        self.saved()?;
        self.load_settings(products)
    }

    /// Installs a provider from a release archive or an archive file, refused unless its SHA-256
    /// matches, it unpacks to one folder whose links stay inside it, its provider.json fits, and it
    /// speaks contract version 1. It is unpacked in `<providers>/.staging/<random>` and swapped
    /// into `<providers>/<name>` with one rename, so a provider of the same name is replaced whole
    /// or, when anything fails, left as it was. Then the config's `[providers.<name>] command`
    /// names it, unless the table names a program outside the provider's folder, set by hand,
    /// which stays; the returned row then says the config runs another program.
    pub async fn install_provider(
        &self,
        source: PluginSource,
    ) -> Result<ProviderEntry, ExecutionError> {
        let _changing = self.changes.lock().await;
        if *self.quitting.borrow() {
            return Err(ExecutionError::Quitting);
        }
        let staging = self.paths.providers_dir.join(STAGING_DIR);
        // Installs take turns behind `changes`, so whatever is in staging now is what an install
        // interrupted by a crash or a forced quit left.
        clear_folder(&staging)?;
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
        // The server runs it as root, and plugin users' jobs run it too, so it's the server's,
        // which they read but can't change.
        if self.plugin_users {
            user::share(&unpacked.folder)
                .and_then(|()| user::let_read(&self.paths.providers_dir))
                .map_err(|source| ExecutionError::Io {
                    context: format!("could not let plugins read {}", provider.name),
                    source,
                })?;
        }
        let target = self.paths.providers_dir.join(&provider.name);
        // The config is read, and the command checked, before the swap, so a config that can't
        // be read or a command it would refuse leaves the installed provider as it was.
        let mut document = self.document()?;
        // A command set by hand, such as a development build's, stays: jobs keep running it, and
        // the provider's row says the config runs another program. Only a table without a
        // command eevee reads, which runs nothing, or one an earlier install wrote into this
        // folder, gets the new command.
        let set_by_hand = document
            .provider_command(&provider.name)
            .ok()
            .flatten()
            .is_some_and(|command| !inside(&command[0], &target));
        if !set_by_hand {
            document
                .set_provider_command(&provider.name, &moved(&provider, &target)?)
                .map_err(invalid)?;
        }
        swap_into_place(&unpacked.folder, &target)?;
        let provider =
            installed::read(&target).map_err(|error| ExecutionError::Manifest(error.message))?;
        if !set_by_hand {
            document.save(&self.paths.config).map_err(|error| {
                ExecutionError::Config(format!(
                    "{} is installed, but its command couldn't be written to the config: {}",
                    provider.name, error.message
                ))
            })?;
            self.saved()?;
        }
        Ok(entry(provider, &document))
    }

    /// Asks the provider, through eevee's client, whether it can work, such as whether its key
    /// is accepted: it starts the program a job on the provider runs as `<command> serve`,
    /// initializes it with its config table's options, as eevee's `provider_for` gives a job's
    /// provider them, and calls the contract's `check`. The program is the one eevee-sandbox
    /// reads from the config's `[providers.<name>]` table, so a table naming another program than
    /// an installed provider's manifest checks that program, and one naming a program that isn't
    /// there fails; only an installed provider without a table runs its manifest's command. As
    /// eevee does, `initialize` and `check` each get the limit, eevee's 60 seconds; past either,
    /// the check says which one the provider didn't answer, and the client closes the provider's
    /// stdin and kills it 5 seconds later if it hasn't exited.
    pub async fn check_provider(&self, name: &str) -> Result<(), ExecutionError> {
        let document = self.document()?;
        let program = program(&document, name, self.installed(name).ok())?;
        let options = document
            .provider_options(name)
            .map_err(|error| ExecutionError::Config(error.message))?
            .unwrap_or_else(|| serde_json::json!({}));
        let limit = self.check_limit;
        let command = program.command;
        let no_answer = |step| ExecutionError::NoAnswer {
            provider: program.title.clone(),
            step,
            limit,
        };
        let failed = |error: eevee_sandbox::error::Error| match error.kind {
            ErrorKind::Auth => ExecutionError::NeedsSignIn {
                provider: program.title.clone(),
                reason: error.message,
            },
            _ => ExecutionError::Failed {
                provider: program.title.clone(),
                command: "check",
                reason: error.message,
            },
        };
        let joined = |error: tokio::task::JoinError| ExecutionError::Io {
            context: format!("could not check {}", program.title),
            source: io::Error::other(error),
        };
        // A provider that exits early fails its request with `no_response` too, which is a
        // failure, not a request left unanswered.
        let timed_out = |error: &eevee_sandbox::error::Error, since: Instant| {
            error.kind == ErrorKind::NoResponse && since.elapsed() >= limit
        };
        let mut env = vec![(
            "PATH".to_owned(),
            child_path().to_string_lossy().into_owned(),
        )];
        if let Some(key) = self.forge_key_file(name).and_then(forge_key::read) {
            env.push((forge_key::VARIABLE.to_owned(), key));
        }
        let started_at = Instant::now();
        let start = tokio::task::spawn_blocking(move || Provider::spawn(&command, &options, &env));
        // eevee's client gives `initialize` its own 60 seconds and then stops the provider; this
        // limit is the same but for tests, and a provider that answers after it is stopped when
        // the client returns it here, dropped.
        let Ok(started) = tokio::time::timeout(limit, start).await else {
            return Err(no_answer("initialize"));
        };
        let provider = match started.map_err(joined)? {
            Ok(provider) => provider,
            Err(error) if timed_out(&error, started_at) => return Err(no_answer("initialize")),
            Err(error) => return Err(failed(error)),
        };
        let checked_at = Instant::now();
        let answer = tokio::task::spawn_blocking(move || provider.check_within(limit))
            .await
            .map_err(joined)?;
        match answer {
            Ok(()) => Ok(()),
            Err(error) if timed_out(&error, checked_at) => Err(no_answer("check")),
            Err(error) => Err(failed(error)),
        }
    }

    /// Runs `<provider> set-key` and writes `key`, one line, to its stdin, then closes it. The key
    /// is never an argument, never written anywhere else, and never in an error: a failure carries
    /// the provider's last stderr line with the key replaced by •••. eevee's contract has no
    /// `set-key`; a provider's manifest says it takes one with `needs_key`, so only an installed
    /// provider whose manifest says so gets a key, and any other is refused. It goes only to the
    /// program a job on the provider runs, found as `check_provider` finds it, so a provider
    /// that keeps its key beside its own program keeps it where jobs read it. On the cloud
    /// instance the CoreWeave provider's key goes to the Forge key file instead, since its
    /// `set-key` stores only in the macOS Keychain.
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
        let installed = self.installed(name).ok();
        if !installed
            .as_ref()
            .is_some_and(|provider| provider.needs_key)
        {
            return Err(ExecutionError::Invalid(format!(
                "{name} doesn't take a key: only an installed provider whose provider.json sets needs_key does."
            )));
        }
        if let Some(file) = self.forge_key_file(name) {
            let _changing = self.changes.lock().await;
            return forge_key::write(file, key).map_err(|source| ExecutionError::Io {
                context: format!("could not save the key in {}", file.display()),
                source,
            });
        }
        let document = self.document()?;
        let program = program(&document, name, installed)?;
        self.run(
            &program.title,
            &program.command,
            program.folder.as_deref(),
            "set-key",
            Some(key),
        )
        .await
    }

    /// What follows each save: with plugin users, they can read the config again, which a save
    /// that creates it leaves the server's alone.
    fn saved(&self) -> Result<(), ExecutionError> {
        if !self.plugin_users {
            return Ok(());
        }
        user::let_read(&self.paths.config).map_err(|source| ExecutionError::Io {
            context: format!("could not let plugins read {}", self.paths.config.display()),
            source,
        })
    }

    fn installed(&self, name: &str) -> Result<InstalledProvider, ExecutionError> {
        installed::list(&self.paths.providers_dir)
            .into_iter()
            .find(|provider| provider.name == name)
            .ok_or_else(|| ExecutionError::NotInstalled(name.to_owned()))
    }

    /// Runs `<program> <verb>`, in `folder` when given, within the limit, writing
    /// `key` to its stdin when given, and returns its last stderr line, with `key` hidden, when it
    /// fails. `title` names the provider in errors.
    async fn run(
        &self,
        title: &str,
        program: &[String],
        folder: Option<&Path>,
        verb: &'static str,
        key: Option<&str>,
    ) -> Result<(), ExecutionError> {
        let mut command = Command::new(&program[0]);
        command
            .args(&program[1..])
            .arg(verb)
            .env("PATH", child_path())
            .stdin(if key.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        if let Some(folder) = folder {
            command.current_dir(folder);
        }
        let mut process =
            OwnedProcess::spawn(&mut command).map_err(|source| ExecutionError::Io {
                context: format!("could not start {}", program[0]),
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
                provider: title.to_owned(),
                step: verb,
                limit: self.check_limit,
            });
        };
        let status = status.map_err(|source| ExecutionError::Io {
            context: format!("could not wait for {}", program[0]),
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
            provider: title.to_owned(),
            command: verb,
            reason,
        })
    }

    fn document(&self) -> Result<Document, ExecutionError> {
        if self.paths.check_like_eevee {
            Config::load().map_err(|error| ExecutionError::Config(error.message))?;
        }
        Document::load(&self.paths.config).map_err(|error| ExecutionError::Config(error.message))
    }
}

/// The products whose jobs and settings are listed and saved: each table once, the first product
/// that claims it.
fn listed(products: &[ExecutionProduct]) -> Vec<&ExecutionProduct> {
    owners(products)
        .into_iter()
        .filter(|(_, shares_with)| shares_with.is_none())
        .map(|(product, _)| product)
        .collect()
}

/// Each product with the title of the first product that claims its table, when that is an
/// earlier one.
fn owners(products: &[ExecutionProduct]) -> Vec<(&ExecutionProduct, Option<&str>)> {
    let mut first: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    products
        .iter()
        .map(|product| {
            let owner = match first.entry(product.execution.section.as_str()) {
                std::collections::hash_map::Entry::Occupied(owner) => Some(*owner.get()),
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(product.title.as_str());
                    None
                }
            };
            (product, owner)
        })
        .collect()
}

/// An installed provider's row, which says whether the config `document` runs another program
/// for it.
fn entry(provider: InstalledProvider, document: &Document) -> ProviderEntry {
    ProviderEntry {
        runs_other_program: runs_other_program(document, &provider.name, &provider.folder),
        name: provider.name,
        title: provider.title,
        version: Some(provider.version),
        needs_key: provider.needs_key,
        installed: true,
        configured: false,
        forge_key_set: None,
    }
}

/// The program a job on a provider runs, which its `check` and `set-key` run too.
struct Program {
    /// The provider's title for an installed provider, else its name.
    title: String,
    command: Vec<String>,
    /// The folder `set-key` runs in: an installed provider's, when its manifest's command runs.
    folder: Option<PathBuf>,
}

/// The program a job on the provider `name` runs, as eevee-sandbox reads it from the config's
/// `[providers.<name>]` table, so a table naming another program than an installed provider's
/// manifest gives that program; only an installed provider without a table gives its manifest's
/// command, in its folder. A table naming a program that isn't there, for a provider that isn't
/// installed, and no table and no install, give nothing to run.
fn program(
    document: &Document,
    name: &str,
    installed: Option<InstalledProvider>,
) -> Result<Program, ExecutionError> {
    let configured = document
        .provider_command(name)
        .map_err(|error| ExecutionError::Config(error.message))?;
    match (configured, installed) {
        (Some(command), Some(provider)) => Ok(Program {
            title: provider.title,
            command,
            folder: None,
        }),
        (Some(command), None) if runnable(&command) => Ok(Program {
            title: name.to_owned(),
            command,
            folder: None,
        }),
        (None, Some(provider)) => Ok(Program {
            title: provider.title,
            command: provider.command,
            folder: Some(provider.folder),
        }),
        // A table left naming a program that is gone, as a removed provider's folder leaves it,
        // and no table at all, both leave nothing to run.
        (_, None) => Err(ExecutionError::NotInstalled(name.to_owned())),
    }
}

/// Whether the provider `name`'s config table names a command set by hand rather than by an
/// install: one whose program isn't inside the provider's installed folder `folder`. A table
/// without a command, and a command eevee can't read, name no program to keep.
fn runs_other_program(document: &Document, name: &str, folder: &Path) -> bool {
    match document.provider_command(name) {
        Ok(Some(command)) => !inside(&command[0], folder),
        _ => false,
    }
}

/// Whether the path `program` is inside `folder`, read without following links: absolute, under
/// `folder`, and with no `..` that could lead back out.
fn inside(program: &str, folder: &Path) -> bool {
    let path = Path::new(program);
    path.is_absolute()
        && path.starts_with(folder)
        && !path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
}

/// Whether the provider `name` is set up in the config to run: its `[providers.<name>]` table
/// names a command, read as eevee reads it, whose program is there to run. Not for a table left
/// naming a provider folder that was removed, or one whose command eevee can't read.
fn configured(document: &Document, name: &str) -> bool {
    document
        .provider_command(name)
        .ok()
        .flatten()
        .is_some_and(|command| runnable(&command))
}

/// Whether `command`'s program is there to run: an absolute path to a file, or a bare name on the
/// PATH Prompting Time gives providers.
fn runnable(command: &[String]) -> bool {
    let Some(program) = command.first() else {
        return false;
    };
    let path = Path::new(program);
    if program.contains('/') {
        path.is_absolute() && path.is_file()
    } else {
        std::env::split_paths(&child_path()).any(|folder| folder.join(path).is_file())
    }
}

/// `provider`'s command once its folder is swapped into `target`: its program, an absolute path
/// in its unpacked folder, at the same place in `target`, as `installed::read` gives it there.
fn moved(provider: &InstalledProvider, target: &Path) -> Result<Vec<String>, ExecutionError> {
    let program = Path::new(&provider.command[0])
        .strip_prefix(&provider.folder)
        .map_err(|_| {
            ExecutionError::Manifest(format!(
                "{}'s command names a program outside its folder.",
                provider.name
            ))
        })?;
    let target = std::path::absolute(target).map_err(|source| ExecutionError::Io {
        context: format!("could not resolve {}", target.display()),
        source,
    })?;
    let mut command = provider.command.clone();
    command[0] = target.join(program).to_string_lossy().into_owned();
    Ok(command)
}

/// The file in a provider's folder that says `copy_builtin_providers` copied it there.
const BUILTIN_MARK: &str = ".prompting-time-builtin";

/// Copies each provider in `builtins`, the ones an image ships, such as the cloud instance's
/// `/opt/eevee/providers`, into `providers_dir`, the one folder eevee reads providers from, which
/// on the cloud instance is under the data folder that a replacement restores, so the providers
/// installed from Settings stay. A provider installed there under a built-in's name stays too,
/// but an earlier copy of a built-in is replaced, so a new image's built-in takes its place.
pub fn copy_builtin_providers(builtins: &Path, providers_dir: &Path) -> Result<(), ExecutionError> {
    let staging = providers_dir.join(STAGING_DIR);
    clear_folder(&staging)?;
    for provider in installed::list(builtins) {
        let target = providers_dir.join(&provider.name);
        if target.symlink_metadata().is_ok() && !target.join(BUILTIN_MARK).exists() {
            continue;
        }
        let copy = staging.join(&provider.name);
        let io_error = |source| ExecutionError::Io {
            context: format!(
                "could not copy {} into {}",
                provider.name,
                providers_dir.display()
            ),
            source,
        };
        std::fs::create_dir_all(&staging)
            .and_then(|()| copy_folder(&provider.folder, &copy))
            .and_then(|()| std::fs::write(copy.join(BUILTIN_MARK), ""))
            .map_err(io_error)?;
        swap_into_place(&copy, &target)?;
        // It holds the copy replaced, if any.
        clear_folder(&staging)?;
    }
    Ok(())
}

/// Copies the folder `from` to `to`, which doesn't exist, with its files' and folders' modes, and
/// its links as links.
fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_folder(&from, &to)?;
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(&from)?, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    std::fs::set_permissions(to, std::fs::metadata(from)?.permissions())
}

/// Deletes everything in `folder`, which may not exist.
fn clear_folder(folder: &Path) -> Result<(), ExecutionError> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(ExecutionError::Io {
                context: format!("could not read {}", folder.display()),
                source,
            });
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let removed = match entry.file_type() {
            Ok(kind) if kind.is_dir() => std::fs::remove_dir_all(&path),
            _ => std::fs::remove_file(&path),
        };
        removed.map_err(|source| ExecutionError::Io {
            context: format!("could not clear {}", path.display()),
            source,
        })?;
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(variables: &[(&str, &str)], providers_dir: &str) -> Result<PathBuf, &'static str> {
        let variables: BTreeMap<String, std::ffi::OsString> = variables
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).into()))
            .collect();
        ExecutionPaths::from_variables(
            |name| variables.get(name).cloned(),
            PathBuf::from(providers_dir),
        )
        .map(|paths| paths.config)
    }

    #[test]
    fn missing_paths_name_the_variable_at_fault() {
        let providers = "/synthetic/user-home/.local/share/eevee";
        assert_eq!(
            paths(&[("HOME", "/synthetic/user-home")], providers),
            Ok(PathBuf::from(
                "/synthetic/user-home/.config/eevee/config.toml"
            ))
        );
        assert_eq!(
            paths(
                &[
                    ("HOME", "/synthetic/user-home"),
                    ("EEVEE_CONFIG", "/etc/eevee.toml")
                ],
                providers
            ),
            Ok(PathBuf::from("/etc/eevee.toml"))
        );
        assert_eq!(paths(&[], providers), Err("HOME"));
        assert_eq!(paths(&[("HOME", "home")], providers), Err("HOME"));
        assert_eq!(
            paths(
                &[
                    ("HOME", "/synthetic/user-home"),
                    ("EEVEE_CONFIG", "config.toml")
                ],
                providers
            ),
            Err("EEVEE_CONFIG")
        );
        // A relative EEVEE_CONFIG is at fault even when HOME is missing too.
        assert_eq!(
            paths(&[("EEVEE_CONFIG", "config.toml")], providers),
            Err("EEVEE_CONFIG")
        );
        assert_eq!(
            paths(
                &[
                    ("HOME", "/synthetic/user-home"),
                    ("EEVEE_PROVIDERS_HOME", "providers")
                ],
                "providers"
            ),
            Err("EEVEE_PROVIDERS_HOME")
        );
        // Without EEVEE_PROVIDERS_HOME, eevee's providers folder is relative only without HOME.
        assert_eq!(
            paths(&[("EEVEE_CONFIG", "/etc/eevee.toml")], ".local/share/eevee"),
            Err("HOME")
        );
    }
}
