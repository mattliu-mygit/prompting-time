//! The cloud's secrets as time passes: refreshers in sandboxes on eevee's fake provider, values
//! saved to a stand-in for W&B's GraphQL API, and the Slack DM about a stale secret. Nothing
//! reaches W&B or Slack, and every value here is invented.

mod support;

use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::State;
use axum::routing::post;
use prompting_time_api::Host;
use prompting_time_core::forge::Forge;
use prompting_time_core::providers::eevee::Sandboxes;
use prompting_time_core::store::{Secret, Source, Status};
use prompting_time_server::secrets;
use serde_json::{Value, json};

use support::sandboxes::{self, FakeSandboxes};
use support::*;

/// The secret's value Forge holds now, which the fake gives the refresher's sandbox by name.
const OLD: &str = "invented-old-token-0001";
const COMPANION: &str = "invented-refresh-token-0002";
/// What the refreshers print: the secret's next value, made from the old, and its companion's.
const REFRESHES: &str = r#"printf '{"values": {"EXAMPLE_TOKEN": "%s-next", "EXAMPLE_REFRESH": "invented-refresh-token-0003"}, "expires_in": 3600}' "$EXAMPLE_TOKEN""#;

/// Each secret the stand-in Forge saved, as (name, value).
type Saved = Arc<Mutex<Vec<(String, String)>>>;

async fn forge() -> (Forge, Saved) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/graphql", listener.local_addr().unwrap());
    let saved: Saved = Arc::default();
    let app = axum::Router::new()
        .route(
            "/graphql",
            post(
                |State(saved): State<Saved>, Json(body): Json<Value>| async move {
                    let input = &body["variables"]["input"];
                    saved.lock().unwrap().push((
                        input["secretName"].as_str().unwrap().to_owned(),
                        input["secretValue"].as_str().unwrap().to_owned(),
                    ));
                    Json(json!({ "data": { "upsertUserSecret": { "clientMutationId": null } } }))
                },
            ),
        )
        .with_state(Arc::clone(&saved));
    tokio::spawn(async move { axum::serve(listener, app).await });
    (Forge::new(url, "invented-forge-key"), saved)
}

struct Cloud {
    _folder: tempfile::TempDir,
    fake: FakeSandboxes,
    sandboxes: Sandboxes,
    host: Arc<Host>,
}

