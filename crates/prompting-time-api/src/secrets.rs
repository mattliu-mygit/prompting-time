//! The cloud's secrets: the list every connected Mac shows in Settings → Cloud, their sources and
//! schedules, values Matt pastes, and the refreshes a Mac claims and completes. The cloud keeps
//! the list (`secrets` rows) and saves each value to Forge; no reply, error or row ever carries a
//! value, and a value is kept out of backups as it arrives.

use std::collections::BTreeMap;
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use prompting_time_core::store::{Claim, Secret, Source, Status, StoreError};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{CommandError, Handler, Request, Response, keep_out_of_backups};

/// The longest error a refresh records: its first line, cut here.
const ERROR_CHARS: usize = 300;

/// Where a secret's value comes from, as `prompting_time_core::store::Source` says.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum SecretSource {
    Paste,
    SignIn {
        cli: String,
    },
    MacCommand {
        argv: Vec<String>,
        json_field: Option<String>,
    },
    MacKeychain {
        service: String,
        account: String,
    },
    CloudRefresher {
        script: String,
        hosts: Vec<String>,
        writes: Vec<String>,
    },
    Server,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SecretStatus {
    Fresh,
    Due,
    Stale,
    Failing,
}

/// A secret's value, on its way to Forge; its `Debug` never shows it.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(transparent)]
pub struct SecretText(pub String);

impl fmt::Debug for SecretText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretText([hidden])")
    }
}

/// A secret as the list shows it. Never its value.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SecretRow {
    /// Its Forge name.
    pub name: String,
    /// What uses it: the cloud instance, a sign-in's tasks, a repo's setup, a refresher.
    pub used_by: Vec<String>,
    pub source: SecretSource,
    /// What runs, as Matt approves it; null for a source that runs nothing.
    pub source_text: Option<String>,
    /// What a Mac's approval names; null for a source that runs nothing.
    pub source_sha256: Option<String>,
    pub every_seconds: Option<u32>,
    /// When a value was last saved, in seconds since 1970; for the instance's own, when it started.
    pub saved_at: Option<String>,
    pub expires_at: Option<String>,
    pub status: SecretStatus,
    /// Why the last refresh failed, without any value.
    pub error: Option<String>,
    /// Whether this Mac approved the source: filled by the Mac app from its own approvals after
    /// the cloud's reply, which never sets it.
    #[serde(default)]
    pub approved_here: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SecretsView {
    pub rows: Vec<SecretRow>,
    /// The secrets Forge holds that no row manages, by name; none when Forge couldn't list them.
    pub unmanaged: Vec<String>,
}

/// Adds a secret, or changes its source and schedule.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SaveSecretSourceRequest {
    pub name: String,
    pub source: SecretSource,
    /// How often it's refreshed, at least an hour; null only by hand.
    pub every_seconds: Option<u32>,
}

