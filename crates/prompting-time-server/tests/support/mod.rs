//! A stand-in Slack on 127.0.0.1, for the bot's tests: the Web API methods it calls and a Socket
//! Mode socket the test sends envelopes on. Nothing reaches Slack, and the agent is a stand-in
//! `claude`. Every ID and token here is invented. Each test file uses only some of it.
#![allow(dead_code)]

pub mod sandboxes;

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::Router;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, post};
use eevee_os::spawn::Spawn;
use prompting_time_api::{ConversationPage, Host, HostOptions, ListConversationsRequest, Request};
use prompting_time_server::logins::{CHECK_EVERY, Logins};
use prompting_time_server::slack::{Slack, SlackConfig};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, timeout};

pub const CLAUDE: &str =
    include_str!("../../../prompting-time-core/tests/fixtures/claude_stand_in.py");
pub const MATT: &str = "U0INVENTEDMATT";
pub const SOMEONE_ELSE: &str = "U0INVENTEDOTHER";
pub const CHANNEL: &str = "D0INVENTED";
pub const APP_TOKEN: &str = "xapp-invented";
pub const BOT_TOKEN: &str = "xoxb-invented";
pub const WAIT: Duration = Duration::from_secs(20);
/// How long a test waits for something it expects before calling it hung. It only ends a test
/// that would otherwise wait forever, so it is long: on a machine busy with other builds and
/// tests, a cloud task's turn on the fake provider has taken over a minute.
pub const HUNG: Duration = Duration::from_secs(180);

/// What the stand-in Slack saw, and what it serves.
#[derive(Default)]
pub struct Seen {
    /// Each envelope_id the bot acknowledged.
    pub acks: Vec<String>,
    /// Each acknowledgement's payload, by envelope_id, for those that had one.
    pub ack_payloads: Vec<(String, Value)>,
    /// Each chat.postMessage body, with the ts it got.
    pub posts: Vec<Value>,
    /// Each chat.update body, and when it came.
    pub updates: Vec<Value>,
    pub updated_at: Vec<Instant>,
    /// Each views.open body.
    pub views: Vec<Value>,
    /// Each user conversations.open opened the DM with.
    pub dms: Vec<String>,
    /// Each chat.delete body, which the bot never sends: it can delete only its own messages.
    pub deletes: Vec<Value>,
    /// The DM's messages: conversations.history serves the top-level ones, and
    /// conversations.replies a thread's.
    pub history: Vec<Value>,
    /// How many of the next chat.postMessage calls fail.
    pub post_failures: usize,
    /// The next_cursor conversations.history answers its call number with, when set.
    pub next_cursor: Option<fn(usize) -> String>,
    pub history_calls: usize,
    /// The address apps.connections.open answers with instead of its own socket, when set.
    pub socket_url: Option<String>,
    pub sockets_opened: usize,
    pub sockets_closed: usize,
    pub next_micros: u64,
}

#[derive(Clone)]
pub struct StandIn {
    pub seen: Arc<watch::Sender<Seen>>,
    /// The open socket's outgoing frames.
    pub socket: Arc<Mutex<Option<mpsc::UnboundedSender<String>>>>,
    pub address: String,
    /// Where it writes `slack-closed` when a socket closes.
    pub folder: PathBuf,
    /// The seconds every ts it makes starts with: ahead of now, so the bot, which catches up on
    /// nothing older than its first start, sees them as new.
    pub seconds: u64,
}

impl StandIn {
    pub async fn start(folder: &Path) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stand_in = StandIn {
            seen: Arc::new(watch::channel(Seen::default()).0),
            socket: Arc::default(),
            address: listener.local_addr().unwrap().to_string(),
            folder: folder.to_owned(),
            seconds: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + 60,
        };
        let app = Router::new()
            .route("/api/auth.test", post(auth_test))
            .route("/api/apps.connections.open", post(connections_open))
            .route("/api/conversations.open", post(conversations_open))
            .route("/api/chat.postMessage", post(post_message))
            .route("/api/chat.update", post(update))
            .route("/api/chat.delete", post(delete))
            .route("/api/views.open", post(open_view))
            .route("/api/conversations.history", get(history))
            .route("/api/conversations.replies", get(replies))
            .route("/socket", get(socket))
            .with_state(stand_in.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        stand_in
    }

    /// What a bot signs in to this stand-in with, saving logins with `logins`.
    pub fn config(&self, logins: Option<Logins>) -> SlackConfig {
        SlackConfig {
            api_url: format!("http://{}/api/", self.address),
            app_token: APP_TOKEN.to_owned(),
            bot_token: BOT_TOKEN.to_owned(),
            user_id: MATT.to_owned(),
            logins,
            sandboxes: None,
            check_every: CHECK_EVERY,
        }
    }

