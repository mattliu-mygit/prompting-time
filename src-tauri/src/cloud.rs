//! The Mac app's connection to the cloud instance. One task owns the WebSocket: it sends each call
//! with the next id, hands each reply back by its id, and passes the instance's changes to the
//! shell, which numbers them with the Mac's own.

use std::collections::HashMap;
use std::future::Future;
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use prompting_time_api::{
    ClientFrame, CommandError, HostEvent, PROTOCOL_VERSION, Request, Response, ServerFrame,
};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const PING_INTERVAL: Duration = Duration::from_secs(10);
/// How long the socket may go without a pong before the connection counts as lost.
const PONG_TIMEOUT: Duration = Duration::from_secs(30);
/// How long finding the instance, connecting and its Welcome may take together.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const FIRST_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// The close code of a server that speaks another protocol version.
const CLOSE_UPDATE: u16 = 4000;
const KEYCHAIN_SERVICE: &str = "prompting-time.cloud";
const KEYCHAIN_ACCOUNT: &str = "bearer-token";
/// A Keychain that asks the user something waits for them; this only stops a hang.
const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(120);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type Reply = oneshot::Sender<Result<Response, CommandError>>;

/// Where the cloud instance's WebSocket is, and the bearer token it wants.
pub struct CloudTarget {
    pub url: String,
    pub token: String,
}

struct Call {
    request: Request,
    reply: Reply,
    progress: mpsc::UnboundedSender<String>,
}

