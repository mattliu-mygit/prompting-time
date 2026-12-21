use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use prompting_time_api::{Host, HostOptions};
use prompting_time_core::plugins::PluginHostConfig;
use prompting_time_core::providers::provider_command;
use prompting_time_server::MIN_TOKEN_LENGTH;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};

const USAGE: &str = "usage: prompting-time-server serve --data <dir> --listen <addr>

Serves Prompting Time's commands over a WebSocket at /ws, and /health.
PT_BEARER_TOKEN, from the environment, is the token clients must send, at least 32 characters.";
/// The PRD's 5 cloud tasks running at once.
const MAX_ROOT_RUNS: usize = 5;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (data, listen) = match args.as_slice() {
        [serve, rest @ ..] if serve == "serve" => {
            (option(rest, "--data"), option(rest, "--listen"))
        }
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
    let listener = match TcpListener::bind(&listen).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("prompting-time-server: can't listen on {listen}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let host = Arc::new(
        Host::start(HostOptions {
            data_dir: PathBuf::from(data),
            plugin_state_dir: PluginHostConfig::state_home_from_environment(),
            max_root_runs: MAX_ROOT_RUNS,
            codex_signed_in: codex_login_status().await,
            cli_dir: None,
        })
        .await,
    );
    if let Some(diagnostic) = host.handler().startup_diagnostic() {
        eprintln!(
            "prompting-time-server: conversations are unavailable: {}",
            diagnostic.message
        );
    }
    let served = prompting_time_server::serve(listener, Arc::clone(&host), token, stopped()).await;
    host.shutdown().await;
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("prompting-time-server: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The value after `name` in `args`.
fn option(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1))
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
/// couldn't tell, such as when Codex isn't installed.
async fn codex_login_status() -> Option<bool> {
    let mut command = provider_command("codex");
    command.args(["login", "status"]).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(5), command.output())
        .await
        .ok()?
        .ok()?;
    Some(output.status.success())
}
