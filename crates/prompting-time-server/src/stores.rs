//! The cloud instance's dependency stores, which eevee owns (`eevee_env::shared`): their config in
//! eevee's config file, and `eevee-env store sync`, which builds the stores that are due and
//! evicts, run every 15 minutes as `prompting-time-server eevee-env store sync --quiet`, each
//! after the instance reports again the stores its tasks use.

use std::collections::HashSet;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eevee_env::shared;
use eevee_sandbox::config::{Config, Document};
use prompting_time_core::forge_key;
use prompting_time_core::providers::eevee::{Builder, CREDENTIAL_HELPER, Repos};
use rustix::io::Errno;
use rustix::process::{
    Pid, Signal, WaitId, WaitIdOptions, kill_process, kill_process_group, waitid,
};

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
/// How long a stopped build gets to end on its own, deleting the sandbox it made on the provider,
/// before what is left of its process group is killed: eevee's longest provider call a stop
/// doesn't cut short, a create or a snapshot (10 minutes), the delete (2 minutes), and a minute.
const STOP_WAIT: Duration = Duration::from_secs(13 * 60);
/// How often a build's wait checks whether it ended or was stopped.
const BUILD_POLL: Duration = Duration::from_millis(100);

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
/// environment file names one and it has none. Its process group is its own, killed once it
/// ends; a stop sends it SIGTERM first (`wait`). eevee-env records a stopped build as failed,
/// which would hold off the repo's next build for `shared::RETRY_AFTER`, so the next build here
/// after a stop runs `store build --force`.
pub fn builder(
    command: Vec<String>,
    withheld: &'static [&'static str],
    forge_key: Option<String>,
    github_token: Option<String>,
) -> Builder {
    let stopped = Mutex::new(HashSet::<String>::new());
    Arc::new(move |repo, stop| {
        let (forge, github) = (forge_key.as_deref(), github_token.as_deref());
        let args: &[&str] = match stopped.lock().unwrap().remove(repo) {
            true => &["store", "build", "--force", repo],
            false => &["store", "build", repo],
        };
        let mut build = eevee_env(&command, args, withheld, forge, github)?;
        build
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        let mut child = (build.stderr(Stdio::piped()).spawn())
            .map_err(|error| format!("can't run the build: {error}"))?;
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let said = std::thread::spawn(move || {
            let mut said = Vec::new();
            let _ = stderr.read_to_end(&mut said);
            said
        });
        let status = wait(&mut child, stop).map_err(|error| format!("the build: {error}"))?;
        if status.success() {
            return Ok(());
        }
        if stop.load(Ordering::Acquire) {
            stopped.lock().unwrap().insert(repo.to_owned());
        }
        let said = said.join().unwrap_or_default();
        Err(format!(
            "{status}: {}",
            String::from_utf8_lossy(&said).trim()
        ))
    })
}

/// Waits for `child`, the leader of its own process group, to exit, then kills what is left of the
/// group. Once `stop` is set, sends `child` alone SIGTERM, on which eevee-env stops and deletes the
/// sandbox it made through its provider, a child of its own that SIGTERM to the group would end
/// first; the group is killed after [`STOP_WAIT`] even if `child` still runs.
fn wait(child: &mut Child, stop: &AtomicBool) -> std::io::Result<ExitStatus> {
    let leader = Pid::from_child(child);
    let mut deadline = None;
    loop {
        // Seen without reaping it, so the group's ID stays the leader's until the group is killed.
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        match waitid(WaitId::Pid(leader), options) {
            Ok(Some(_)) => break,
            Ok(None) | Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
        if deadline.is_none() && stop.load(Ordering::Acquire) {
            let _ = kill_process(leader, Signal::TERM);
            deadline = Some(Instant::now() + STOP_WAIT);
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            break;
        }
        std::thread::sleep(BUILD_POLL);
    }
    // A group with no member left, or only its leader's zombie, refuses this, which is fine.
    let _ = kill_process_group(leader, Signal::KILL);
    child.wait()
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