pub struct CloudConnection {
    calls: mpsc::Sender<Call>,
    connected: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

impl CloudConnection {
    /// Starts the task that connects to what `find` returns and keeps reconnecting, after 1 s,
    /// 2 s … up to 60 s, calling `find` again each time. The receiver gets the cloud instance's
    /// changes, and `Lagged` whenever the connection is made or lost, since changes in between are
    /// missed.
    pub fn start<F, Fut>(find: F) -> (Self, mpsc::UnboundedReceiver<HostEvent>)
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<CloudTarget, String>> + Send + 'static,
    {
        let (calls, received) = mpsc::channel(64);
        let (events, changes) = mpsc::unbounded_channel();
        let connected = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn(run(find, received, events, Arc::clone(&connected)));
        (
            Self {
                calls,
                connected,
                task,
            },
            changes,
        )
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    /// Runs `request` on the cloud instance, passing `progress` each line a plugin action reports.
    /// A call made while disconnected fails at once with "cloud-unreachable"; one sent before the
    /// connection was lost fails with "outcome-unknown", since it may have run.
    pub async fn call(
        &self,
        request: Request,
        progress: &(dyn Fn(String) + Sync),
    ) -> Result<Response, CommandError> {
        let (reply, mut answer) = oneshot::channel();
        let (lines, mut reported) = mpsc::unbounded_channel();
        self.calls
            .send(Call {
                request,
                reply,
                progress: lines,
            })
            .await
            .map_err(|_| cloud_unreachable("Prompting Time stopped its cloud connection."))?;
        loop {
            tokio::select! {
                biased;
                Some(line) = reported.recv() => progress(line),
                result = &mut answer => {
                    return result.unwrap_or_else(|_| {
                        Err(cloud_unreachable("Prompting Time stopped its cloud connection."))
                    });
                }
            }
        }
    }
}

impl Drop for CloudConnection {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run<F, Fut>(
    find: F,
    mut calls: mpsc::Receiver<Call>,
    events: mpsc::UnboundedSender<HostEvent>,
    connected: Arc<AtomicBool>,
) where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<CloudTarget, String>>,
{
    let mut backoff = FIRST_BACKOFF;
    loop {
        let error = match tokio::time::timeout(CONNECT_TIMEOUT, connect(&find)).await {
            Ok(Ok(socket)) => {
                backoff = FIRST_BACKOFF;
                connected.store(true, Ordering::Release);
                let _ = events.send(HostEvent::Lagged);
                let lost = serve(socket, &mut calls, &events).await;
                connected.store(false, Ordering::Release);
                let _ = events.send(HostEvent::Lagged);
                match lost {
                    Some(error) => error,
                    None => return,
                }
            }
            Ok(Err(error)) => error,
            Err(_) => cloud_unreachable("The cloud instance didn't answer within 10 seconds."),
        };
        // Until the next attempt, each call fails at once with why the last one failed.
        let retry = tokio::time::sleep(backoff);
        tokio::pin!(retry);
        loop {
            tokio::select! {
                () = &mut retry => break,
                call = calls.recv() => match call {
                    Some(call) => {
                        let _ = call.reply.send(Err(error.clone()));
                    }
                    None => return,
                },
            }
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

/// A socket past the server's Welcome.
async fn connect<F, Fut>(find: &F) -> Result<Socket, CommandError>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<CloudTarget, String>>,
{
    let target = find().await.map_err(cloud_unreachable)?;
    let mut request = target.url.as_str().into_client_request().map_err(|_| {
        cloud_unreachable(format!(
            "The cloud instance's URL, {}, isn't a WebSocket URL.",
            target.url
        ))
    })?;
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", target.token)
            .parse()
            .map_err(|_| cloud_unreachable("The cloud bearer token isn't a header value."))?,
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .map_err(|error| match error {
            tungstenite::Error::Http(response) if response.status() == 401 => cloud_unreachable(
                format!("The cloud instance refused the bearer token in the Keychain item {KEYCHAIN_SERVICE}."),
            ),
            tungstenite::Error::Http(response) if response.status() == 429 => cloud_unreachable(
                "The cloud instance refuses this Mac for a minute after five wrong bearer tokens.",
            ),
            error => cloud_unreachable(format!("Prompting Time can't reach the cloud instance: {error}.")),
        })?;
    send(
        &mut socket,
        &ClientFrame::Hello {
            protocol_version: PROTOCOL_VERSION,
        },
    )
    .await?;
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(text))) => {
                return match serde_json::from_str(&text) {
                    Ok(ServerFrame::Welcome) => Ok(socket),
                    _ => Err(cloud_unreachable(
                        "The cloud instance answered with something other than Welcome.",
                    )),
                };
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(Message::Close(Some(frame)))) if u16::from(frame.code) == CLOSE_UPDATE => {
                return Err(cloud_unreachable(
                    "The cloud instance runs another version: update Prompting Time.",
                ));
            }
            _ => {
                return Err(cloud_unreachable(
                    "The cloud instance closed the connection.",
                ));
            }
        }
    }
}

/// Runs the calls over `socket` until it fails, then fails the calls waiting on it. Returns why it
/// failed, or None once the shell has dropped its connection.
async fn serve(
    mut socket: Socket,
    calls: &mut mpsc::Receiver<Call>,
    events: &mpsc::UnboundedSender<HostEvent>,
) -> Option<CommandError> {
    let mut waiting: HashMap<u64, (Reply, mpsc::UnboundedSender<String>)> = HashMap::new();
    let mut next_id = 0;
    let mut pings = tokio::time::interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    let mut last_pong = Instant::now();
    let error = loop {
        tokio::select! {
            call = calls.recv() => {
                let Call { request, reply, progress } = call?;
                next_id += 1;
                // A frame that wasn't sent whole never runs.
                if let Err(error) = send(&mut socket, &ClientFrame::Call { id: next_id, request }).await {
                    let _ = reply.send(Err(error.clone()));
                    break error;
                }
                waiting.insert(next_id, (reply, progress));
            }
            message = socket.next() => match message {
                Some(Ok(Message::Text(text))) => match serde_json::from_str(&text) {
                    Ok(ServerFrame::Reply { id, result }) => {
                        if let Some((reply, _)) = waiting.remove(&id) {
                            let _ = reply.send(result);
                        }
                    }
                    Ok(ServerFrame::Progress { id, line }) => {
                        if let Some((_, progress)) = waiting.get(&id) {
                            let _ = progress.send(line);
                        }
                    }
                    Ok(ServerFrame::Event(event)) => {
                        let _ = events.send(event);
                    }
                    Ok(ServerFrame::Welcome) => {}
                    Err(_) => break cloud_unreachable("The cloud instance sent a frame Prompting Time can't read: update Prompting Time."),
                },
                Some(Ok(Message::Pong(_))) => last_pong = Instant::now(),
                Some(Ok(Message::Ping(_) | Message::Binary(_) | Message::Frame(_))) => {}
                Some(Ok(Message::Close(_)) | Err(_)) | None => {
                    break cloud_unreachable("The cloud instance closed the connection.");
                }
            },
            _ = pings.tick() => {
                if last_pong.elapsed() > PONG_TIMEOUT {
                    break cloud_unreachable("The cloud instance stopped answering.");
                }
                if socket.send(Message::Ping(Default::default())).await.is_err() {
                    break cloud_unreachable("The cloud instance closed the connection.");
                }
            }
        }
    };
    for (reply, _) in waiting.into_values() {
        let _ = reply.send(Err(CommandError {
            code: "outcome-unknown".into(),
            message: "The connection to the cloud instance was lost before it answered, so Prompting Time can't tell whether this happened.".to_owned(),
            action: None,
        }));
    }
    Some(error)
}

async fn send(socket: &mut Socket, frame: &ClientFrame) -> Result<(), CommandError> {
    let text = serde_json::to_string(frame).expect("frames encode as JSON");
    socket
        .send(Message::text(text))
        .await
        .map_err(|_| cloud_unreachable("The cloud instance closed the connection."))
}

pub fn cloud_unreachable(message: impl Into<String>) -> CommandError {
    CommandError {
        code: "cloud-unreachable".into(),
        message: message.into(),
        action: None,
    }
}

/// The bearer token: `PT_BEARER_TOKEN` when set, for development, else the Keychain item
/// prompting-time.cloud / bearer-token.
pub async fn bearer_token() -> Result<String, String> {
    if let Some(token) = std::env::var("PT_BEARER_TOKEN")
        .ok()
        .filter(|token| !token.is_empty())
    {
        return Ok(token);
    }
    let mut command = std::process::Command::new("/usr/bin/security");
    command
        .args([
            "find-generic-password",
            "-s",
            KEYCHAIN_SERVICE,
            "-a",
            KEYCHAIN_ACCOUNT,
            "-w",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    // `security` reads from the terminal when it has one, so it runs in a session of its own and
    // never waits there.
    // SAFETY: setsid is async-signal-safe, and the closure touches nothing else.
    unsafe {
        command.pre_exec(|| rustix::process::setsid().map(drop).map_err(Into::into));
    }
    let output = tokio::time::timeout(
        KEYCHAIN_TIMEOUT,
        tokio::process::Command::from(command)
            .kill_on_drop(true)
            .output(),
    )
    .await;
    let missing = || {
        format!(
            "No cloud bearer token: store one in the Keychain as {KEYCHAIN_SERVICE} / {KEYCHAIN_ACCOUNT}, or set PT_BEARER_TOKEN."
        )
    };
    let output = output.map_err(|_| missing())?.map_err(|_| missing())?;
    let token = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if output.status.success() && !token.is_empty() {
        Ok(token)
    } else {
        Err(missing())
    }
}