    pub fn next_ts(&self) -> String {
        let mut micros = 0;
        self.seen.send_modify(|seen| {
            seen.next_micros += 1;
            micros = seen.next_micros;
        });
        format!("{}.{micros:06}", self.seconds)
    }

    /// Waits until what the stand-in saw passes `check`.
    pub async fn until(&self, what: &str, check: impl FnMut(&Seen) -> bool) {
        let mut seen = self.seen.subscribe();
        if timeout(HUNG, seen.wait_for(check)).await.is_err() {
            panic!("never saw {what}");
        }
    }

    /// Sends an envelope on the open socket; answers its envelope_id.
    pub fn envelope(&self, kind: &str, payload: Value) -> String {
        let id = format!("envelope-{}", self.next_ts());
        let envelope = json!({ "envelope_id": id, "type": kind, "payload": payload });
        self.socket
            .lock()
            .unwrap()
            .as_ref()
            .expect("a socket is open")
            .send(envelope.to_string())
            .unwrap();
        id
    }

    /// A message from `user` in the DM, in `thread_ts`'s thread when given, as the event Slack
    /// sends; a top-level one is in the DM's history too. Answers its ts.
    pub fn message(&self, user: &str, text: &str, thread_ts: Option<&str>) -> String {
        let message = self.history_message(user, text, thread_ts);
        self.deliver(&message);
        message["ts"].as_str().unwrap().to_owned()
    }

    /// A message only in the DM's history, as one sent while the bot was disconnected.
    pub fn history_message(&self, user: &str, text: &str, thread_ts: Option<&str>) -> Value {
        let mut message =
            json!({ "type": "message", "user": user, "text": text, "ts": self.next_ts() });
        if let Some(thread_ts) = thread_ts {
            message["thread_ts"] = json!(thread_ts);
        }
        self.seen
            .send_modify(|seen| seen.history.push(message.clone()));
        message
    }

    /// Sends `message` as a message.im event.
    pub fn deliver(&self, message: &Value) -> String {
        let mut event = message.clone();
        event["channel"] = json!(CHANNEL);
        event["channel_type"] = json!("im");
        self.envelope(
            "events_api",
            json!({ "type": "event_callback", "event": event }),
        )
    }

    /// `user` taps the button `index` of the posted message `post`.
    pub fn tap(&self, user: &str, post: &Value, index: usize) -> String {
        let button = &buttons(post)[index];
        self.envelope(
            "interactive",
            json!({
                "type": "block_actions",
                "user": { "id": user },
                "trigger_id": format!("trigger-{}", self.next_ts()),
                "container": { "type": "message", "message_ts": post["ts"], "channel_id": CHANNEL },
                "channel": { "id": CHANNEL },
                "message": { "ts": post["ts"], "text": post["text"] },
                "actions": [{ "type": "button", "action_id": button["action_id"],
                              "value": button["value"], "text": button["text"] }],
            }),
        )
    }

    /// `user` submits the form `view` the bot opened, with its inputs' `values` by block and action,
    /// as Slack's `view.state.values`.
    pub fn submit(&self, user: &str, view: &Value, values: Value) -> String {
        let mut view = view.clone();
        view["id"] = json!(format!("V{}", self.next_ts()));
        view["state"] = json!({ "values": values });
        self.envelope(
            "interactive",
            json!({ "type": "view_submission", "user": { "id": user }, "view": view }),
        )
    }

    pub fn posts_in(&self, thread_ts: &str) -> Vec<Value> {
        let seen = self.seen.borrow();
        let posts = seen
            .posts
            .iter()
            .filter(|post| post["thread_ts"] == thread_ts);
        posts.cloned().collect()
    }

    /// Sends Matt's "status" and waits for its answer: everything sent before it is handled.
    pub async fn status(&self) -> String {
        let before = self.seen.borrow().posts.len();
        self.message(MATT, "status", None);
        self.until("the status list", |seen| {
            seen.posts[before..]
                .iter()
                .any(|post| post["thread_ts"].is_null())
        })
        .await;
        let seen = self.seen.borrow();
        let posts = &seen.posts[before..];
        let list = posts
            .iter()
            .find(|post| post["thread_ts"].is_null())
            .unwrap();
        list["text"].as_str().unwrap().to_owned()
    }
}

pub fn buttons(post: &Value) -> Vec<Value> {
    let blocks = post["blocks"].as_array().cloned().unwrap_or_default();
    let actions = blocks.iter().find(|block| block["type"] == "actions");
    actions.map_or_else(Vec::new, |block| {
        block["elements"].as_array().unwrap().clone()
    })
}

pub fn bearer(headers: &HeaderMap) -> &str {
    let value = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok());
    value
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("")
}

pub fn refused() -> Json<Value> {
    Json(json!({ "ok": false, "error": "invalid_auth" }))
}

