//! Claude's and Devin's health: the CLI's version and whether it is signed in, which the bridge
//! then checks against eevee's version floor. Each runs the CLI twice, as Prompting Time's own
//! adapters did before eevee ran the chats, and names a missing login so the app can say what to
//! run.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::time::timeout;

use super::super::{ProviderHealth, provider_command};

/// How long each of `claude --version` and `claude auth status` may take: Claude, a Node program,
/// can take over 5 s to start on a loaded Mac.
const CLAUDE_INSPECTION_TIMEOUT: Duration = Duration::from_secs(15);
const DEVIN_INSPECTION_TIMEOUT: Duration = Duration::from_secs(10);
/// The most a check reads of the CLI's output; more fails the check.
const MAX_OUTPUT_BYTES: usize = 16 * 1024;

/// Claude Code 2.1.205 or newer in major 2, signed in (`claude auth status --json`).
pub(super) async fn claude(binary: &Path) -> ProviderHealth {
    let inspect = |args| inspect(binary, args, &[], CLAUDE_INSPECTION_TIMEOUT);
    let version = match inspect(&["--version"]).await {
        Some((bytes, true)) => String::from_utf8_lossy(&bytes)
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned(),
        _ => return unavailable("claude-not-installed-or-inspection-failed"),
    };
    let parts: Vec<_> = version.split('.').map(str::parse::<u32>).collect();
    if !matches!(parts.as_slice(), [Ok(2), Ok(minor), Ok(patch)] if (*minor, *patch) >= (1, 205)) {
        return unavailable("claude-requires-major-2-version-2.1.205-or-newer");
    }
    // `auth status` may exit nonzero for a valid `"loggedIn": false`.
    let logged_in = inspect(&["auth", "status", "--json"])
        .await
        .and_then(|(bytes, success)| {
            serde_json::from_slice::<Value>(&bytes)
                .ok()?
                .get("loggedIn")?
                .as_bool()
                .filter(|logged_in| success || !logged_in)
        });
    match logged_in {
        Some(true) => ProviderHealth::Healthy { version },
        Some(false) => unavailable("claude-login-required-run-claude-auth-login"),
        None => unavailable("claude-auth-status-unavailable-run-claude-auth-login"),
    }
}

/// A Devin that names its version and says it is logged in (`devin auth status`).
pub(super) async fn devin(binary: &Path) -> ProviderHealth {
    let inspect = |args| inspect(binary, args, &["ACP_BACKEND"], DEVIN_INSPECTION_TIMEOUT);
    // `devin --version` prints "devin 3000.11.234 (92c83011d113)".
    let version = match inspect(&["--version"]).await {
        Some((bytes, true)) => String::from_utf8_lossy(&bytes)
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    };
    if version.is_empty() {
        return unavailable("devin-not-installed-or-inspection-failed");
    }
    match inspect(&["auth", "status"]).await {
        Some((bytes, _)) => {
            let text = String::from_utf8_lossy(&bytes);
            if text.contains("Not logged in") {
                unavailable("devin-login-required-run-devin-auth-login")
            } else if text.contains("Logged in") {
                ProviderHealth::Healthy { version }
            } else {
                unavailable("devin-auth-status-unavailable-run-devin-auth-login")
            }
        }
        None => unavailable("devin-auth-status-unavailable-run-devin-auth-login"),
    }
}

fn unavailable(category: &str) -> ProviderHealth {
    ProviderHealth::Unavailable {
        category: category.into(),
    }
}

/// `binary args`'s output and whether it exited 0, or None when it couldn't start, wrote over
/// `MAX_OUTPUT_BYTES`, or took over `limit`, when it is killed.
async fn inspect(
    binary: &Path,
    args: &[&str],
    without: &[&str],
    limit: Duration,
) -> Option<(Vec<u8>, bool)> {
    let mut command = provider_command(binary);
    for name in without {
        command.env_remove(name);
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?.take(MAX_OUTPUT_BYTES as u64 + 1);
    let operation = async {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).await.ok()?;
        if bytes.len() > MAX_OUTPUT_BYTES {
            return None;
        }
        let status = child.wait().await.ok()?;
        Some((bytes, status.success()))
    };
    let result = timeout(limit, operation).await.ok().flatten();
    if result.is_none() {
        let _ = child.kill().await;
    }
    result
}
