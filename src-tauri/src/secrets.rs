//! The Mac's side of the cloud's secrets: it makes the values of those only a Mac can, a command's
//! output or a Keychain item, once Matt approved that exact source on this Mac. Approvals stay in
//! this Mac's database (`secret_approvals`), by the SHA-256 of the source, which this Mac computes
//! from the source itself, so a changed source asks again and the cloud never learns them. Each
//! time the cloud's secrets change, and every 15 minutes while connected, the Mac claims each due
//! refresh it approved, makes the value with eevee-env's `Minter`, and sends it to the cloud,
//! which saves it to Forge. The value goes nowhere else.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use eevee_env::{Minter, SecretSource as SetupSource};
use prompting_time_api::{
    ClaimSecretRefreshRequest, CommandError, CompleteSecretRefreshRequest, Instance, Request,
    Response, SecretClaim, SecretRefreshOutcome, SecretStatus, SecretText, SecretsView,
};
use prompting_time_core::store::{Source, Store};
use tokio::sync::Notify;

use crate::state::AppState;

/// How often a connected Mac looks for due refreshes, besides each change of the secrets.
pub const CHECK_EVERY: Duration = Duration::from_secs(15 * 60);

/// Refreshes the due secrets this Mac approved each time `wake` is notified and every
/// `CHECK_EVERY`, while the cloud is connected.
pub(crate) async fn run(state: Arc<AppState>, wake: Arc<Notify>) {
    loop {
        tokio::select! {
            () = wake.notified() => {}
            () = tokio::time::sleep(CHECK_EVERY) => {}
        }
        if !state.cloud_connected() {
            continue;
        }
        let Ok(core) = state.handler().core() else {
            return;
        };
        let cloud = |request| state.route(Instance::Cloud, request, &|_| {});
        if let Err(error) = refresh_due(core.store(), &Minter::default(), cloud).await {
            eprintln!("prompting-time: refreshing secrets: {}", error.message);
        }
    }
}

/// The setup source eevee-env makes `source`'s value from, when a Mac does.
fn setup_source(source: &Source) -> Option<SetupSource> {
    match source.clone() {
        Source::MacCommand { argv, json_field } => Some(SetupSource::Command { argv, json_field }),
        Source::MacKeychain { service, account } => {
            Some(SetupSource::Keychain { service, account })
        }
        _ => None,
    }
}

fn store_failed(error: impl std::fmt::Display) -> CommandError {
    CommandError {
        code: "secrets-store".into(),
        message: format!("This Mac couldn't read its secret approvals: {error}"),
        action: None,
    }
}

/// Sets each row's `approved_here`: whether this Mac approved its source, as it hashes it.
pub async fn mark_approved(store: &Store, view: &mut SecretsView) -> Result<(), CommandError> {
    let approved = store.secret_approvals().await.map_err(store_failed)?;
    for row in &mut view.rows {
        let source = Source::from(row.source.clone());
        row.approved_here = source.runs_on_mac().then(|| {
            let sha = source.sha256();
            (approved.iter())
                .any(|(name, approved)| *name == row.name && Some(approved) == sha.as_ref())
        });
    }
    Ok(())
}