async fn auth_test(headers: HeaderMap) -> Json<Value> {
    match bearer(&headers) {
        BOT_TOKEN => Json(
            json!({ "ok": true, "user_id": "U0INVENTEDBOT", "url": "https://invented.slack.com/" }),
        ),
        _ => refused(),
    }
}

async fn connections_open(State(stand_in): State<StandIn>, headers: HeaderMap) -> Json<Value> {
    match bearer(&headers) {
        APP_TOKEN => {
            let url = stand_in.seen.borrow().socket_url.clone();
            let url = url.unwrap_or_else(|| format!("ws://{}/socket", stand_in.address));
            Json(json!({ "ok": true, "url": url }))
        }
        _ => refused(),
    }
}

async fn conversations_open(
    State(stand_in): State<StandIn>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    match (bearer(&headers), body["users"].as_str()) {
        (BOT_TOKEN, Some(user)) => {
            stand_in
                .seen
                .send_modify(|seen| seen.dms.push(user.to_owned()));
            Json(json!({ "ok": true, "channel": { "id": CHANNEL } }))
        }
        _ => refused(),
    }
}

async fn post_message(
    State(stand_in): State<StandIn>,
    headers: HeaderMap,
    Json(mut body): Json<Value>,
) -> Json<Value> {
    if bearer(&headers) != BOT_TOKEN {
        return refused();
    }
    let mut failed = false;
    stand_in.seen.send_modify(|seen| {
        failed = seen.post_failures > 0;
        seen.post_failures = seen.post_failures.saturating_sub(1);
    });
    if failed {
        return Json(json!({ "ok": false, "error": "invented_failure" }));
    }
    let ts = stand_in.next_ts();
    body["ts"] = json!(ts);
    stand_in.seen.send_modify(|seen| seen.posts.push(body));
    Json(json!({ "ok": true, "channel": CHANNEL, "ts": ts }))
}

async fn update(
    State(stand_in): State<StandIn>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    if bearer(&headers) != BOT_TOKEN {
        return refused();
    }
    stand_in.seen.send_modify(|seen| {
        seen.updates.push(body);
        seen.updated_at.push(Instant::now());
    });
    Json(json!({ "ok": true }))
}

async fn open_view(
    State(stand_in): State<StandIn>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    if bearer(&headers) != BOT_TOKEN || !body["trigger_id"].is_string() {
        return refused();
    }
    stand_in.seen.send_modify(|seen| seen.views.push(body));
    Json(json!({ "ok": true }))
}

async fn delete(State(stand_in): State<StandIn>, Json(body): Json<Value>) -> Json<Value> {
    stand_in.seen.send_modify(|seen| seen.deletes.push(body));
    Json(json!({ "ok": true }))
}

async fn history(
    State(stand_in): State<StandIn>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    if bearer(&headers) != BOT_TOKEN || query.get("channel").map(String::as_str) != Some(CHANNEL) {
        return refused();
    }
    let oldest = query.get("oldest").cloned().unwrap_or_default();
    stand_in.seen.send_modify(|seen| seen.history_calls += 1);
    let seen = stand_in.seen.borrow();
    // As Slack's, it lists a thread's first message but not its replies.
    let mut messages = seen
        .history
        .iter()
        .filter(|message| !is_reply(message) && message["ts"].as_str().unwrap() > oldest.as_str())
        .cloned()
        .collect::<Vec<_>>();
    messages.reverse();
    let next_cursor = seen.next_cursor.map(|cursor| cursor(seen.history_calls));
    Json(json!({
        "ok": true, "messages": messages, "has_more": next_cursor.is_some(),
        "response_metadata": { "next_cursor": next_cursor.unwrap_or_default() },
    }))
}

fn is_reply(message: &Value) -> bool {
    message["thread_ts"].is_string() && message["thread_ts"] != message["ts"]
}

/// A thread's first message, then its replies after `oldest`, oldest first, up to `limit`.
async fn replies(
    State(stand_in): State<StandIn>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    if bearer(&headers) != BOT_TOKEN || query.get("channel").map(String::as_str) != Some(CHANNEL) {
        return refused();
    }
    let ts = query.get("ts").cloned().unwrap_or_default();
    let oldest = query.get("oldest").cloned().unwrap_or_default();
    let limit = query.get("limit").map_or(Ok(1000), |limit| limit.parse());
    let seen = stand_in.seen.borrow();
    let root = seen
        .history
        .iter()
        .find(|message| message["ts"] == ts.as_str());
    let replies = seen.history.iter().filter(|message| {
        is_reply(message)
            && message["thread_ts"] == ts.as_str()
            && message["ts"].as_str().unwrap() > oldest.as_str()
    });
    let messages: Vec<Value> = root
        .into_iter()
        .chain(replies)
        .take(limit.unwrap())
        .cloned()
        .collect();
    Json(json!({ "ok": true, "messages": messages }))
}

