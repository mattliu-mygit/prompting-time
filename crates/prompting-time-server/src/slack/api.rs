//! The Slack Web API methods the bot calls, over reqwest.

use std::collections::HashSet;
use std::time::Duration;

use reqwest::{Client, RequestBuilder, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::SlackConfig;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How many messages conversations.history returns a page.
const HISTORY_PAGE: &str = "200";
/// The most pages one catch-up reads: 10,000 messages, more than Matt sends while the bot is away.
const MAX_HISTORY_PAGES: usize = 50;

#[derive(Clone)]
pub(super) struct Api {
    http: Client,
    base: Url,
    app_token: String,
    bot_token: String,
    user_token: String,
}

/// Whom a token signs in as, from auth.test.
#[derive(Deserialize)]
pub(super) struct Identity {
    pub user_id: String,
    /// The workspace's address, such as `https://invented.slack.com/`.
    pub url: String,
}

/// A message in the DM, from a `message` event or conversations.history.
#[derive(Clone, Debug, Deserialize)]
pub(super) struct Message {
    pub user: Option<String>,
    #[serde(default)]
    pub text: String,
    pub ts: String,
    pub thread_ts: Option<String>,
    /// Set on edits, deletions, joins and other messages that aren't someone writing, and on a
    /// thread reply also sent to the DM (`thread_broadcast`).
    pub subtype: Option<String>,
}

impl Api {
    pub fn new(config: &SlackConfig) -> Result<Self, String> {
        let mut base = config.api_url.clone();
        if !base.ends_with('/') {
            base.push('/');
        }
        Ok(Self {
            http: Client::builder()
                .timeout(REQUEST_TIMEOUT)
                .build()
                .map_err(|error| format!("can't set up Slack's Web API: {error}"))?,
            base: Url::parse(&base)
                .map_err(|error| format!("Slack's Web API address {base} is invalid: {error}"))?,
            app_token: config.app_token.clone(),
            bot_token: config.bot_token.clone(),
            user_token: config.user_token.clone(),
        })
    }

    /// Whom the user token signs in as: Matt.
    pub async fn identify_user(&self) -> Result<Identity, String> {
        self.send("auth.test", self.post("auth.test", &self.user_token))
            .await
    }

    /// A Socket Mode WebSocket address, for the app token.
    pub async fn open_socket(&self) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Opened {
            url: String,
        }
        let opened: Opened = self
            .send(
                "apps.connections.open",
                self.post("apps.connections.open", &self.app_token),
            )
            .await?;
        Ok(opened.url)
    }

    /// The bot's DM with `user`.
    pub async fn open_dm(&self, user: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Opened {
            channel: Channel,
        }
        #[derive(Deserialize)]
        struct Channel {
            id: String,
        }
        let request = self
            .post("conversations.open", &self.bot_token)
            .json(&json!({ "users": user }));
        let opened: Opened = self.send("conversations.open", request).await?;
        Ok(opened.channel.id)
    }

    /// Posts `text` in `channel`, in `thread_ts`'s thread when given, with Block Kit `blocks`
    /// when given (`text` is then what a notification shows); answers the message's ts.
    pub async fn post_message(
        &self,
        channel: &str,
        thread_ts: Option<&str>,
        text: &str,
        blocks: Option<Value>,
    ) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Posted {
            ts: String,
        }
        let mut body = json!({ "channel": channel, "text": text });
        if let Some(thread_ts) = thread_ts {
            body["thread_ts"] = json!(thread_ts);
        }
        if let Some(blocks) = blocks {
            body["blocks"] = blocks;
        }
        let request = self.post("chat.postMessage", &self.bot_token).json(&body);
        let posted: Posted = self.send("chat.postMessage", request).await?;
        Ok(posted.ts)
    }

    /// Replaces the message `ts` with `text` and no buttons. An edit notifies no one.
    pub async fn update_message(&self, channel: &str, ts: &str, text: &str) -> Result<(), String> {
        let request = self
            .post("chat.update", &self.bot_token)
            .json(&json!({ "channel": channel, "ts": ts, "text": text, "blocks": [] }));
        self.send::<Value>("chat.update", request).await?;
        Ok(())
    }

    /// Opens the modal `view` for the tap `trigger_id` came with, which Slack takes for 3 s.
    pub async fn open_view(&self, trigger_id: &str, view: &Value) -> Result<(), String> {
        let request = self
            .post("views.open", &self.bot_token)
            .json(&json!({ "trigger_id": trigger_id, "view": view }));
        self.send::<Value>("views.open", request).await?;
        Ok(())
    }

    /// Deletes Matt's own message `ts` with his user token, since the bot can delete only its own.
    pub async fn delete_matts_message(&self, channel: &str, ts: &str) -> Result<(), String> {
        let request = self
            .post("chat.delete", &self.user_token)
            .json(&json!({ "channel": channel, "ts": ts }));
        self.send::<Value>("chat.delete", request).await?;
        Ok(())
    }

    /// The first message of the thread `thread_ts` in `channel`, if Slack still has it.
    pub async fn thread_root(
        &self,
        channel: &str,
        thread_ts: &str,
    ) -> Result<Option<Message>, String> {
        #[derive(Deserialize)]
        struct Page {
            messages: Vec<Message>,
        }
        let mut url = self.method("conversations.replies");
        url.query_pairs_mut()
            .append_pair("channel", channel)
            .append_pair("ts", thread_ts)
            .append_pair("limit", "1");
        let page: Page = self
            .send(
                "conversations.replies",
                self.http.get(url).bearer_auth(&self.bot_token),
            )
            .await?;
        Ok(page.messages.into_iter().next())
    }

    /// The replies in the thread `thread_ts` of `channel` after `oldest`, and its first message:
    /// one page of `HISTORY_PAGE`, which a catch-up of one thread doesn't outgrow. A message it
    /// can't read is skipped.
    pub async fn replies(
        &self,
        channel: &str,
        thread_ts: &str,
        oldest: &str,
    ) -> Result<Vec<Message>, String> {
        #[derive(Deserialize)]
        struct Page {
            messages: Vec<Value>,
        }
        let mut url = self.method("conversations.replies");
        url.query_pairs_mut()
            .append_pair("channel", channel)
            .append_pair("ts", thread_ts)
            .append_pair("oldest", oldest)
            .append_pair("limit", HISTORY_PAGE);
        let page: Page = self
            .send(
                "conversations.replies",
                self.http.get(url).bearer_auth(&self.bot_token),
            )
            .await?;
        Ok(readable(page.messages))
    }

    /// The messages in `channel` after `oldest`, oldest first. conversations.history lists a
    /// thread's first message, not its replies. A message it can't read is skipped, and a page
    /// naming a cursor already read, or more than `MAX_HISTORY_PAGES`, ends the reading: one bad
    /// answer from Slack loses what it holds, not the whole catch-up.
    pub async fn history(&self, channel: &str, oldest: &str) -> Result<Vec<Message>, String> {
        #[derive(Deserialize)]
        struct Page {
            messages: Vec<Value>,
            response_metadata: Option<Metadata>,
        }
        #[derive(Deserialize)]
        struct Metadata {
            next_cursor: Option<String>,
        }
        let mut messages: Vec<Message> = Vec::new();
        let mut cursor = String::new();
        let mut cursors = HashSet::new();
        for read in 1.. {
            let mut url = self.method("conversations.history");
            url.query_pairs_mut()
                .append_pair("channel", channel)
                .append_pair("oldest", oldest)
                .append_pair("limit", HISTORY_PAGE);
            if !cursor.is_empty() {
                url.query_pairs_mut().append_pair("cursor", &cursor);
            }
            let page: Page = self
                .send(
                    "conversations.history",
                    self.http.get(url).bearer_auth(&self.bot_token),
                )
                .await?;
            messages.extend(readable(page.messages));
            match page
                .response_metadata
                .and_then(|metadata| metadata.next_cursor)
            {
                Some(next) if !next.is_empty() => {
                    if read == MAX_HISTORY_PAGES || !cursors.insert(next.clone()) {
                        eprintln!(
                            "prompting-time-server: Slack: stopped reading the DM's history after {read} pages"
                        );
                        break;
                    }
                    cursor = next;
                }
                _ => break,
            }
        }
        messages.sort_by_key(|message| super::threads::ts_order(&message.ts));
        Ok(messages)
    }

    fn method(&self, method: &str) -> Url {
        self.base
            .join(method)
            .expect("a Slack method's name joins onto the base address")
    }

    fn post(&self, method: &str, token: &str) -> RequestBuilder {
        self.http.post(self.method(method)).bearer_auth(token)
    }

    /// Sends `request` and reads Slack's answer; a failure says what Slack said.
    async fn send<T: DeserializeOwned>(
        &self,
        method: &str,
        request: RequestBuilder,
    ) -> Result<T, String> {
        let answer: Value = request
            .send()
            .await
            .map_err(|error| format!("{method} got no answer: {error}"))?
            .json()
            .await
            .map_err(|error| format!("{method} answered with something unreadable: {error}"))?;
        if answer["ok"] != true {
            let reason = answer["error"].as_str().unwrap_or("it gave no reason");
            return Err(format!("{method} failed: {reason}"));
        }
        serde_json::from_value(answer)
            .map_err(|error| format!("{method} answered with something unreadable: {error}"))
    }
}

/// The messages of `page` that read as messages; each other is skipped, with a log line.
fn readable(page: Vec<Value>) -> Vec<Message> {
    page.into_iter()
        .filter_map(|message| {
            serde_json::from_value(message)
                .map_err(|error| {
                    eprintln!(
                        "prompting-time-server: Slack: skipped a message in the DM it can't read: {error}"
                    );
                })
                .ok()
        })
        .collect()
}