/// One pass: claims each due or stale refresh of a source this Mac runs and approved, makes its
/// value, and completes it, with why when the source failed. Answers the secrets it refreshed.
pub async fn refresh_due<F, Fut>(
    store: &Store,
    minter: &Minter,
    cloud: F,
) -> Result<Vec<String>, CommandError>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Result<Response, CommandError>>,
{
    let view: SecretsView = cloud(Request::ListSecrets).await?.try_into()?;
    let approved = store.secret_approvals().await.map_err(store_failed)?;
    let mut refreshed = Vec::new();
    for row in view.rows {
        if !matches!(row.status, SecretStatus::Due | SecretStatus::Stale) {
            continue;
        }
        let source = Source::from(row.source);
        let (Some(setup), Some(sha)) = (setup_source(&source), source.sha256()) else {
            continue;
        };
        if !approved.contains(&(row.name.clone(), sha.clone())) {
            continue;
        }
        let claim = ClaimSecretRefreshRequest {
            name: row.name.clone(),
            source_sha256: sha,
        };
        let SecretClaim::Claimed { lease_id } = cloud(Request::ClaimSecretRefresh(claim))
            .await?
            .try_into()?
        else {
            continue;
        };
        let minter = minter.clone();
        let made = tokio::task::spawn_blocking(move || minter.value(&setup))
            .await
            .unwrap_or_else(|error| Err(error.to_string()));
        let outcome = match made {
            Ok(value) => SecretRefreshOutcome::Ok {
                value: SecretText(value.expose().to_owned()),
                expires_in: None,
            },
            Err(error) => SecretRefreshOutcome::Failed { error },
        };
        let complete = CompleteSecretRefreshRequest { lease_id, outcome };
        cloud(Request::CompleteSecretRefresh(complete)).await?;
        refreshed.push(row.name);
    }
    Ok(refreshed)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use prompting_time_api::{SecretRow, SecretSource};

    use super::*;

    const VALUE: &str = "invented-mac-token-0001";

    fn row(name: &str, argv: &[&str], status: SecretStatus) -> SecretRow {
        SecretRow {
            name: name.to_owned(),
            used_by: Vec::new(),
            source: SecretSource::MacCommand {
                argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
                json_field: None,
            },
            source_text: None,
            source_sha256: None,
            every_seconds: None,
            saved_at: None,
            expires_at: None,
            status,
            error: None,
            approved_here: None,
        }
    }

    fn sha(row: &SecretRow) -> String {
        Source::from(row.source.clone()).sha256().unwrap()
    }

    /// A stand-in cloud listing `rows`, refusing claims of `taken`, and recording each request.
    fn cloud(
        rows: Vec<SecretRow>,
        taken: &'static str,
        sent: &Mutex<Vec<Request>>,
    ) -> impl Fn(Request) -> std::future::Ready<Result<Response, CommandError>> {
        move |request| {
            sent.lock().unwrap().push(request.clone());
            std::future::ready(Ok(match request {
                Request::ListSecrets => Response::Secrets(SecretsView {
                    rows: rows.clone(),
                    unmanaged: Vec::new(),
                }),
                Request::ClaimSecretRefresh(claim) if claim.name == taken => {
                    Response::SecretClaim(SecretClaim::Taken)
                }
                Request::ClaimSecretRefresh(claim) => Response::SecretClaim(SecretClaim::Claimed {
                    lease_id: format!("lease-of-{}", claim.name),
                }),
                _ => Response::Unit(()),
            }))
        }
    }

    #[tokio::test]
    async fn a_mac_refreshes_only_the_due_sources_it_approved_as_they_are_now() {
        let folder = tempfile::tempdir().unwrap();
        let prints = folder.path().join("prints");
        let fails = folder.path().join("fails");
        std::fs::write(&prints, format!("#!/bin/sh\necho '{VALUE}'\n")).unwrap();
        std::fs::write(&fails, "#!/bin/sh\necho 'not signed in' >&2\nexit 2\n").unwrap();
        for script in [&prints, &fails] {
            std::process::Command::new("chmod")
                .arg("755")
                .arg(script)
                .status()
                .unwrap();
        }
        let (prints, fails) = (prints.to_str().unwrap(), fails.to_str().unwrap());
        let rows = vec![
            row("APPROVED_TOKEN", &[prints], SecretStatus::Due),
            row("FAILING_TOKEN", &[fails], SecretStatus::Stale),
            row("FRESH_TOKEN", &[prints], SecretStatus::Fresh),
            row("UNAPPROVED_TOKEN", &[prints], SecretStatus::Due),
            row("CHANGED_TOKEN", &[prints, "--changed"], SecretStatus::Due),
            row("TAKEN_TOKEN", &[prints], SecretStatus::Due),
        ];
        let store = Store::open_in_memory().await.unwrap();
        for approved in [&rows[0], &rows[1], &rows[2], &rows[5]] {
            store
                .approve_secret(&approved.name, &sha(approved), 1)
                .await
                .unwrap();
        }
        let before = row("CHANGED_TOKEN", &[prints], SecretStatus::Due);
        store
            .approve_secret("CHANGED_TOKEN", &sha(&before), 1)
            .await
            .unwrap();
        let sent = Mutex::new(Vec::new());

        let refreshed = refresh_due(
            &store,
            &Minter::default(),
            cloud(rows.clone(), "TAKEN_TOKEN", &sent),
        )
        .await
        .unwrap();

        assert_eq!(refreshed, ["APPROVED_TOKEN", "FAILING_TOKEN"]);
        let sent = sent.into_inner().unwrap();
        let claimed: Vec<_> = (sent.iter())
            .filter_map(|request| match request {
                Request::ClaimSecretRefresh(claim) => Some(claim.name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(claimed, ["APPROVED_TOKEN", "FAILING_TOKEN", "TAKEN_TOKEN"]);
        let completed: Vec<_> = (sent.iter())
            .filter_map(|request| match request {
                Request::CompleteSecretRefresh(complete) => Some(complete.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            completed,
            [
                CompleteSecretRefreshRequest {
                    lease_id: "lease-of-APPROVED_TOKEN".to_owned(),
                    outcome: SecretRefreshOutcome::Ok {
                        value: SecretText(VALUE.to_owned()),
                        expires_in: None,
                    },
                },
                CompleteSecretRefreshRequest {
                    lease_id: "lease-of-FAILING_TOKEN".to_owned(),
                    outcome: SecretRefreshOutcome::Failed {
                        error: "it exited 2: not signed in".to_owned(),
                    },
                },
            ]
        );

        let mut view = SecretsView {
            rows,
            unmanaged: Vec::new(),
        };
        mark_approved(&store, &mut view).await.unwrap();
        let approved: Vec<_> = view.rows.iter().map(|row| row.approved_here).collect();
        assert_eq!(
            approved,
            [
                Some(true),
                Some(true),
                Some(true),
                Some(false),
                Some(false),
                Some(true)
            ]
        );
    }
}