/// A value Matt pasted, saved to Forge and never kept.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SetSecretValueRequest {
    pub name: String,
    pub value: SecretText,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SecretNameRequest {
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSecretRequest {
    pub name: String,
    /// Also deletes Forge's value, which tasks then go without.
    pub from_forge: bool,
}

/// A Mac's claim on a due refresh, naming the hash of the source it approved.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClaimSecretRefreshRequest {
    pub name: String,
    pub source_sha256: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum SecretClaim {
    /// The refresh is this Mac's for five minutes.
    Claimed { lease_id: String },
    /// Another Mac is refreshing it or already did, or its last refresh failed.
    Taken,
    /// The source isn't the one this Mac approved, or the secret is gone.
    Changed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CompleteSecretRefreshRequest {
    pub lease_id: String,
    pub outcome: SecretRefreshOutcome,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum SecretRefreshOutcome {
    /// The new value, and how many seconds it lasts when that's known.
    Ok {
        value: SecretText,
        expires_in: Option<u32>,
    },
    /// Why the source failed, without any value.
    Failed { error: String },
}

impl From<Source> for SecretSource {
    fn from(source: Source) -> Self {
        match source {
            Source::Paste => SecretSource::Paste,
            Source::SignIn { cli } => SecretSource::SignIn { cli },
            Source::MacCommand { argv, json_field } => {
                SecretSource::MacCommand { argv, json_field }
            }
            Source::MacKeychain { service, account } => {
                SecretSource::MacKeychain { service, account }
            }
            Source::CloudRefresher {
                script,
                hosts,
                writes,
            } => SecretSource::CloudRefresher {
                script,
                hosts,
                writes,
            },
            Source::Server => SecretSource::Server,
        }
    }
}

impl From<SecretSource> for Source {
    fn from(source: SecretSource) -> Self {
        match source {
            SecretSource::Paste => Source::Paste,
            SecretSource::SignIn { cli } => Source::SignIn { cli },
            SecretSource::MacCommand { argv, json_field } => {
                Source::MacCommand { argv, json_field }
            }
            SecretSource::MacKeychain { service, account } => {
                Source::MacKeychain { service, account }
            }
            SecretSource::CloudRefresher {
                script,
                hosts,
                writes,
            } => Source::CloudRefresher {
                script,
                hosts,
                writes,
            },
            SecretSource::Server => Source::Server,
        }
    }
}

impl From<Status> for SecretStatus {
    fn from(status: Status) -> Self {
        match status {
            Status::Fresh => SecretStatus::Fresh,
            Status::Due => SecretStatus::Due,
            Status::Stale => SecretStatus::Stale,
            Status::Failing => SecretStatus::Failing,
        }
    }
}

/// Seconds since 1970, now.
pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

/// Whether `name` can be a Forge secret's and a variable's: capitals, digits and `_`, not first a
/// digit, as the table holds them.
pub fn is_secret_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_uppercase() || first == b'_')
        && bytes.all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
        && name.len() <= 128
}

/// `error`'s first line, cut to `ERROR_CHARS`.
pub fn first_line(error: &str) -> String {
    let line = error.lines().find(|line| !line.trim().is_empty());
    let line = line.unwrap_or("it failed without saying why").trim();
    match line.char_indices().nth(ERROR_CHARS) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_owned(),
    }
}

fn refused(message: impl Into<String>) -> CommandError {
    CommandError {
        code: "invalid-request".into(),
        message: message.into(),
        action: None,
    }
}

fn stored(error: StoreError) -> CommandError {
    CommandError {
        code: "secrets-store".into(),
        message: format!("The cloud couldn't read or write its secrets: {error}"),
        action: None,
    }
}

fn forge_failed(message: String) -> CommandError {
    CommandError {
        code: "forge".into(),
        message,
        action: Some("Try again in a minute.".to_owned()),
    }
}

/// Refuses a name that can't be a secret's, and a secret the screen doesn't change: the cloud
/// instance's own, set when it's deployed, and a login, which a sign-in from Slack saves.
fn changeable(name: &str, secret: Option<&Secret>) -> Result<(), CommandError> {
    if !is_secret_name(name) {
        return Err(refused(format!(
            "\"{name}\" can't be a secret's name: use capitals, digits and _, such as EXAMPLE_TOKEN."
        )));
    }
    match secret.map(|secret| &secret.source) {
        Some(Source::SignIn { cli }) => Err(refused(format!(
            "{name} is the {cli} login: send \"sign in to {cli}\" to the Slack bot to renew it."
        ))),
        _ => Ok(()),
    }
}