async fn socket(State(stand_in): State<StandIn>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| serve_socket(stand_in, socket))
}

/// Sends `hello` and the test's envelopes, records each acknowledgement, and writes `slack-closed`
/// once the bot closes the socket.
async fn serve_socket(stand_in: StandIn, mut socket: WebSocket) {
    let (frames, mut outgoing) = mpsc::unbounded_channel();
    *stand_in.socket.lock().unwrap() = Some(frames);
    stand_in.seen.send_modify(|seen| seen.sockets_opened += 1);
    let hello = json!({ "type": "hello", "num_connections": 1 }).to_string();
    let _ = socket.send(WsMessage::Text(hello.into())).await;
    loop {
        tokio::select! {
            Some(frame) = outgoing.recv() => {
                let _ = socket.send(WsMessage::Text(frame.into())).await;
            }
            message = socket.recv() => match message {
                Some(Ok(WsMessage::Text(text))) => {
                    let ack: Value = serde_json::from_str(&text).unwrap();
                    let id = ack["envelope_id"].as_str().unwrap().to_owned();
                    stand_in.seen.send_modify(|seen| {
                        if !ack["payload"].is_null() {
                            seen.ack_payloads.push((id.clone(), ack["payload"].clone()));
                        }
                        seen.acks.push(id);
                    });
                }
                Some(Ok(WsMessage::Close(_)) | Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
        }
    }
    *stand_in.socket.lock().unwrap() = None;
    fs::write(stand_in.folder.join("slack-closed"), "").unwrap();
    stand_in.seen.send_modify(|seen| seen.sockets_closed += 1);
}

/// A host whose stand-in `claude` runs `turn` for each message, the stand-in Slack, and the bot
/// connected to it.
pub struct Bot {
    pub folder: TempDir,
    pub host: Arc<Host>,
    pub slack: Arc<Slack>,
    pub slack_stand_in: StandIn,
}

impl Bot {
    pub async fn start(turn: &str) -> Self {
        Self::start_with(Self::host(turn).await, None).await
    }

    /// A host whose stand-in `claude` runs `turn` for each message, in a new folder, for a test
    /// to set up before the bot starts on it.
    pub async fn host(turn: &str) -> (TempDir, Arc<Host>) {
        let folder = tempfile::tempdir().unwrap();
        let cli = folder.path().join("cli");
        executable(&cli.join("claude"), &format!("{CLAUDE}\n{turn}\n"));
        let host = Arc::new(
            Host::start(HostOptions {
                data_dir: folder.path().join("data"),
                plugin_state_dir: None,
                plugin_cache_dir: None,
                withheld_variables: &[],
                plugin_users: false,
                forge_key_file: None,
                storage_helper: None,
                max_root_runs: 5,
                codex_signed_in: Some(false),
                cli_dir: Some(cli),
                claude_health: None,
                sandboxes: None,
                cli_home: None,
                forge: None,
            })
            .await,
        );
        (folder, host)
    }

    /// The bot on `host`, saving logins with `logins`, connected to a new stand-in Slack.
    pub async fn start_with((folder, host): (TempDir, Arc<Host>), logins: Option<Logins>) -> Self {
        Self::start_configured((folder, host), |config| config.logins = logins).await
    }

    /// The bot on `host`, connected to a new stand-in Slack, with its config as `configure`
    /// leaves it.
    pub async fn start_configured(
        (folder, host): (TempDir, Arc<Host>),
        configure: impl FnOnce(&mut SlackConfig),
    ) -> Self {
        let stand_in = StandIn::start(folder.path()).await;
        let mut config = stand_in.config(None);
        configure(&mut config);
        let slack = Arc::new(Slack::start(Arc::clone(&host), config).await.unwrap());
        stand_in
            .until("the socket open", |seen| seen.sockets_opened == 1)
            .await;
        Self {
            folder,
            host,
            slack,
            slack_stand_in: stand_in,
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    pub async fn tasks(&self) -> ConversationPage {
        let request = Request::ListConversations(ListConversationsRequest {
            cursor: None,
            limit: 20,
        });
        let response = self.host.handler().handle(request, &|_| {}).await;
        response.unwrap().try_into().unwrap()
    }
}

/// Waits until `done` holds.
pub async fn until(what: &str, done: impl Fn() -> bool) {
    until_within(HUNG, what, done).await
}

/// Waits until `done` holds, at most `limit`.
pub async fn until_within(limit: Duration, what: &str, done: impl Fn() -> bool) {
    timeout(limit, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what} never happened"));
}

/// Writes `body` to `path` as an executable through `sh`, so this process never holds `path` open
/// for writing: a child another test thread forks meanwhile would inherit it, and Linux refuses to
/// run a file held open for writing ("Text file busy").
pub fn executable(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut sh = std::process::Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn_locked()
        .unwrap();
    sh.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success());
}
