mod support;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use prompting_time_api::{
    CLOSE_UPDATE, ClientFrame, ConversationPage, ConversationSummary, ConversationWorkspaceRequest,
    CreateConversationRequest, Host, HostEvent, HostOptions, InstallPluginRequest,
    ListConversationsRequest, LoadTimelineRequest, MessageRole, PROTOCOL_VERSION,
    PluginActionRequest, PluginActionResult, PluginSource, ProviderId, Request, Response,
    RoutingProfile, ServerFrame, StartupDiagnostic, SubmitMessageRequest, TimelinePage,
    UPDATE_CLOUD,
};
use serde_json::json;
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use support::executable;

const STAND_IN: &str = include_str!("../../prompting-time-core/tests/fixtures/claude_stand_in.py");
const TOKEN: &str = "invented-bearer-token";
const WAIT: Duration = Duration::from_secs(20);

/// A server on 127.0.0.1 around a host with a temporary data folder, a stand-in `claude` that
/// answers INVENTED-ANSWER, no `codex` or `devin`, and plugins under the same folder.
struct Server {
    folder: TempDir,
    address: String,
    host: Arc<Host>,
}

impl Server {
    async fn start() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let cli = folder.path().join("cli");
        fs::create_dir(&cli).unwrap();
        executable(
            &cli.join("claude"),
            &format!(
                "{STAND_IN}\nassistant([{{'type':'text','text':'INVENTED-ANSWER'}}])\nresult()\n"
            ),
        );
        let host = Arc::new(
            Host::start(HostOptions {
                data_dir: folder.path().join("data"),
                plugin_state_dir: Some(folder.path().join("state")),
                plugin_cache_dir: Some(folder.path().join("cache")),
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
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        tokio::spawn(prompting_time_server::serve(
            listener,
            Arc::clone(&host),
            TOKEN.to_owned(),
            Some(folder.path().join("data")),
            std::future::pending(),
        ));
        Self {
            folder,
            address,
            host,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    async fn connect(&self, token: Option<&str>) -> Result<Client, tungstenite::Error> {
        let mut request = format!("ws://{}/ws", self.address)
            .into_client_request()
            .unwrap();
        if let Some(token) = token {
            request
                .headers_mut()
                .insert("authorization", format!("Bearer {token}").parse().unwrap());
        }
        let (socket, _) = tokio_tungstenite::connect_async(request).await?;
        Ok(Client {
            socket,
            next_id: 0,
            seen: Vec::new(),
        })
    }

    /// A client past its `Hello`.
    async fn client(&self) -> Client {
        let mut client = self.connect(Some(TOKEN)).await.unwrap();
        client
            .send(&ClientFrame::Hello {
                protocol_version: PROTOCOL_VERSION,
            })
            .await;
        assert!(matches!(client.frame().await, ServerFrame::Welcome));
        client
    }
}

struct Client {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    /// The frames `call` read while it waited for its reply.
    seen: Vec<ServerFrame>,
}

impl Client {
    async fn send(&mut self, frame: &ClientFrame) {
        let text = serde_json::to_string(frame).unwrap();
        self.socket.send(Message::text(text)).await.unwrap();
    }

    async fn message(&mut self) -> Message {
        loop {
            match timeout(WAIT, self.socket.next()).await.unwrap() {
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(message) => return message.unwrap(),
                None => panic!("the server closed the socket"),
            }
        }
    }

    async fn frame(&mut self) -> ServerFrame {
        match self.message().await {
            Message::Text(text) => serde_json::from_str(&text).unwrap(),
            other => panic!("not a frame: {other:?}"),
        }
    }

    /// Sends `request` and returns its call's id.
    async fn start(&mut self, request: Request) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&ClientFrame::Call { id, request }).await;
        id
    }

    /// `request`'s response, keeping the other frames that arrive first in `seen`.
    async fn call(&mut self, request: Request) -> Response {
        let id = self.start(request).await;
        loop {
            match self.frame().await {
                ServerFrame::Reply {
                    id: replied,
                    result,
                } if replied == id => {
                    return result.unwrap();
                }
                frame => self.seen.push(frame),
            }
        }
    }
}

fn status(error: tungstenite::Error) -> u16 {
    match error {
        tungstenite::Error::Http(response) => response.status().as_u16(),
        other => panic!("not an HTTP refusal: {other:?}"),
    }
}

#[tokio::test]
async fn a_missing_or_wrong_token_is_refused_and_the_right_one_gets_in_after_five_failures() {
    let server = Server::start().await;
    let health = http_get(&server.address, "/health").await;
    assert!(health.starts_with("HTTP/1.1 200"), "{health}");

    assert_eq!(status(server.connect(None).await.err().unwrap()), 401);
    for _ in 0..4 {
        let refused = server.connect(Some("invented-wrong-token")).await;
        assert_eq!(status(refused.err().unwrap()), 401);
    }
    let limited = server.connect(Some("invented-wrong-token")).await;
    assert_eq!(status(limited.err().unwrap()), 429);
    // Every client may come through one edge address, so failures never lock the right token out.
    assert!(server.connect(Some(TOKEN)).await.is_ok());
    server.host.shutdown().await;
}

/// The response to a plain `GET path`, read as text.
async fn http_get(address: &str, path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

#[tokio::test]
async fn health_is_503_when_the_host_started_without_its_conversations() {
    let host = Arc::new(Host::failed(
        StartupDiagnostic {
            code: "storage-error",
            message: "invented failure".to_owned(),
            action: None,
        },
        None,
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(prompting_time_server::serve(
        listener,
        host,
        TOKEN.to_owned(),
        None,
        std::future::pending(),
    ));
    let health = http_get(&address, "/health").await;
    assert!(health.starts_with("HTTP/1.1 503"), "{health}");
}

#[tokio::test]
async fn the_private_egress_hosts_are_kept_only_from_a_client_with_the_token_and_only_when_valid() {
    use std::os::unix::fs::MetadataExt;

    use prompting_time_server::private_args::FILE;

    let server = Server::start().await;
    let file = server.path("data").join(FILE);
    let put = async |token: Option<&str>, body: &str| {
        let request = reqwest::Client::new()
            .put(format!("http://{}/private-args", server.address))
            .body(body.to_owned());
        let request = match token {
            Some(token) => request.bearer_auth(token),
            None => request,
        };
        let response = request.send().await.unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    };
    let good = "# Invented.\n--egress example.slack.com\n";
    assert_eq!(put(None, good).await.0, 401);
    assert_eq!(put(Some("invented-wrong-token"), good).await.0, 401);
    let (status, refused) = put(Some(TOKEN), "--egress example.com\n--secret EXAMPLE\n").await;
    assert_eq!(
        (status, refused.starts_with("line 2: only")),
        (400, true),
        "{refused}"
    );
    assert!(!file.exists());

    let (status, kept) = put(Some(TOKEN), good).await;
    assert_eq!(status, 200, "{kept}");
    let kept: serde_json::Value = serde_json::from_str(&kept).unwrap();
    assert_eq!(
        kept,
        json!({ "previous": [], "hosts": ["example.slack.com"] })
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), good);
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o7777, 0o600);
    let (_, again) = put(Some(TOKEN), "--egress chat.example.org\n").await;
    let again: serde_json::Value = serde_json::from_str(&again).unwrap();
    assert_eq!(
        again,
        json!({ "previous": ["example.slack.com"], "hosts": ["chat.example.org"] })
    );
    server.host.shutdown().await;
}

#[tokio::test]
async fn another_protocol_version_is_closed_with_this_servers_version() {
    let server = Server::start().await;
    let mut client = server.connect(Some(TOKEN)).await.unwrap();
    client
        .send(&ClientFrame::Hello {
            protocol_version: PROTOCOL_VERSION + 1,
        })
        .await;
    match client.message().await {
        Message::Close(Some(frame)) => {
            assert_eq!(u16::from(frame.code), CLOSE_UPDATE);
            assert_eq!(
                frame.reason.as_str(),
                format!("protocol {PROTOCOL_VERSION}")
            );
        }
        other => panic!("not closed: {other:?}"),
    }
    server.host.shutdown().await;
}

#[tokio::test]
async fn a_call_this_server_cant_read_is_unsupported_and_the_socket_stays() {
    let server = Server::start().await;
    let mut client = server.client().await;
    let call =
        json!({"frame": "call", "id": 7, "request": {"command": "added_later", "request": {}}});
    client
        .socket
        .send(Message::text(call.to_string()))
        .await
        .unwrap();
    loop {
        if let ServerFrame::Reply { id: 7, result } = client.frame().await {
            let error = result.unwrap_err();
            assert_eq!(error.code, "unsupported-request");
            assert!(error.message.contains("added_later"), "{}", error.message);
            assert!(error.message.contains(UPDATE_CLOUD), "{}", error.message);
            break;
        }
    }
    let page: ConversationPage = client
        .call(Request::ListConversations(ListConversationsRequest {
            cursor: None,
            limit: 20,
        }))
        .await
        .try_into()
        .unwrap();
    assert!(page.items.is_empty());
    server.host.shutdown().await;
}

#[tokio::test]
async fn list_conversations_replies_with_the_calls_id() {
    let server = Server::start().await;
    let mut client = server.client().await;
    let id = client
        .start(Request::ListConversations(ListConversationsRequest {
            cursor: None,
            limit: 20,
        }))
        .await;
    loop {
        if let ServerFrame::Reply {
            id: replied,
            result,
        } = client.frame().await
        {
            assert_eq!(replied, id);
            let page: ConversationPage = result.unwrap().try_into().unwrap();
            assert!(page.items.is_empty());
            break;
        }
    }
    server.host.shutdown().await;
}

#[tokio::test]
async fn a_submitted_message_sends_events_and_the_stand_ins_answer_reaches_the_timeline() {
    let server = Server::start().await;
    let mut client = server.client().await;
    let conversation: ConversationSummary = client
        .call(Request::CreateConversation(CreateConversationRequest {
            title: "Invented chat".to_owned(),
            objective: String::new(),
            constraints: Vec::new(),
            workspace: ConversationWorkspaceRequest::Projectless,
            routing_profile: RoutingProfile::Balanced,
        }))
        .await
        .try_into()
        .unwrap();
    client
        .call(Request::SubmitMessage(SubmitMessageRequest {
            context_budget: None,
            thinking: None,
            conversation_id: conversation.id.clone(),
            text: "Hello?".to_owned(),
            provider_override: Some(ProviderId::Claude),
            command_id: "019b0000-0000-7000-8000-000000000001".to_owned(),
        }))
        .await;

    let answered = timeout(WAIT, async {
        loop {
            let page: TimelinePage = client
                .call(Request::LoadTimeline(LoadTimelineRequest {
                    conversation_id: conversation.id.clone(),
                    cursor: None,
                    limit: 50,
                }))
                .await
                .try_into()
                .unwrap();
            if page.items.iter().any(|item| {
                item.role == Some(MessageRole::Assistant) && item.content == "INVENTED-ANSWER"
            }) {
                return;
            }
            // Waits for the next change rather than asking again at once.
            loop {
                if let ServerFrame::Event(_) = client.frame().await {
                    break;
                }
            }
        }
    })
    .await;
    assert!(
        answered.is_ok(),
        "the stand-in's answer never reached the timeline"
    );
    assert!(
        client.seen.iter().any(|frame| matches!(
            frame,
            ServerFrame::Event(HostEvent::Changed(change)) if serde_json::to_value(change).unwrap()["conversationId"] == conversation.id.as_str()
        )),
        "no event named the conversation"
    );
    server.host.shutdown().await;
}

#[tokio::test]
async fn a_fast_call_replies_before_a_slow_one_that_started_first() {
    let server = Server::start().await;
    let release = server.path("release");
    let plugin = server.path("plugin");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("prompting-time-plugin.json"),
        json!({
            "manifest_version": 1,
            "name": "fixture-agent",
            "title": "Fixture agent",
            "version": "0.1.0",
            "description": "An invented background agent.",
            "start": ["bin/run"],
            "prerequisites": [],
            "page": { "entry": "page/index.html", "protocol": 2 },
            "settings": "settings.json",
            "actions": [{ "name": "slow", "title": "Slow", "description": "Waits for the test.",
                          "command": ["bin/slow"], "confirm": false }]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(plugin.join("settings.json"), "{}").unwrap();
    executable(&plugin.join("bin/run"), "#!/bin/sh\nexec sleep 600\n");
    executable(
        &plugin.join("bin/slow"),
        &format!(
            "#!/bin/sh\nprintf 'Waiting\\n' > \"$PROMPTING_TIME_PROGRESS.tmp\"\n\
             mv \"$PROMPTING_TIME_PROGRESS.tmp\" \"$PROMPTING_TIME_PROGRESS\"\n\
             while [ ! -e '{}' ]; do sleep 0.05; done\n",
            release.display()
        ),
    );
    let mut client = server.client().await;
    client
        .call(Request::InstallPlugin(InstallPluginRequest {
            source: PluginSource::Folder {
                path: plugin.display().to_string(),
            },
            access: None,
        }))
        .await;

    let slow = client
        .start(Request::PluginRequest(PluginActionRequest {
            plugin: "fixture-agent".to_owned(),
            action: "slow".to_owned(),
            args: Vec::new(),
            confirmed_fingerprint: None,
        }))
        .await;
    // The slow call is running once it reports its progress.
    loop {
        match client.frame().await {
            ServerFrame::Progress { id, line } if id == slow => {
                assert_eq!(line, "Waiting");
                break;
            }
            ServerFrame::Reply { id, result } => panic!("call {id} replied early: {result:?}"),
            _ => {}
        }
    }
    let fast = client
        .start(Request::ListConversations(ListConversationsRequest {
            cursor: None,
            limit: 20,
        }))
        .await;
    let mut replies = Vec::new();
    while replies.len() < 2 {
        if let ServerFrame::Reply { id, result } = client.frame().await {
            if id == fast {
                fs::write(&release, "").unwrap();
            } else {
                let output: PluginActionResult = result.unwrap().try_into().unwrap();
                assert_eq!(output.exit_code, Some(0), "{}", output.stderr);
            }
            replies.push(id);
        }
    }
    assert_eq!(replies, [fast, slow]);
    server.host.shutdown().await;
}
