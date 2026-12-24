use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use eevee_env::shared::Stores;
use eevee_sandbox::installed;
use prompting_time_api::{Host, HostOptions};
use prompting_time_core::execution::copy_builtin_providers;
use prompting_time_core::forge::Forge;
use prompting_time_core::forge_key;
use prompting_time_core::plugins::{PluginHostConfig, StorageHelperConfig, StorageHelperLogLimits};
use prompting_time_core::providers::eevee::{Repos, Sandboxes};
use prompting_time_core::providers::provider_command;
use prompting_time_core::spawn::TokioSpawn;
use prompting_time_server::secrets::{SecretUpkeep, TICK_EVERY};
use prompting_time_server::slack::{Slack, SlackConfig};
use prompting_time_server::stores::{SYNC_EVERY, StoreSync, builder, configure};
use prompting_time_server::upkeep::{
    REPLACE_AFTER, Replaced, TURNS_WAIT, Upkeep, listen_for_upgrades, request_upgrade,
    sandbox_started,
};
use prompting_time_server::{GIT_WITHHELD, MIN_TOKEN_LENGTH, SECRET_VARIABLES};
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;

const USAGE: &str = "usage: prompting-time-server serve --data <dir> --listen <addr>
       prompting-time-server upgrade --image <ref>
       prompting-time-server eevee-env store [status [--json] | sync [--quiet] | build <owner/name> | rebuild <owner/name> | evict]

serve: serves Prompting Time's commands over a WebSocket at /ws, /health, and PUT /private-args,
which keeps the hosts in deploy/sandbox.private.args under <dir>.
PT_BEARER_TOKEN, from the environment, is the token clients must send, at least 32 characters.
In a CoreWeave sandbox started as deploy/Dockerfile sets it up (CW_SANDBOX_ID, PT_CLOUD and
PT_SANDBOX_ARGS set), it also snapshots <dir> every hour that something it keeps there changed,
and replaces itself on day 28. It keeps the newest 24 snapshots it made and each day's newest for
7 days, and deletes the rest. A replacement adds the egress hosts in <dir>/deploy/sandbox.private.args
to PT_SANDBOX_ARGS's.
With SLACK_APP_TOKEN, SLACK_BOT_TOKEN and SLACK_USER_ID set, it runs the Slack bot that
deploy/slack-manifest.yaml describes, which answers only the member SLACK_USER_ID names;
SLACK_API_URL replaces Slack's Web API address. Its `sign in to <claude|codex|devin|github>`
saves the login as a personal Forge secret with PT_FORGE_KEY, through W&B's GraphQL API or
PT_FORGE_GRAPHQL_URL.
With PT_FORGE_KEY set, Settings → Cloud → Secrets lists the cloud's secrets and saves their values
to Forge with it; every 15 minutes the server runs the cloud refreshers that are due, each in a
sandbox of its own, and tells connected Macs to refresh the secrets only they can make.
In a CoreWeave sandbox (CW_SANDBOX_ID set), no agent runs as a process of the server: each Claude
or Codex task runs in a sandbox of its own, which eevee's installed CoreWeave provider makes with
PT_FORGE_KEY: from the image PT_IMAGE, or, for a task on a repo, from the repo's dependency store,
which eevee builds from the repo's environment file in eevee's config folder. It syncs the stores
every 15 minutes, fetching repos with GH_TOKEN; a task on a repo pushes with the Forge secret
GH_TOKEN, which its sandbox gets by name. Tasks on a folder, and Devin, are refused.
With PT_BUILTIN_PROVIDERS naming the folder of the providers the image ships, each start copies
them into eevee's providers folder (EEVEE_PROVIDERS_HOME), unless one installed from Settings has
its name.

upgrade: asks the server in this sandbox to replace itself with a successor running <ref>, and
prints the successor's sandbox_id and url.