/// The cloud instance's side of the seven secrets requests.
pub(crate) async fn handle(local: &Handler, request: Request) -> Result<Response, CommandError> {
    let forge = local.forge.as_ref().ok_or_else(|| CommandError {
        code: "secrets-unavailable".into(),
        message: "Secrets live on the cloud instance, which saves them with PT_FORGE_KEY."
            .to_owned(),
        action: None,
    })?;
    let core = local.core()?;
    let store = core.store();
    let now = unix_now();
    let server = |name: &str| local.server_secrets.contains(&name);
    let answer = match request {
        Request::ListSecrets => return Ok(Response::Secrets(list(local, now).await?)),
        Request::SaveSecretSource(request) => {
            let secret = store.secret(&request.name).await.map_err(stored)?;
            changeable(&request.name, secret.as_ref())?;
            let source = Source::from(request.source);
            if matches!(source, Source::SignIn { .. } | Source::Server) || server(&request.name) {
                return Err(refused(
                    "A secret's source can be a paste, a Mac's command or Keychain item, or a cloud refresher.",
                ));
            }
            if request.every_seconds.is_some_and(|every| every < 3600) {
                return Err(refused("A secret is refreshed at most once an hour."));
            }
            if let Source::CloudRefresher { writes, .. } = &source
                && let Some(bad) = writes.iter().find(|name| !is_secret_name(name))
            {
                return Err(refused(format!("\"{bad}\" can't be a secret's name.")));
            }
            store
                .save_secret_source(
                    &request.name,
                    &source,
                    request.every_seconds.map(i64::from),
                    now,
                )
                .await
                .map_err(stored)?;
            if matches!(source, Source::CloudRefresher { .. }) {
                local.refresh_asked.notify_one();
            }
            Response::Unit(())
        }
        Request::SetSecretValue(request) => {
            let secret = store.secret(&request.name).await.map_err(stored)?;
            changeable(&request.name, secret.as_ref())?;
            if server(&request.name) {
                return Err(refused(format!(
                    "{} is the cloud instance's own: it's set when the instance is deployed.",
                    request.name
                )));
            }
            let value = request.value.0.trim();
            if value.is_empty() {
                return Err(refused("Paste a value first."));
            }
            keep_out_of_backups(value);
            forge
                .save(&request.name, value)
                .await
                .map_err(forge_failed)?;
            store
                .secret_saved(&request.name, &Source::Paste, now, None)
                .await
                .map_err(stored)?;
            Response::Unit(())
        }
        Request::RefreshSecret(request) => {
            let secret = store.secret(&request.name).await.map_err(stored)?;
            changeable(&request.name, secret.as_ref())?;
            match secret.map(|secret| secret.source) {
                None => return Err(refused(format!("There's no secret {}.", request.name))),
                Some(source) if source.text().is_none() => {
                    return Err(refused(format!(
                        "Nothing refreshes {}: set a new value instead.",
                        request.name
                    )));
                }
                Some(_) => {}
            }
            store
                .ask_secret_refresh(&request.name, now)
                .await
                .map_err(stored)?;
            local.refresh_asked.notify_one();
            Response::Unit(())
        }
        Request::DeleteSecret(request) => {
            if server(&request.name) {
                return Err(refused(format!(
                    "{} is the cloud instance's own, which it needs to start.",
                    request.name
                )));
            }
            if request.from_forge {
                forge.delete(&request.name).await.map_err(forge_failed)?;
            }
            store.delete_secret(&request.name).await.map_err(stored)?;
            Response::Unit(())
        }
        Request::ClaimSecretRefresh(request) => {
            let claim = store
                .claim_secret_refresh(&request.name, &request.source_sha256, now)
                .await
                .map_err(stored)?;
            return Ok(Response::SecretClaim(match claim {
                Claim::Claimed { lease_id } => SecretClaim::Claimed { lease_id },
                Claim::Taken => SecretClaim::Taken,
                Claim::Changed => SecretClaim::Changed,
            }));
        }
        Request::CompleteSecretRefresh(request) => {
            let secret = store
                .complete_secret_refresh(&request.lease_id, now)
                .await
                .map_err(stored)?
                .ok_or_else(|| CommandError {
                    code: "lease-ended".into(),
                    message: "That refresh's claim ended, so another may have taken it.".to_owned(),
                    action: None,
                })?;
            match request.outcome {
                SecretRefreshOutcome::Ok { value, expires_in } => {
                    let value = value.0.trim();
                    keep_out_of_backups(value);
                    let saved = match value.is_empty() {
                        true => Err("the source gave an empty value".to_owned()),
                        false => forge.save(&secret.name, value).await,
                    };
                    if let Err(error) = saved {
                        store
                            .secret_failed(&secret.name, &error)
                            .await
                            .map_err(stored)?;
                        local.secrets_changed();
                        return Err(forge_failed(error));
                    }
                    let expires_at = expires_in.map(|seconds| now + i64::from(seconds));
                    store
                        .secret_saved(&secret.name, &secret.source, now, expires_at)
                        .await
                        .map_err(stored)?;
                }
                SecretRefreshOutcome::Failed { error } => {
                    store
                        .secret_failed(&secret.name, &first_line(&error))
                        .await
                        .map_err(stored)?;
                }
            }
            Response::Unit(())
        }
        _ => unreachable!("only the secrets requests come here"),
    };
    local.secrets_changed();
    Ok(answer)
}

