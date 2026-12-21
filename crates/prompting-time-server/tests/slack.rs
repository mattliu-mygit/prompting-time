//! The Slack bot against a stand-in Slack on 127.0.0.1: the Web API methods it calls and a Socket
//! Mode socket the test sends envelopes on. Nothing reaches Slack, and the agent is a stand-in
//! `claude`. Every ID and token here is invented.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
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
use prompting_time_api::{ConversationPage, Host, HostOptions, ListConversationsRequest, Request};
use prompting_time_server::slack::{Slack, SlackConfig};
use prompting_time_server::upkeep::Upkeep;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

const CLAUDE: &str = include_str!("../../prompting-time-core/tests/fixtures/claude_stand_in.py");
const MATT: &str = "U0INVENTEDMATT";
const SOMEONE_ELSE: &str = "U0INVENTEDOTHER";
const CHANNEL: &str = "D0INVENTED";
const APP_TOKEN: &str = "xapp-invented";
const BOT_TOKEN: &str = "xoxb-invented";
const USER_TOKEN: &str = "xoxp-invented";
const WAIT: Duration = Duration::from_secs(20);

/// What the stand-in Slack saw, and what it serves.
#[derive(Default)]
struct Seen {
    /// Each envelope_id the bot acknowledged.
    acks: Vec<String>,
    /// Each chat.postMessage body, with the ts it got.
    posts: Vec<Value>,
    /// Each chat.update body.
    updates: Vec<Value>,
    /// The DM's top-level messages, which conversations.history serves.
    history: Vec<Value>,
    sockets_opened: usize,
    sockets_closed: usize,
    next_micros: u64,
}

#[derive(Clone)]
struct StandIn {
    seen: Arc<watch::Sender<Seen>>,
    /// The open socket's outgoing frames.
    socket: Arc<Mutex<Option<mpsc::UnboundedSender<String>>>>,
    address: String,
    /// Where it writes `slack-closed` when a socket closes.
    folder: PathBuf,
    /// The seconds every ts it makes starts with: ahead of now, so the bot, which catches up on
    /// nothing older than its first start, sees them as new.
    seconds: u64,
}

