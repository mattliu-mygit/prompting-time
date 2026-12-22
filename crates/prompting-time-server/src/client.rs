use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::FutureExt;
use prompting_time_api::{
    CLOSE_UPDATE, ClientFrame, CommandError, Host, HostEvent, PROTOCOL_VERSION, Response,
    ServerFrame, UPDATE_CLOUD, update_reason,
};
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;

const PING_INTERVAL: Duration = Duration::from_secs(10);
/// How long the socket may go without a pong, or before the client's `Hello`, before it closes.
const PONG_TIMEOUT: Duration = Duration::from_secs(30);

/// Serves one connected client until either side closes the socket: answers its `Hello`, runs each
/// `Call` at once and replies with its id, and forwards the host's changes and each call's
/// progress.
pub async fn serve(mut socket: WebSocket, host: Arc<Host>) {
    let hello = tokio::time::timeout(PONG_TIMEOUT, async {
        loop {
            match socket.recv().await {
                Some(Ok(Message::Text(text))) => return serde_json::from_str(&text).ok(),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                _ => return None,
            }
        }
    })
    .await;
    if !matches!(hello, Ok(Some(ClientFrame::Hello { protocol_version })) if protocol_version == PROTOCOL_VERSION)
    {
        return close_for_update(socket).await;
    }
    let mut events = host.subscribe();
    if send(&mut socket, &ServerFrame::Welcome).await.is_err() {
        return;
    }
    let (frames, mut outgoing) = mpsc::unbounded_channel();
    let mut pings = tokio::time::interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    let mut last_pong = Instant::now();
    let mut forwarding_events = true;
    loop {
        tokio::select! {
            message = socket.recv() => match message {
                Some(Ok(Message::Text(text))) => match serde_json::from_str(&text) {
                    Ok(ClientFrame::Call { id, request }) => {
                        let host = Arc::clone(&host);
                        let frames = frames.clone();
                        // A call whose client has gone still finishes; only its reply is lost.
                        tokio::spawn(async move {
                            let progress = |line| {
                                let _ = frames.send(ServerFrame::Progress { id, line });
                            };
                            let result = answered(host.handler().handle(request, &progress)).await;
                            let _ = frames.send(ServerFrame::Reply { id, result });
                        });
                    }
                    Ok(ClientFrame::Hello { .. }) => {}
                    Err(_) => {
                        let frame: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
                        let Some(id) = frame["id"].as_u64().filter(|_| frame["frame"] == "call") else {
                            return close_for_update(socket).await;
                        };
                        let result = Err(unsupported(frame["request"]["command"].as_str()));
                        let _ = frames.send(ServerFrame::Reply { id, result });
                    }
                },
                Some(Ok(Message::Pong(_))) => last_pong = Instant::now(),
                Some(Ok(Message::Ping(_) | Message::Binary(_))) => {}
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
            },
            Some(frame) = outgoing.recv() => {
                if send(&mut socket, &frame).await.is_err() {
                    return;
                }
            }
            event = events.recv(), if forwarding_events => {
                let event = match event {
                    Ok(event) => event,
                    Err(broadcast::error::RecvError::Lagged(_)) => HostEvent::Lagged,
                    Err(broadcast::error::RecvError::Closed) => {
                        forwarding_events = false;
                        continue;
                    }
                };
                if send(&mut socket, &ServerFrame::Event(event)).await.is_err() {
                    return;
                }
            }
            _ = pings.tick() => {
                if last_pong.elapsed() > PONG_TIMEOUT {
                    let _ = socket.send(Message::Close(None)).await;
                    return;
                }
                if socket.send(Message::Ping(Default::default())).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// What `call` answers. One that panics answers that its outcome is unknown, as a lost connection
/// does, since it may have changed something first; else its caller would wait for a reply on a
/// connection that stays up.
async fn answered(
    call: impl Future<Output = Result<Response, CommandError>>,
) -> Result<Response, CommandError> {
    AssertUnwindSafe(call).catch_unwind().await.unwrap_or_else(|_| {
        Err(CommandError {
            code: "outcome-unknown".into(),
            message: "The cloud instance failed while it ran this, so Prompting Time can't tell whether this happened.".to_owned(),
            action: None,
        })
    })
}

/// The answer to a call this server can't read: within one protocol version, a later build's, such
/// as a request this one predates.
fn unsupported(command: Option<&str>) -> CommandError {
    CommandError {
        code: "unsupported-request".into(),
        message: format!(
            "The cloud instance runs an older version that can't read this {}request: {UPDATE_CLOUD}.",
            command
                .map(|command| format!("{command} "))
                .unwrap_or_default()
        ),
        action: None,
    }
}

async fn send(socket: &mut WebSocket, frame: &ServerFrame) -> Result<(), axum::Error> {
    let text = serde_json::to_string(frame).expect("frames encode as JSON");
    socket.send(Message::Text(text.into())).await
}

async fn close_for_update(mut socket: WebSocket) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code: CLOSE_UPDATE,
            reason: update_reason().into(),
        })))
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_call_that_panics_is_answered_with_an_unknown_outcome() {
        let call = async { panic!("an invented failure") };
        assert_eq!(answered(call).await.unwrap_err().code, "outcome-unknown");
    }
}