/// The rows, the instance's own secrets it has no row of, and Forge's other secrets.
async fn list(local: &Handler, now: i64) -> Result<SecretsView, CommandError> {
    let core = local.core()?;
    let secrets = core.store().secrets().await.map_err(stored)?;
    let mut used_by = used_by(local, &secrets);
    let mut rows: Vec<SecretRow> = (secrets.iter())
        .map(|secret| SecretRow {
            name: secret.name.clone(),
            used_by: used_by.remove(&secret.name).unwrap_or_default(),
            source_text: secret.source.text(),
            source_sha256: secret.source.sha256(),
            source: secret.source.clone().into(),
            every_seconds: (secret.every_seconds).and_then(|every| u32::try_from(every).ok()),
            saved_at: secret.saved_at.map(|at| at.to_string()),
            expires_at: secret.expires_at.map(|at| at.to_string()),
            status: secret.status(now).into(),
            error: secret.error.clone(),
            approved_here: None,
        })
        .collect();
    let started = local.started_at.to_string();
    for name in local.server_secrets {
        if std::env::var_os(name).is_some() && !secrets.iter().any(|secret| secret.name == *name) {
            rows.push(SecretRow {
                name: (*name).to_owned(),
                used_by: vec!["the cloud instance".to_owned()],
                source: SecretSource::Server,
                source_text: None,
                source_sha256: None,
                every_seconds: None,
                saved_at: Some(started.clone()),
                expires_at: None,
                status: SecretStatus::Fresh,
                error: None,
                approved_here: None,
            });
        }
    }
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    let forge = local.forge.as_ref().expect("handle checked Forge");
    let unmanaged = match forge.names().await {
        Ok(names) => (names.into_iter())
            .map(|secret| secret.name)
            .filter(|name| !rows.iter().any(|row| row.name == *name))
            .collect(),
        Err(error) => {
            eprintln!("prompting-time: can't list Forge's secrets: {error}");
            Vec::new()
        }
    };
    Ok(SecretsView { rows, unmanaged })
}

