//! Claude's and Devin's health: eevee's own check of the CLI (`eevee::once::signed_in`), which
//! refuses a CLI older than eevee runs and asks the CLI's status command whether it is signed in,
//! named as a category the app says what to run for.

use std::collections::BTreeMap;
use std::path::Path;

use eevee::error::Kind;
use eevee::once::{self, SignedIn};
use eevee::registry::Cli;

use super::super::ProviderHealth;

/// `cli`'s health on this machine: healthy with its version when eevee runs it and it says it is
/// signed in. eevee checks the CLI first on `env`'s `PATH`, which must be `binary` when that is a
/// path, so a missing one isn't taken for another on the machine. `version_category` names a CLI
/// older than eevee runs. eevee's check blocks for up to its 15 s, so it runs on a blocking
/// thread.
pub(super) async fn check(
    cli: Cli,
    binary: &Path,
    env: BTreeMap<String, String>,
    version_category: &str,
) -> ProviderHealth {
    let configured = binary.is_absolute().then(|| binary.to_owned());
    let checked = tokio::task::spawn_blocking(move || {
        let (_home, env) = once::status_env(cli, &env)?;
        let path = env.get("PATH").map(String::as_str).unwrap_or_default();
        let found = cli.check(path.as_ref())?;
        if configured.is_some_and(|configured| configured != found) {
            return Ok(None);
        }
        let signed_in = once::signed_in(cli, &env)?;
        let version = eevee::version::check(cli, &found, &env)?.version;
        Ok::<_, eevee::error::Error>(Some((signed_in, version)))
    })
    .await;
    let name = cli.binary();
    let category = match checked {
        Ok(Ok(Some((SignedIn::Yes, version)))) => return ProviderHealth::Healthy { version },
        Ok(Ok(Some((SignedIn::No { .. }, _)))) => {
            format!("{name}-login-required-run-{name}-auth-login")
        }
        Ok(Ok(Some((SignedIn::Unknown { .. }, _)))) => {
            format!("{name}-auth-status-unavailable-run-{name}-auth-login")
        }
        Ok(Err(error)) if error.kind == Kind::CliVersion => version_category.to_owned(),
        Ok(Ok(None)) | Ok(Err(_)) | Err(_) => format!("{name}-not-installed-or-inspection-failed"),
    };
    ProviderHealth::Unavailable { category }
}
