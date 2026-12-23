//! Socket Mode: the bot's WebSocket to Slack, from apps.connections.open, on which Matt's messages,
//! button taps and submitted forms arrive as envelopes. Each envelope is acknowledged by its
//! envelope_id as it arrives, before the bot handles it; Slack sends again one it hears nothing
//! back about. A form's acknowledgement carries what's missing from it (`form::errors`).

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::api::Api;
use super::form;

const PING_INTERVAL: Duration = Duration::from_secs(30);
/// How long the socket may stay silent, pings unanswered, before the bot opens another.
const SILENCE_LIMIT: Duration = Duration::from_secs(90);
/// How long closing waits for Slack to answer the close.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// How long the socket's WebSocket upgrade may take, as the Mac's to the cloud instance.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BACKOFF: Duration = Duration::from_secs(60);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// What the socket hands the bot, in order.
pub(super) enum Incoming {
    /// A socket opened: whom it's for. Envelopes from it follow.
    Connected(Session),
    /// An `events_api` envelope's payload.
    Event(Value),
    /// An `interactive` envelope's payload, such as a button tap.
    Interaction(Value),
    /// Answered once the bot has handled everything before it.
    Flush(oneshot::Sender<()>),
}

/// Whom the bot answers, checked each time it connects.
pub(super) struct Session {
    /// Matt's user ID, `SlackConfig::user_id`: the only person the bot listens to.
    pub matt: String,
    /// The bot's DM with Matt.
    pub channel: String,
    /// The workspace's address, for links to threads.
    pub workspace: String,
}

/// Keeps a socket open while `open` is true, reconnecting after a failure with a growing wait;
/// `connected` is true from each attempt until its socket has closed. Ends once the bot has.
pub(super) async fn run(
    api: Api,
    matt: String,
    mut open: watch::Receiver<bool>,
    connected: watch::Sender<bool>,
    incoming: mpsc::UnboundedSender<Incoming>,
) {
    let mut backoff = Duration::from_secs(1);
    while !incoming.is_closed() {
        if open.wait_for(|open| *open).await.is_err() {
            return;
        }
        connected.send_replace(true);
        let attempt = tokio::select! {
            attempt = connect(&api, &matt) => attempt,
            // Closing doesn't wait for a connect under way, which can take a minute or more.
            _ = async { open.wait_for(|open| !*open).await.map(drop) } => {
                connected.send_replace(false);
                continue;
            }
        };
        let served = match attempt {
            Ok((session, socket)) => {
                backoff = Duration::from_secs(1);
                match incoming.send(Incoming::Connected(session)) {
                    Ok(()) => serve(socket, &mut open, &incoming).await,
                    Err(_) => Ok(()),
                }
            }
            Err(error) => Err(error),
        };
        connected.send_replace(false);
        if let Err(error) = served {
            eprintln!(
                "prompting-time-server: Slack: {error}; reconnecting in {} s",
                backoff.as_secs()
            );
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(MAX_BACKOFF);
        }
    }
}

async fn connect(api: &Api, matt: &str) -> Result<(Session, Socket), String> {
    let workspace = api.workspace().await?;
    let channel = api.open_dm(matt).await?;
    let url = api.open_socket().await?;
    let (socket, _) = timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async(url.as_str()),
    )
    .await
    .map_err(|_| "the Socket Mode socket didn't open within 10 s".to_owned())?
    .map_err(|error| format!("can't open the Socket Mode socket: {error}"))?;
    let session = Session {
        matt: matt.to_owned(),
        channel,
        workspace,
    };
    Ok((session, socket))
}

/// Acknowledges and hands on each envelope until the socket closes or fails, Slack asks for a new
/// one, or `open` turns false, which closes it. Ok when it should reconnect at once.
async fn serve(
    mut socket: Socket,
    open: &mut watch::Receiver<bool>,
    incoming: &mpsc::UnboundedSender<Incoming>,
) -> Result<(), String> {
    let failed = |error| format!("the Socket Mode socket failed: {error}");
    let mut pings = tokio::time::interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            _ = async { open.wait_for(|open| !*open).await.map(drop) } => {
                let _ = socket.close(None).await;
                let _ = timeout(CLOSE_WAIT, async { while socket.next().await.is_some() {} }).await;
                return Ok(());
            }
            message = socket.next() => {
                heard = Instant::now();
                let text = match message {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Close(_))) | None => return Err("Slack closed the socket".to_owned()),
                    Some(Ok(_)) => continue,
                    Some(Err(error)) => return Err(failed(error)),
                };
                let Ok(envelope) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                let payload = envelope["payload"].clone();
                // A form with a question unanswered stays open, showing what's missing, and goes
                // no further.
                let errors = (envelope["type"] == "interactive")
                    .then(|| form::errors(&payload))
                    .flatten();
                if let Some(id) = envelope["envelope_id"].as_str() {
                    let mut ack = json!({ "envelope_id": id });
                    if let Some(errors) = &errors {
                        ack["payload"] = errors.clone();
                    }
                    socket.send(Message::text(ack.to_string())).await.map_err(failed)?;
                }
                if errors.is_some() {
                    continue;
                }
                let handed = match envelope["type"].as_str() {
                    Some("events_api") => incoming.send(Incoming::Event(payload)),
                    Some("interactive") => incoming.send(Incoming::Interaction(payload)),
                    // Slack is about to close this socket, such as to move it to another server.
                    Some("disconnect") => return Ok(()),
                    _ => Ok(()),
                };
                if handed.is_err() {
                    return Ok(());
                }
            }
            _ = pings.tick() => {
                if heard.elapsed() > SILENCE_LIMIT {
                    return Err("the Socket Mode socket went silent".to_owned());
                }
                socket.send(Message::Ping(Default::default())).await.map_err(failed)?;
            }
        }
    }
}