/// The cloud instance on the fake, whose provider holds `EXAMPLE_TOKEN` and `EXAMPLE_REFRESH`.
async fn cloud() -> Cloud {
    let folder = tempfile::tempdir().unwrap();
    let fake = FakeSandboxes::new(folder.path(), sandboxes::ANSWERS);
    let provider = fake.folder.join("provider-with-secrets");
    executable(
        &provider,
        &format!(
            "#!/bin/sh\nexport FAKE_PROVIDER_SECRET_EXAMPLE_TOKEN='{OLD}' FAKE_PROVIDER_SECRET_EXAMPLE_REFRESH='{COMPANION}'\nexec '{}' \"$@\"\n",
            fake.folder.join("provider").display()
        ),
    );
    let mut sandboxes = fake.sandboxes(None);
    sandboxes.provider = Some(vec![provider.display().to_string()]);
    let host = sandboxes::host(
        folder.path(),
        sandboxes::ANSWERS,
        Some(sandboxes.clone()),
        &[],
    )
    .await;
    Cloud {
        _folder: folder,
        fake,
        sandboxes,
        host,
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

impl Cloud {
    /// Saves `EXAMPLE_TOKEN`'s refresher, `script`, which may also write `EXAMPLE_REFRESH`.
    async fn refresher(&self, script: &str) {
        let source = Source::CloudRefresher {
            script: script.to_owned(),
            hosts: vec!["tokens.example.com".to_owned()],
            writes: vec!["EXAMPLE_REFRESH".to_owned()],
        };
        let store = self.host.handler().core().unwrap().store().clone();
        store
            .save_secret_source("EXAMPLE_TOKEN", &source, Some(7 * 24 * 60 * 60), now())
            .await
            .unwrap();
    }

    async fn tick(&self, forge: &Forge) {
        let mut last = HashMap::new();
        secrets::tick(&self.host, Some(&self.sandboxes), forge, &mut last).await;
    }

    async fn secret(&self, name: &str) -> Option<Secret> {
        let store = self.host.handler().core().unwrap().store().clone();
        store.secret(name).await.unwrap()
    }
}

#[tokio::test]
async fn a_due_refresher_saves_what_it_prints_and_its_sandbox_goes() {
    let cloud = cloud().await;
    let (forge, saved) = forge().await;
    cloud.refresher(REFRESHES).await;
    let mut changes = cloud.host.subscribe();

    cloud.tick(&forge).await;

    assert_eq!(
        *saved.lock().unwrap(),
        [
            (
                "EXAMPLE_REFRESH".to_owned(),
                "invented-refresh-token-0003".to_owned()
            ),
            ("EXAMPLE_TOKEN".to_owned(), format!("{OLD}-next")),
        ]
    );
    let token = cloud.secret("EXAMPLE_TOKEN").await.unwrap();
    assert_eq!(token.status(now()), Status::Fresh);
    assert_eq!(token.expires_at.unwrap() - token.saved_at.unwrap(), 3600);
    let companion = cloud.secret("EXAMPLE_REFRESH").await.unwrap();
    assert_eq!((companion.source, companion.saves), (Source::Paste, 1));
    assert_eq!(
        cloud.fake.live(),
        Vec::<Value>::new(),
        "the sandbox is gone"
    );
    let mut told = false;
    while let Ok(event) = changes.try_recv() {
        told |= matches!(
            event,
            prompting_time_api::HostEvent::Changed(prompting_time_api::AppInvalidation::Secrets)
        );
    }
    assert!(told, "the Macs hear of it");

    // Fresh now, so the next tick runs nothing.
    cloud.tick(&forge).await;
    assert_eq!(saved.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_refresher_printing_a_name_it_doesnt_list_saves_nothing() {
    let cloud = cloud().await;
    let (forge, saved) = forge().await;
    cloud
        .refresher(r#"printf '{"values": {"EXAMPLE_TOKEN": "invented-new-0004", "OTHER_TOKEN": "invented-new-0005"}}'"#)
        .await;

    cloud.tick(&forge).await;

    assert!(saved.lock().unwrap().is_empty());
    let token = cloud.secret("EXAMPLE_TOKEN").await.unwrap();
    assert_eq!(token.status(now()), Status::Failing);
    assert_eq!(
        token.error.as_deref(),
        Some("it printed OTHER_TOKEN, which isn't its own secret or one it lists")
    );
    assert!(cloud.secret("OTHER_TOKEN").await.is_none());
}

#[tokio::test]
async fn a_failing_refresher_keeps_its_first_line_without_the_values_known() {
    let cloud = cloud().await;
    let (forge, saved) = forge().await;
    cloud.refresher(REFRESHES).await;
    cloud.tick(&forge).await;
    let refreshed = format!("{OLD}-next");
    assert_eq!(saved.lock().unwrap()[1].1, refreshed);

    cloud
        .refresher(
            "echo \"the token $EXAMPLE_TOKEN-next was refused\" >&2; echo 'second line' >&2; exit 3",
        )
        .await;
    cloud.tick(&forge).await;

    let token = cloud.secret("EXAMPLE_TOKEN").await.unwrap();
    assert_eq!(token.status(now()), Status::Failing);
    let error = token.error.unwrap();
    assert_eq!(error, "it exited 3: the token [redacted] was refused");
    assert_eq!(saved.lock().unwrap().len(), 2);
    assert_eq!(cloud.fake.live(), Vec::<Value>::new());
    let data = fs::read_dir(cloud._folder.path().join("data")).unwrap();
    for file in data.flatten().filter(|file| file.path().is_file()) {
        let bytes = fs::read(file.path()).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains(&refreshed),
            "{:?} holds the value",
            file.path()
        );
    }
}

#[tokio::test]
async fn a_stale_secret_is_dmed_once() {
    let (folder, host) = Bot::host(sandboxes::ANSWERS).await;
    let store = host.handler().core().unwrap().store().clone();
    let source = Source::MacCommand {
        argv: vec!["example-cli".to_owned(), "token".to_owned()],
        json_field: None,
    };
    store
        .save_secret_source("EXAMPLE_TOKEN", &source, Some(3600), now())
        .await
        .unwrap();
    store
        .secret_saved("EXAMPLE_TOKEN", &source, now() - 3 * 24 * 60 * 60, None)
        .await
        .unwrap();
    let bot = Bot::start_with((folder, host), None).await;
    let slack = &bot.slack_stand_in;
    let stale = "EXAMPLE_TOKEN is stale: nothing refreshed it in time, so tasks that need it may \
                 fail. Open Prompting Time's Settings → Cloud → Secrets to refresh it or set a new \
                 value.";
    slack
        .until("the DM", |seen| {
            seen.posts.iter().any(|post| post["text"] == stale)
        })
        .await;

    // Another change of the secrets, and a reconnection, tell Matt nothing new.
    bot.host.handler().secrets_changed();
    bot.slack.close().await;
    bot.slack.reopen();
    slack
        .until("a second socket", |seen| seen.sockets_opened == 2)
        .await;
    slack.status().await;
    let seen = slack.seen.borrow();
    let dms = seen.posts.iter().filter(|post| post["text"] == stale);
    assert_eq!(dms.count(), 1);
    drop(seen);
    bot.host.shutdown().await;
}