/// What uses each secret: a sign-in's tasks, a refresher that writes it, and each repo whose
/// environment file's setup names it.
fn used_by(local: &Handler, secrets: &[Secret]) -> BTreeMap<String, Vec<String>> {
    let mut used: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for secret in secrets {
        match &secret.source {
            Source::SignIn { cli } => (used.entry(secret.name.clone()).or_default())
                .push(format!("cloud tasks' {cli} login")),
            Source::CloudRefresher { writes, .. } => {
                for name in writes {
                    (used.entry(name.clone()).or_default())
                        .push(format!("{}'s refresher", secret.name));
                }
            }
            _ => {}
        }
    }
    let files = (local.execution().ok()).and_then(|execution| {
        crate::environments::environment_files(&execution.paths().config).ok()
    });
    for file in files.into_iter().flatten() {
        for name in crate::environments::setup_secret_names(&file.text) {
            (used.entry(name).or_default()).push(format!("{} setup", file.repository));
        }
    }
    used
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::Json;
    use axum::extract::State;
    use axum::routing::post;
    use prompting_time_core::app::PromptingTime;
    use prompting_time_core::forge::Forge;
    use prompting_time_core::router::Router;
    use prompting_time_core::runtime::MAX_CONCURRENT_ROOT_RUNS;
    use prompting_time_core::store::Store;
    use prompting_time_core::workspace::WorkspaceManager;
    use serde_json::{Value, json};

    use super::*;

    const VALUE: &str = "invented-secret-value-1234";

    /// Each GraphQL request's body.
    type Calls = Arc<Mutex<Vec<Value>>>;

    /// A stand-in for W&B's GraphQL API that records each request and lists `EXAMPLE_TOKEN` and
    /// `OTHER_TOKEN`.
    async fn forge() -> (Forge, Calls) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/graphql", listener.local_addr().unwrap());
        let calls: Calls = Arc::default();
        let app = axum::Router::new()
            .route(
                "/graphql",
                post(|State(calls): State<Calls>, Json(body): Json<Value>| async move {
                    calls.lock().unwrap().push(body.clone());
                    let query = body["query"].as_str().unwrap_or_default();
                    Json(match query {
                        q if q.contains("upsertUserSecret") => {
                            json!({ "data": { "upsertUserSecret": { "clientMutationId": null } } })
                        }
                        q if q.contains("deleteUserSecret") => {
                            json!({ "data": { "deleteUserSecret": { "success": true } } })
                        }
                        _ => json!({ "data": { "viewer": { "secrets": [
                            { "name": "EXAMPLE_TOKEN", "createdAt": "2026-01-01T00:00:00" },
                            { "name": "OTHER_TOKEN", "createdAt": "2026-01-01T00:00:00" },
                        ] } } }),
                    })
                }),
            )
            .with_state(Arc::clone(&calls));
        tokio::spawn(async move { axum::serve(listener, app).await });
        (Forge::new(url, "invented-forge-key"), calls)
    }

    async fn handler(forge: Forge) -> (tempfile::TempDir, Handler) {
        let folder = tempfile::tempdir().unwrap();
        let core = PromptingTime::new(
            Store::open_in_memory().await.unwrap(),
            Router::default(),
            WorkspaceManager::new(folder.path()),
            vec![],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let mut handler = Handler::new(Some(core), vec![], None, None, Err("HOME"));
        handler.forge = Some(forge);
        (folder, handler)
    }

    async fn call(handler: &Handler, request: Request) -> Result<Response, CommandError> {
        let debug = format!("{request:?}");
        assert!(!debug.contains(VALUE), "{debug}");
        let answer = handler.handle(request, &|_| {}).await;
        let shown = match &answer {
            Ok(response) => serde_json::to_string(response).unwrap(),
            Err(error) => format!("{error:?}"),
        };
        assert!(!shown.contains(VALUE), "{shown}");
        answer
    }

    async fn view(handler: &Handler) -> SecretsView {
        call(handler, Request::ListSecrets)
            .await
            .unwrap()
            .try_into()
            .unwrap()
    }

    #[tokio::test]
    async fn a_paste_saves_to_forge_and_no_reply_carries_the_value() {
        let (forge, calls) = forge().await;
        let (_folder, handler) = handler(forge).await;
        let mut changes = handler.secrets.subscribe();
        assert_eq!(
            view(&handler).await.unmanaged,
            ["EXAMPLE_TOKEN", "OTHER_TOKEN"]
        );

        let paste = SetSecretValueRequest {
            name: "EXAMPLE_TOKEN".to_owned(),
            value: SecretText(format!(" {VALUE}\n")),
        };
        call(&handler, Request::SetSecretValue(paste))
            .await
            .unwrap();
        assert!(changes.try_recv().is_ok(), "the Macs hear of it");
        let saved = calls.lock().unwrap().last().cloned().unwrap();
        assert_eq!(
            saved["variables"]["input"],
            json!({ "secretName": "EXAMPLE_TOKEN", "secretValue": VALUE })
        );
        let listed = view(&handler).await;
        assert_eq!(listed.unmanaged, ["OTHER_TOKEN"]);
        let row = &listed.rows[0];
        assert_eq!(
            (row.name.as_str(), &row.source, row.status),
            ("EXAMPLE_TOKEN", &SecretSource::Paste, SecretStatus::Fresh)
        );
        assert!(row.saved_at.is_some());

        let refused = SetSecretValueRequest {
            name: "lower-case".to_owned(),
            value: SecretText(VALUE.to_owned()),
        };
        let refused = call(&handler, Request::SetSecretValue(refused)).await;
        assert_eq!(refused.unwrap_err().code, "invalid-request");
        let pasted = (calls.lock().unwrap().iter())
            .filter(|call| call["query"].as_str().unwrap().contains("upsertUserSecret"))
            .count();
        assert_eq!(pasted, 1);

        let delete = DeleteSecretRequest {
            name: "EXAMPLE_TOKEN".to_owned(),
            from_forge: true,
        };
        call(&handler, Request::DeleteSecret(delete)).await.unwrap();
        let deleted = calls.lock().unwrap().last().cloned().unwrap();
        assert_eq!(
            deleted["variables"]["input"],
            json!({ "secretName": "EXAMPLE_TOKEN" })
        );
        assert!(view(&handler).await.rows.is_empty());
    }

    #[tokio::test]
    async fn a_mac_claims_with_the_hash_it_approved_and_completes_once() {
        let (forge, calls) = forge().await;
        let (_folder, handler) = handler(forge).await;
        let source = SecretSource::MacCommand {
            argv: vec!["example-cli".to_owned(), "token".to_owned()],
            json_field: None,
        };
        let save = SaveSecretSourceRequest {
            name: "EXAMPLE_TOKEN".to_owned(),
            source: source.clone(),
            every_seconds: Some(7 * 24 * 60 * 60),
        };
        call(&handler, Request::SaveSecretSource(save.clone()))
            .await
            .unwrap();
        let row = view(&handler).await.rows.remove(0);
        assert_eq!(row.status, SecretStatus::Due);
        assert_eq!(row.source_text.as_deref(), Some("example-cli token"));
        let sha = row.source_sha256.unwrap();

        let claim = |sha: &str| {
            Request::ClaimSecretRefresh(ClaimSecretRefreshRequest {
                name: "EXAMPLE_TOKEN".to_owned(),
                source_sha256: sha.to_owned(),
            })
        };
        let stale: SecretClaim = call(&handler, claim(&"0".repeat(64)))
            .await
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(stale, SecretClaim::Changed);
        let SecretClaim::Claimed { lease_id } = call(&handler, claim(&sha))
            .await
            .unwrap()
            .try_into()
            .unwrap()
        else {
            panic!("the claim was refused");
        };
        let taken: SecretClaim = call(&handler, claim(&sha))
            .await
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(taken, SecretClaim::Taken);

        let complete = Request::CompleteSecretRefresh(CompleteSecretRefreshRequest {
            lease_id: lease_id.clone(),
            outcome: SecretRefreshOutcome::Ok {
                value: SecretText(VALUE.to_owned()),
                expires_in: Some(3600),
            },
        });
        call(&handler, complete.clone()).await.unwrap();
        assert_eq!(
            calls.lock().unwrap().last().unwrap()["variables"]["input"]["secretValue"],
            VALUE
        );
        let row = view(&handler).await.rows.remove(0);
        assert_eq!(row.status, SecretStatus::Fresh);
        assert_eq!(
            row.expires_at.unwrap().parse::<i64>().unwrap()
                - row.saved_at.unwrap().parse::<i64>().unwrap(),
            3600
        );
        let again = call(&handler, complete).await.unwrap_err();
        assert_eq!(again.code, "lease-ended");

        // A source that fails records its first line.
        call(
            &handler,
            Request::RefreshSecret(SecretNameRequest {
                name: "EXAMPLE_TOKEN".to_owned(),
            }),
        )
        .await
        .unwrap();
        let SecretClaim::Claimed { lease_id } = call(&handler, claim(&sha))
            .await
            .unwrap()
            .try_into()
            .unwrap()
        else {
            panic!("the claim was refused");
        };
        let failed = Request::CompleteSecretRefresh(CompleteSecretRefreshRequest {
            lease_id,
            outcome: SecretRefreshOutcome::Failed {
                error: "couldn't start it: no such file\nmore".to_owned(),
            },
        });
        call(&handler, failed).await.unwrap();
        let row = view(&handler).await.rows.remove(0);
        assert_eq!(row.status, SecretStatus::Failing);
        assert_eq!(
            row.error.as_deref(),
            Some("couldn't start it: no such file")
        );
    }

    #[test]
    fn a_secret_name_is_a_variable_s() {
        for name in ["EXAMPLE_TOKEN", "_X", "A1"] {
            assert!(is_secret_name(name), "{name}");
        }
        for name in ["", "1A", "lower", "A-B", "A B", &"A".repeat(129)] {
            assert!(!is_secret_name(name), "{name}");
        }
    }
}