eevee-env: runs eevee-env's command on this machine's dependency stores (EEVEE_STATE, EEVEE_CONFIG).";
/// The PRD's 5 cloud tasks running at once.
const MAX_ROOT_RUNS: usize = 5;
/// Where a server with upkeep listens for `upgrade`: outside the data folder snapshots capture, in
/// a folder of root's alone under /run/prompting-time, which only root writes, so no plugin's user
/// can make the folder first.
const UPGRADE_SOCKET: &str = "/run/prompting-time/upgrade/upgrade.sock";
/// Where plugins the user allows `machine_storage` reach Prompting Time's storage helper: outside
/// the data folder snapshots capture, in a folder of root's made before any plugin starts, under
/// /run, which only root writes, so no plugin's user can make the folder first.
const STORAGE_SOCKET: &str = "/run/prompting-time/storage-helper.sock";
/// Where, under the data folder, the storage helper logs each request, allowed or refused.
const STORAGE_LOG: &str = "storage-helper.jsonl";
/// The storage helper's holding folder in the data folder, where `hold` moves what a plugin's
/// user confirmed and PT deletes it 7 days later.
const STORAGE_HELD: &str = "held";
/// Where the cloud instance clones repos: outside the data folder snapshots capture, as a clone is
/// made again when missing (`Repos`).
const CLONES: &str = "/var/cache/prompting-time/repos";
/// Where the cloud instance's plugins keep what they can make again (`XDG_CACHE_HOME`): outside
/// the data folder snapshots capture, such as Whooper's review checkouts.
const PLUGIN_CACHE: &str = "/var/cache/prompting-time/plugins";
/// How often the upkeep snapshots the data folder.
const UPKEEP_EVERY: Duration = Duration::from_secs(60 * 60);
/// Whether each plugin runs as a Linux user of its own, kept from the server's secrets, data and
/// upgrade socket (`PluginHostConfig::plugin_users`): on Linux, where the cloud instance runs. A
/// server that isn't root there starts no plugin and says why.
const PLUGIN_USERS: bool = cfg!(target_os = "linux");
/// Where, under the data folder, the instance keeps the Forge key Matt sets in Settings → Execution
/// for its CoreWeave provider (`prompting_time_core::forge_key`): root's alone (0600, in a 0700
/// folder), kept only where plugins run as users of their own, who can't read it.
const FORGE_KEY_FILE: &str = "secrets/forge-key";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (data, listen) = match args.as_slice() {
        [serve, rest @ ..] if serve == "serve" => {
            (option(rest, "--data"), option(rest, "--listen"))
        }
        [upgrade, rest @ ..] if upgrade == "upgrade" => {
            return request(option(rest, "--image")).await;
        }
        [command, rest @ ..] if command == "eevee-env" => return eevee_env(rest),
        [help] if help == "--help" || help == "-h" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => (None, None),
    };
    let (Some(data), Some(listen)) = (data, listen) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let Some(token) = std::env::var("PT_BEARER_TOKEN")
        .ok()
        .filter(|token| token.len() >= MIN_TOKEN_LENGTH)
    else {
        eprintln!(
            "prompting-time-server: set PT_BEARER_TOKEN to the token clients must send, at least \
             {MIN_TOKEN_LENGTH} characters"
        );
        return ExitCode::from(2);
    };
    if let Err(error) = std::fs::create_dir_all(&data) {
        eprintln!("prompting-time-server: can't create {data}: {error}");
        return ExitCode::FAILURE;
    }
    // Before anything looks for a provider, such as the sandboxes' CoreWeave provider below.
    if let Some(builtins) = set("PT_BUILTIN_PROVIDERS")
        && let Err(error) =
            copy_builtin_providers(Path::new(&builtins), &installed::providers_dir())
    {
        eprintln!("prompting-time-server: can't copy the image's providers: {error}");
    }
    let upkeep = match upkeep(Path::new(&data)) {
        Ok(upkeep) => upkeep,
        Err(error) => {
            eprintln!("prompting-time-server: {error}");
            return ExitCode::FAILURE;
        }
    };
    let listener = match TcpListener::bind(&listen).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("prompting-time-server: can't listen on {listen}: {error}");
            return ExitCode::FAILURE;
        }
    };
    // Before any plugin starts, so no plugin's user can make the socket's folder first.
    let upgrades = match (upkeep.is_some())
        .then(|| listen_for_upgrades(Path::new(UPGRADE_SOCKET)))
        .transpose()
    {
        Ok(upgrades) => upgrades,
        Err(error) => {
            eprintln!("prompting-time-server: can't listen on {UPGRADE_SOCKET}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let sandboxes = sandboxes(Path::new(&data));
    let host = Arc::new(
        Host::start(HostOptions {
            data_dir: PathBuf::from(&data),
            plugin_state_dir: PluginHostConfig::state_home_from_environment(),
            plugin_cache_dir: PLUGIN_USERS
                .then(|| PathBuf::from(PLUGIN_CACHE))
                .or_else(PluginHostConfig::cache_home_from_environment),
            withheld_variables: SECRET_VARIABLES,
            plugin_users: PLUGIN_USERS,
            forge_key_file: PLUGIN_USERS.then(|| Path::new(&data).join(FORGE_KEY_FILE)),
            storage_helper: PLUGIN_USERS.then(|| storage_helper(Path::new(&data))),
            max_root_runs: MAX_ROOT_RUNS,
            codex_signed_in: codex_login_status().await,
            cli_dir: None,
            claude_health: None,
            sandboxes: sandboxes.clone(),
            cli_home: None,
            forge: Forge::from_environment(),
        })
        .await,
    );
    if let Some(diagnostic) = host.handler().startup_diagnostic() {
        eprintln!(
            "prompting-time-server: conversations are unavailable: {}",
            diagnostic.message
        );
    }
    let slack = match SlackConfig::from_environment() {
        Some(config) => match Slack::start(
            Arc::clone(&host),
            SlackConfig {
                sandboxes: sandboxes.clone(),
                ..config
            },
        )
        .await
        {
            Ok(slack) => Some(Arc::new(slack)),
            Err(error) => {
                eprintln!("prompting-time-server: the Slack bot is off: {error}");
                None
            }
        },
        None => None,
    };
    let sync = sandboxes.is_some().then(|| {
        tokio::spawn(
            StoreSync {
                command: myself(&["eevee-env", "store", "sync", "--quiet"]),
                withheld: SECRET_VARIABLES,
                forge_key: set("PT_FORGE_KEY"),
                github_token: set("GH_TOKEN"),
                repos: sandboxes
                    .as_ref()
                    .and_then(|sandboxes| sandboxes.repos.clone()),
                every: SYNC_EVERY,
            }
            .run(),
        )
    });
    let secrets = Forge::from_environment().map(|forge| {
        tokio::spawn(
            SecretUpkeep {
                sandboxes: sandboxes.clone(),
                forge,
                every: TICK_EVERY,
            }
            .run(Arc::clone(&host)),
        )
    });
    let (done, replaced) = oneshot::channel();
    if let (Some(mut upkeep), Some(upgrades)) = (upkeep, upgrades) {
        upkeep.slack = slack;
        let host = Arc::clone(&host);
        tokio::spawn(async move {
            let Replaced {
                successor,
                hold: _hold,
            } = upkeep.run(&host, upgrades).await;
            eprintln!(
                "prompting-time-server: sandbox {} at {} replaces this one, which stops",
                successor.sandbox_id, successor.url
            );
            let _ = done.send(());
            // Writes stay held until the process exits; exiting with 0 ends the sandbox.
            std::future::pending::<()>().await;
        });
    }
    let shutdown = async move {
        tokio::select! {
            _ = stopped() => {}
            Ok(()) = replaced => {}
        }
    };
    let served = prompting_time_server::serve(
        listener,
        Arc::clone(&host),
        token,
        Some(PathBuf::from(&data)),
        shutdown,
    )
    .await;
    for task in [sync, secrets].into_iter().flatten() {
        task.abort();
    }
    host.shutdown().await;
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("prompting-time-server: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The storage helper beneath the data folder and /tmp, which keeps the secrets folder and both
/// sockets' folders; the host adds the database.
fn storage_helper(data: &Path) -> StorageHelperConfig {
    let folder = |socket: &str| Path::new(socket).parent().map(Path::to_owned);
    StorageHelperConfig {
        socket: STORAGE_SOCKET.into(),
        log: data.join(STORAGE_LOG),
        roots: vec![data.to_owned(), PathBuf::from("/tmp")],
        protected: [
            Some(data.join("secrets")),
            folder(UPGRADE_SOCKET),
            folder(STORAGE_SOCKET),
        ]
        .into_iter()
        .flatten()
        .collect(),
        held: data.join(STORAGE_HELD),
        limits: StorageHelperLogLimits::default(),
    }
}

/// `upgrade --image <ref>`: asks the server in this sandbox to replace itself.
async fn request(image: Option<String>) -> ExitCode {
    let Some(image) = image else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match request_upgrade(Path::new(UPGRADE_SOCKET), &image).await {
        Ok(successor) => {
            println!("{}", serde_json::json!(successor));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("prompting-time-server: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The upkeep when this server runs in a CoreWeave sandbox as deploy/Dockerfile sets it up:
/// `CW_SANDBOX_ID` (CoreWeave's), `PT_CLOUD` naming `pt-cloud.mjs`, and `PT_SANDBOX_ARGS` naming
/// the file of `pt-cloud replace`'s options besides `--from` and `--image`, whitespace-separated
/// with `#` comment lines. `PT_FORGE_KEY` is the Forge key it uses, `PT_IMAGE` the image a day-28
/// successor runs, and `RESTORED_FROM_SNAPSHOT`, which `pt-cloud replace` sets, the snapshot this
/// one was restored from. None elsewhere, such as on a Mac.
fn upkeep(data: &Path) -> Result<Option<Upkeep>, String> {
    let set = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
    let (Some(sandbox_id), Some(pt_cloud), Some(arguments)) = (
        set("CW_SANDBOX_ID"),
        set("PT_CLOUD"),
        set("PT_SANDBOX_ARGS"),
    ) else {
        return Ok(None);
    };
    let arguments = std::fs::read_to_string(&arguments)
        .map_err(|error| format!("can't read PT_SANDBOX_ARGS {arguments}: {error}"))?;
    Ok(Some(Upkeep {
        program: "node".into(),
        args: vec![pt_cloud.into()],
        forge_key: set("PT_FORGE_KEY"),
        image: set("PT_IMAGE"),
        sandbox: arguments
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#'))
            .flat_map(str::split_whitespace)
            .map(str::to_owned)
            .collect(),
        replace_at: sandbox_started(data, &sandbox_id) + REPLACE_AFTER,
        sandbox_id,
        every: UPKEEP_EVERY,
        turns_wait: TURNS_WAIT,
        slack: None,
        data: data.to_owned(),
        restored_from: set("RESTORED_FROM_SNAPSHOT"),
    }))
}

/// Where the cloud instance's agents run when this server runs in a CoreWeave sandbox
/// (`CW_SANDBOX_ID`, CoreWeave's own): each Claude and Codex task in a sandbox of its own, made
/// from this sandbox's own image (`PT_IMAGE`, which holds both), or from its repo's dependency
/// store, by eevee's CoreWeave provider installed in the image, with the instance's Forge key
/// (`PT_FORGE_KEY`). eevee's config gets the stores' settings it lacks, repos are cloned under
/// `CLONES`, the images proposed environment files name, which the Mac syncs, are kept in
/// `<data>/proposal-images.json`, and a repo's first store is built as the sync builds stores.
/// None elsewhere, such as a server run on a Mac, whose agents run as processes, as the app's do.
fn sandboxes(data: &Path) -> Option<Sandboxes> {
    set("CW_SANDBOX_ID")?;
    // Where earlier instances cloned, which their snapshots hold.
    let _ = std::fs::remove_dir_all(data.join("repos"));
    let provider = installed::list(&installed::providers_dir())
        .into_iter()
        .find(|provider| provider.name == forge_key::PROVIDER)
        .map(|provider| provider.command);
    let repos = eevee_sandbox::config::Config::load()
        .map_err(|error| error.to_string())
        .and_then(|config| configure(config.path(), provider.as_deref()))
        .and_then(|()| Stores::open())
        .map(|stores| {
            let build = builder(
                myself(&["eevee-env"]),
                SECRET_VARIABLES,
                set("PT_FORGE_KEY"),
                set("GH_TOKEN"),
            );
            Repos::new(stores, data, CLONES.into(), Some(build), GIT_WITHHELD)
        });
    if let Err(error) = &repos {
        eprintln!("prompting-time-server: tasks on a repo can't start: {error}");
    }
    Some(Sandboxes {
        provider,
        forge_key: set("PT_FORGE_KEY"),
        image: set("PT_IMAGE"),
        sessions: data.join("sessions"),
        idle: None,
        repos: repos.ok(),
    })
}

/// `eevee-env …`: eevee-env's command on this machine's stores, which the sync's builds run too.
/// Its git runs without the server's secrets but `GH_TOKEN`: the sync and builds the server starts
/// get none of them already, but a command run by hand in the sandbox would have them all. Nor does
/// it get `WANDB_API_KEY`, the Forge key under the name the sync's provider reads it by.
fn eevee_env(args: &[String]) -> ExitCode {
    let stores = match Stores::open() {
        Ok(stores) => stores.git_without(&[GIT_WITHHELD, &["WANDB_API_KEY"]].concat()),
        Err(error) => {
            eprintln!("eevee-env: {error}");
            return ExitCode::FAILURE;
        }
    };
    let code = eevee_env::cli::run(args, &stores, &myself(&["eevee-env"]));
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// This program's command line with `args`.
fn myself(args: &[&str]) -> Vec<String> {
    let program = std::env::current_exe()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| "prompting-time-server".to_owned());
    std::iter::once(program)
        .chain(args.iter().map(|arg| (*arg).to_owned()))
        .collect()
}

/// The variable `name`, when set and not empty.
fn set(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// The value after `name` in `args`, unless that's another option.
fn option(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1))
        .filter(|value| !value.starts_with("--"))
        .cloned()
}

/// Finishes on Ctrl-C or SIGTERM.
async fn stopped() {
    let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM can be watched");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
}

/// Whether `codex login status` says Codex is signed in, as the Mac app asks; None when it
/// couldn't tell, such as when Codex isn't installed. It runs before the host withholds the
/// secrets from provider commands, so it withholds them itself.
async fn codex_login_status() -> Option<bool> {
    let mut command = provider_command("codex");
    for name in SECRET_VARIABLES {
        command.env_remove(name);
    }
    command.args(["login", "status"]).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(5), command.output_locked())
        .await
        .ok()?
        .ok()?;
    Some(output.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_option_takes_no_other_option_as_its_value() {
        let args = ["--data", "--listen", "127.0.0.1:0"].map(str::to_owned);
        assert_eq!(option(&args, "--data"), None);
        assert_eq!(option(&args, "--listen").as_deref(), Some("127.0.0.1:0"));
    }
}