impl StandIn {
    async fn start(folder: &Path) -> Self {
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
            .route("/api/conversations.history", get(history))
            .route("/socket", get(socket))
            .with_state(stand_in.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        stand_in
    }

    fn next_ts(&self) -> String {
        let mut micros = 0;
        self.seen.send_modify(|seen| {
            seen.next_micros += 1;
            micros = seen.next_micros;
        });
        format!("{}.{micros:06}", self.seconds)
    }

    /// Waits until what the stand-in saw passes `check`.
    async fn until(&self, what: &str, check: impl FnMut(&Seen) -> bool) {
        let mut seen = self.seen.subscribe();
        if timeout(WAIT, seen.wait_for(check)).await.is_err() {
            panic!("never saw {what}");
        }
    }

    /// Sends an envelope on the open socket; answers its envelope_id.
    fn envelope(&self, kind: &str, payload: Value) -> String {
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
    fn message(&self, user: &str, text: &str, thread_ts: Option<&str>) -> String {
        let message = self.history_message(user, text, thread_ts);
        self.deliver(&message);
        message["ts"].as_str().unwrap().to_owned()
    }

    /// A message only in the DM's history, as one sent while the bot was disconnected.
    fn history_message(&self, user: &str, text: &str, thread_ts: Option<&str>) -> Value {
        let mut message =
            json!({ "type": "message", "user": user, "text": text, "ts": self.next_ts() });
        match thread_ts {
            Some(thread_ts) => message["thread_ts"] = json!(thread_ts),
            None => self
                .seen
                .send_modify(|seen| seen.history.push(message.clone())),
        }
        message
    }

    /// Sends `message` as a message.im event.
    fn deliver(&self, message: &Value) -> String {
        let mut event = message.clone();
        event["channel"] = json!(CHANNEL);
        event["channel_type"] = json!("im");
        self.envelope(
            "events_api",
            json!({ "type": "event_callback", "event": event }),
        )
    }

    /// `user` taps the button `index` of the posted message `post`.
    fn tap(&self, user: &str, post: &Value, index: usize) -> String {
        let button = &buttons(post)[index];
        self.envelope(
            "interactive",
            json!({
                "type": "block_actions",
                "user": { "id": user },
                "container": { "type": "message", "message_ts": post["ts"], "channel_id": CHANNEL },
                "channel": { "id": CHANNEL },
                "message": { "ts": post["ts"], "text": post["text"] },
                "actions": [{ "type": "button", "action_id": button["action_id"],
                              "value": button["value"], "text": button["text"] }],
            }),
        )
    }

    fn posts_in(&self, thread_ts: &str) -> Vec<Value> {
        let seen = self.seen.borrow();
        let posts = seen
            .posts
            .iter()
            .filter(|post| post["thread_ts"] == thread_ts);
        posts.cloned().collect()
    }

    /// Sends Matt's "status" and waits for its answer: everything sent before it is handled.
    async fn status(&self) -> String {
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

fn buttons(post: &Value) -> Vec<Value> {
    let blocks = post["blocks"].as_array().cloned().unwrap_or_default();
    let actions = blocks.iter().find(|block| block["type"] == "actions");
    actions.map_or_else(Vec::new, |block| {
        block["elements"].as_array().unwrap().clone()
    })
}

fn bearer(headers: &HeaderMap) -> &str {
    let value = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok());
    value
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("")
}

fn refused() -> Json<Value> {
    Json(json!({ "ok": false, "error": "invalid_auth" }))
}

async fn auth_test(headers: HeaderMap) -> Json<Value> {
    match bearer(&headers) {
        USER_TOKEN => {
            Json(json!({ "ok": true, "user_id": MATT, "url": "https://invented.slack.com/" }))
        }
        _ => refused(),
    }
}

async fn connections_open(State(stand_in): State<StandIn>, headers: HeaderMap) -> Json<Value> {
    match bearer(&headers) {
        APP_TOKEN => {
            Json(json!({ "ok": true, "url": format!("ws://{}/socket", stand_in.address) }))
        }
        _ => refused(),
    }
}

async fn conversations_open(headers: HeaderMap, Json(body): Json<Value>) -> Json<Value> {
    match bearer(&headers) {
        BOT_TOKEN if body["users"] == MATT => {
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
    stand_in.seen.send_modify(|seen| seen.updates.push(body));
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
    let seen = stand_in.seen.borrow();
    let mut messages = seen
        .history
        .iter()
        .filter(|message| message["ts"].as_str().unwrap() > oldest.as_str())
        .cloned()
        .collect::<Vec<_>>();
    messages.reverse();
    Json(json!({ "ok": true, "messages": messages, "has_more": false }))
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
                    stand_in.seen.send_modify(|seen| seen.acks.push(id));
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
struct Bot {
    folder: TempDir,
    host: Arc<Host>,
    slack: Arc<Slack>,
    slack_stand_in: StandIn,
}

impl Bot {
    async fn start(turn: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let cli = folder.path().join("cli");
        executable(&cli.join("claude"), &format!("{CLAUDE}\n{turn}\n"));
        let host = Arc::new(
            Host::start(HostOptions {
                data_dir: folder.path().join("data"),
                plugin_state_dir: None,
                max_root_runs: 5,
                codex_signed_in: Some(false),
                cli_dir: Some(cli),
            })
            .await,
        );
        let stand_in = StandIn::start(folder.path()).await;
        let config = SlackConfig {
            api_url: format!("http://{}/api/", stand_in.address),
            app_token: APP_TOKEN.to_owned(),
            bot_token: BOT_TOKEN.to_owned(),
            user_token: USER_TOKEN.to_owned(),
        };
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

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    async fn tasks(&self) -> ConversationPage {
        let request = Request::ListConversations(ListConversationsRequest {
            cursor: None,
            limit: 20,
        });
        let response = self.host.handler().handle(request, &|_| {}).await;
        response.unwrap().try_into().unwrap()
    }
}

fn executable(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// The stand-in's turn: it answers INVENTED-ANSWER.
const ANSWERS: &str = "assistant([{'type':'text','text':'INVENTED-ANSWER'}])\nresult()";
/// The stand-in's turn: it asks a question with two choices, records the answer, and finishes.
const ASKS: &str = "\
permission(rid='question-request',tool='AskUserQuestion',data={'questions':[{'question':'Which colour?','header':'Colour','multiSelect':False,'options':[{'label':'BLUE','description':'Blue'},{'label':'GREEN','description':'Green'}]}]})
record('question-response', receive())
assistant([{'type':'text','text':'INVENTED-DONE'}])
result()";

#[tokio::test]
async fn every_envelope_is_acknowledged_and_another_users_message_changes_nothing() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    let mut sent = vec![
        slack.deliver(&slack.history_message(SOMEONE_ELSE, "Invented stranger's task", None)),
        slack.envelope("slash_commands", json!({ "command": "/invented" })),
        slack.envelope(
            "interactive",
            json!({ "type": "block_actions", "user": { "id": SOMEONE_ELSE }, "actions": [] }),
        ),
    ];
    assert_eq!(slack.status().await, "No cloud tasks.");
    sent.push(slack.seen.borrow().acks.last().unwrap().clone());
    let acks = slack.seen.borrow().acks.clone();
    assert_eq!(acks, sent);
    assert!(bot.tasks().await.items.is_empty());
    assert_eq!(slack.seen.borrow().posts.len(), 1, "only the status list");
    assert!(slack.seen.borrow().updates.is_empty());
    bot.host.shutdown().await;
}

#[tokio::test]
async fn a_top_level_dm_starts_a_task_in_a_thread_and_a_reply_reaches_it() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "Invented task", None);
    slack
        .until("the answer", |seen| {
            seen.posts.iter().any(|post| {
                post["thread_ts"] == thread.as_str() && post["text"] == "Finished:\nINVENTED-ANSWER"
            })
        })
        .await;
    let tasks = bot.tasks().await.items;
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "Invented task");

    slack.message(MATT, "INVENTED-REPLY", Some(&thread));
    slack
        .until("the second answer", |seen| {
            let answers = seen
                .posts
                .iter()
                .filter(|post| post["text"] == "Finished:\nINVENTED-ANSWER");
            answers.count() == 2
        })
        .await;
    let prompts = fs::read_to_string(bot.path("cli/prompts")).unwrap();
    assert!(
        prompts.lines().last().unwrap().contains("INVENTED-REPLY"),
        "{prompts}"
    );
    assert_eq!(bot.tasks().await.items.len(), 1);
    let list = slack.status().await;
    let link = format!(
        "https://invented.slack.com/archives/{CHANNEL}/p{}",
        thread.replace('.', "")
    );
    assert_eq!(list, format!("• <{link}|Invented task>: Finished"));
    bot.host.shutdown().await;
}

#[tokio::test]
async fn progress_edits_one_message_and_only_the_result_posts_a_new_reply() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "Invented task", None);
    slack
        .until("the status line at Finished, and the answer", |seen| {
            seen.updates
                .last()
                .is_some_and(|update| update["text"] == "Finished")
                && seen
                    .posts
                    .iter()
                    .any(|post| post["text"] == "Finished:\nINVENTED-ANSWER")
        })
        .await;
    let posts = slack.posts_in(&thread);
    let texts = posts
        .iter()
        .map(|post| post["text"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(texts, ["Starting…", "Finished:\nINVENTED-ANSWER"]);
    let updates = slack.seen.borrow().updates.clone();
    assert!(
        updates.iter().all(|update| update["ts"] == posts[0]["ts"]),
        "{updates:?}"
    );
    bot.host.shutdown().await;
}

#[tokio::test]
async fn a_question_posts_buttons_a_tap_answers_it_and_a_second_tap_is_ignored() {
    let bot = Bot::start(ASKS).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "Invented question", None);
    slack
        .until("the question", |seen| {
            seen.posts.iter().any(|post| !buttons(post).is_empty())
        })
        .await;
    let question = slack
        .posts_in(&thread)
        .into_iter()
        .find(|post| !buttons(post).is_empty())
        .unwrap();
    assert_eq!(question["text"], "Colour: Which colour?");
    let labels = buttons(&question)
        .iter()
        .map(|button| button["text"]["text"].clone())
        .collect::<Vec<_>>();
    assert_eq!(labels, ["BLUE", "GREEN"]);

    slack.tap(MATT, &question, 0);
    slack
        .until("the result", |seen| {
            seen.posts
                .iter()
                .any(|post| post["text"] == "Finished:\nINVENTED-DONE")
        })
        .await;
    let answer = fs::read_to_string(bot.path("cli/question-response")).unwrap();
    let answer: Value = serde_json::from_str(&answer).unwrap();
    let answers = &answer["response"]["response"]["updatedInput"]["answers"];
    assert_eq!(answers, &json!({ "Which colour?": "BLUE" }));
    let answered = |seen: &Seen| {
        let edits = seen
            .updates
            .iter()
            .filter(|update| update["ts"] == question["ts"]);
        edits.cloned().collect::<Vec<_>>()
    };
    assert_eq!(
        answered(&slack.seen.borrow())[0]["text"],
        "Colour: Which colour?\nAnswered: BLUE"
    );

    slack.tap(MATT, &question, 1);
    slack.status().await;
    assert_eq!(
        answered(&slack.seen.borrow()).len(),
        1,
        "the second tap changed the question"
    );
    let posts = slack.posts_in(&thread);
    let texts = posts
        .iter()
        .map(|post| post["text"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        texts,
        [
            "Starting…",
            "Colour: Which colour?",
            "Finished:\nINVENTED-DONE"
        ]
    );
    bot.host.shutdown().await;
}

#[tokio::test]
async fn catch_up_handles_a_message_sent_while_disconnected_once() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    bot.slack.close().await;
    assert_eq!(slack.seen.borrow().sockets_closed, 1);
    let missed = slack.history_message(MATT, "Invented offline task", None);
    let thread = missed["ts"].as_str().unwrap().to_owned();

    bot.slack.reopen();
    slack
        .until("a second socket", |seen| seen.sockets_opened == 2)
        .await;
    // Slack may still send the event once a socket is open again.
    slack.deliver(&missed);
    slack.status().await;
    slack
        .until("the answer", |seen| {
            seen.posts.iter().any(|post| {
                post["thread_ts"] == thread.as_str() && post["text"] == "Finished:\nINVENTED-ANSWER"
            })
        })
        .await;
    let tasks = bot.tasks().await.items;
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "Invented offline task");
    let starts = slack
        .posts_in(&thread)
        .into_iter()
        .filter(|post| post["text"] == "Starting…");
    assert_eq!(starts.count(), 1);
    bot.host.shutdown().await;
}

/// A stand-in `pt-cloud` whose `replace` succeeds only once the bot's socket has closed.
const PT_CLOUD: &str = r#"#!/bin/sh
folder="$1"; shift
case "$1" in
replace)
    if [ -e "$folder/slack-closed" ]; then
        echo '{"sandbox_id": "successor-1", "url": "https://successor.test"}'
    else
        echo "pt-cloud: the old instance's Slack socket is still open" >&2
        exit 1
    fi ;;
*) exit 1 ;;
esac
"#;

#[tokio::test]
async fn the_socket_closes_before_the_instance_is_replaced() {
    let bot = Bot::start(ANSWERS).await;
    executable(&bot.path("pt-cloud"), PT_CLOUD);
    let upkeep = Upkeep {
        program: bot.path("pt-cloud").into(),
        args: vec![bot.folder.path().into()],
        forge_key: None,
        sandbox_id: "sandbox-old".to_owned(),
        image: None,
        sandbox: Vec::new(),
        replace_at: SystemTime::now(),
        every: Duration::from_secs(3600),
        slack: Some(Arc::clone(&bot.slack)),
    };
    let replaced = upkeep.replace(&bot.host, "example/server:2").await.unwrap();
    assert_eq!(replaced.successor.sandbox_id, "successor-1");
    assert_eq!(bot.slack_stand_in.seen.borrow().sockets_closed, 1);
    drop(replaced);
    bot.host.shutdown().await;
}
