//! The cloud instance's dependency stores, which eevee owns (`eevee_env::shared`): their config in
//! eevee's config file, and `eevee-env store sync`, which builds the stores that are due and
//! evicts, run every 15 minutes as `prompting-time-server eevee-env store sync --quiet`, each
//! after the instance reports again the stores its tasks use.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use eevee_env::shared;
use eevee_sandbox::config::{Config, Document};
use prompting_time_core::forge_key;
use prompting_time_core::providers::eevee::{Builder, CREDENTIAL_HELPER, Repos};

/// How often the stores sync: the 15 minutes eevee-env suggests.
pub const SYNC_EVERY: Duration = Duration::from_secs(15 * 60);
/// How long one sync may take: it reads each repo's default branch and starts builds in sessions
/// of their own, which it doesn't wait for, then evicts.
const SYNC_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// The provider stores are built on, as eevee's config names the installed CoreWeave provider.
const BUILD_PROVIDER: &str = "coreweave";
/// Where eevee keeps its clones of repos (`[stores] clones`): outside the data folder snapshots
/// capture, as eevee makes a clone again when missing.
const CLONES: &str = "/var/cache/prompting-time/eevee-clones";

/// Adds to eevee's config at `path` what it lacks of the stores' settings: `[stores] build` on
/// the installed CoreWeave provider, whose command is `provider`, `remote`, GitHub, and `clones`,
/// `CLONES`. Leaves what Matt set, and `budget_gb`, whose default is the 50 GB wanted (the
/// file's editor writes only strings).
pub fn configure(path: &Path, provider: Option<&[String]>) -> Result<(), String> {
    let mut document = Document::load(path).map_err(|error| error.to_string())?;
    let config = Config::load_from(path).map_err(|error| error.to_string())?;
    let mut changed = false;
    if let Some(command) = provider
        && config
            .provider_command(BUILD_PROVIDER)
            .map_err(|e| e.to_string())?
            .is_none()
    {
        (document.set_provider_command(BUILD_PROVIDER, command)).map_err(|e| e.to_string())?;
        changed = true;
    }
    if document.job(shared::SECTION, "build").is_none() {
        (document.set_job(shared::SECTION, "build", Some(BUILD_PROVIDER)))
            .map_err(|e| e.to_string())?;
        changed = true;
    }
    for (key, value) in [("remote", shared::REMOTE), ("clones", CLONES)] {
        if document.setting(shared::SECTION, key).is_none() {
            (document.set_setting(shared::SECTION, key, Some(value))).map_err(|e| e.to_string())?;
            changed = true;
        }
    }
    if changed {
        document.save(path).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// What runs `eevee-env store sync`, and how often.
pub struct StoreSync {
    /// The program and its arguments: this server's own `eevee-env store sync --quiet`.
    pub command: Vec<String>,
    /// The variables of this process the sync doesn't get: the instance's secrets.
    pub withheld: &'static [&'static str],
    /// The Forge key, which the sync's provider gets as `WANDB_API_KEY`.
    pub forge_key: Option<String>,
    /// GitHub's token, which eevee's clones and fetches read through git's credential helper.
    pub github_token: Option<String>,
    /// The stores the tasks use, reported before each sync, so the report the sync's eviction
    /// reads never lapses (`Repos::report`).
    pub repos: Option<Repos>,
    pub every: Duration,
}

impl StoreSync {
    /// Syncs now, then each `every` after the last sync ended, until the task is dropped.
    pub async fn run(self) {
        loop {
            if let Some(repos) = &self.repos {
                repos.report();
            }
            if let Err(error) = self.sync().await {
                eprintln!("prompting-time-server: the dependency stores' sync failed: {error}");
            }
            tokio::time::sleep(self.every).await;
        }
    }

    async fn sync(&self) -> Result<(), String> {
        let (forge, github) = (self.forge_key.as_deref(), self.github_token.as_deref());
        let command = eevee_env(&self.command, &[], self.withheld, forge, github)?;
        let mut command = tokio::process::Command::from(command);
        command.kill_on_drop(true);
        let output = tokio::time::timeout(SYNC_TIMEOUT, command.output())
            .await
            .map_err(|_| format!("it ran past {} minutes", SYNC_TIMEOUT.as_secs() / 60))?
            .map_err(|error| format!("can't run it: {error}"))?;
        if output.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&output.stderr);
        Err(format!("{}: {}", output.status, said.trim()))
    }
}

/// Builds a repo's store now and waits for it, as `<command> store build <repo>`, where `command`
/// is this server's `eevee-env`, with the sync's environment: this process's less `withheld`,
/// plus the Forge key and GitHub's token. What builds a repo's first store when a task finds its
/// environment file names one and it has none.
pub fn builder(
    command: Vec<String>,
    withheld: &'static [&'static str],
    forge_key: Option<String>,
    github_token: Option<String>,
) -> Builder {
    Arc::new(move |repo| {
        let (forge, github) = (forge_key.as_deref(), github_token.as_deref());
        let mut build = eevee_env(&command, &["store", "build", repo], withheld, forge, github)?;
        let output = (build.output()).map_err(|error| format!("can't run the build: {error}"))?;
        if output.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&output.stderr);
        Err(format!("{}: {}", output.status, said.trim()))
    })
}

/// `command` with `args`, with the environment eevee-env's commands get: this process's less
/// `withheld`, plus the Forge key, GitHub's token, and git's credential helper.
fn eevee_env(
    command: &[String],
    args: &[&str],
    withheld: &[&str],
    forge_key: Option<&str>,
    github_token: Option<&str>,
) -> Result<Command, String> {
    let (program, before) = command.split_first().ok_or("no eevee-env command")?;
    let mut command = Command::new(program);
    command.args(before).args(args);
    for name in withheld {
        command.env_remove(name);
    }
    for (name, value) in [(forge_key::VARIABLE, forge_key), ("GH_TOKEN", github_token)] {
        if let Some(value) = value {
            command.env(name, value);
        }
    }
    command.envs([
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "credential.helper"),
        ("GIT_CONFIG_VALUE_0", CREDENTIAL_HELPER),
        ("GIT_TERMINAL_PROMPT", "0"),
    ]);
    Ok(command)
}
