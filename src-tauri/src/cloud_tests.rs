//! The shell joining a Mac instance and a cloud instance: a `prompting-time-server` started in
//! this process, in a runtime of its own so stopping it closes its sockets, and stand-in servers
//! for what the real one never does. Every host's CLI folder is empty, so no test runs a CLI.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use prompting_time_api::{
    ClientFrame, CloudStatus, CommandError, ConversationPage, ConversationSummary,
    ConversationWorkspaceRequest, CreateConversationRequest, Host, HostOptions, Instance,
    ListConversationsRequest, LoadConversationRequest, Request, RoutingProfile, ServerFrame,
    SubmitMessageRequest,
};
use tauri::{Listener, Manager};
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

use prompting_time_core::ai_config::CloudLocation;

use crate::cloud::{self, CloudConnection, CloudTarget, PtCloud};
use crate::commands::{APP_EVENT_NAME, create_conversation};
use crate::state::{AppState, Cloud, NoopNotifier};

const TOKEN: &str = "invented-bearer-token";
const WAIT: Duration = Duration::from_secs(20);

/// A cloud instance: a server around a host on `data`, in its own runtime.
struct CloudServer {
    runtime: Runtime,
    host: Arc<Host>,
    address: String,
}

impl CloudServer {
    async fn start(folder: &Path) -> Self {
        let runtime = Runtime::new().unwrap();
        let options = host_options(folder, "cloud");
        let (host, address) = runtime
            .spawn(async move {
                let host = Arc::new(Host::start(options).await);
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap().to_string();
                tokio::spawn(prompting_time_server::serve(
                    listener,
                    Arc::clone(&host),
                    TOKEN.to_owned(),
                    std::future::pending(),
                ));
                (host, address)
            })
            .await
            .unwrap();
        Self {
            runtime,
            host,
            address,
        }
    }

    fn url(&self) -> String {
        format!("ws://{}/ws", self.address)
    }

    /// Stops the host, then drops every task of the server, which closes its sockets.
    async fn stop(self) {
        let host = self.host;
        self.runtime
            .spawn(async move { host.shutdown().await })
            .await
            .unwrap();
        self.runtime.shutdown_background();
    }
}

/// A host on `<folder>/<name>` whose CLI folder is empty.
fn host_options(folder: &Path, name: &str) -> HostOptions {
    let cli = folder.join(format!("{name}-cli"));
    std::fs::create_dir_all(&cli).unwrap();
    HostOptions {
        data_dir: folder.join(name),
        plugin_state_dir: None,
        max_root_runs: 4,
        codex_signed_in: Some(false),
        cli_dir: Some(cli),
    }
}

/// A connection that finds the cloud instance at whatever `url` holds when it tries.
fn connection(url: &Arc<Mutex<String>>) -> Cloud {
    let url = Arc::clone(url);
    CloudConnection::start(move || {
        let url = url.lock().unwrap().clone();
        async move {
            Ok(CloudTarget {
                url,
                token: TOKEN.to_owned(),
            })
        }
    })
}

async fn mac(folder: &Path, cloud: Option<Cloud>) -> Arc<AppState> {
    let host = Host::start(host_options(folder, "mac")).await;
    AppState::with_host(host, cloud, Arc::new(NoopNotifier))
}

async fn create(state: &AppState, instance: Instance, title: &str) -> ConversationSummary {
    state
        .route(
            instance,
            Request::CreateConversation(projectless(title)),
            &|_| {},
        )
        .await
        .unwrap()
        .try_into()
        .unwrap()
}

fn projectless(title: &str) -> CreateConversationRequest {
    CreateConversationRequest {
        title: title.to_owned(),
        objective: String::new(),
        constraints: Vec::new(),
        workspace: ConversationWorkspaceRequest::Projectless,
        routing_profile: RoutingProfile::Balanced,
    }
}

async fn load(
    state: &AppState,
    instance: Instance,
    id: &str,
) -> Result<ConversationSummary, CommandError> {
    let request = Request::LoadConversation(LoadConversationRequest {
        conversation_id: id.to_owned(),
    });
    state.route(instance, request, &|_| {}).await?.try_into()
}

async fn list(state: &AppState, cursor: Option<String>, limit: u32) -> ConversationPage {
    state
        .list_conversations(ListConversationsRequest { cursor, limit })
        .await
        .unwrap()
}

/// The window's events, as JSON, from a mock app forwarding `state`'s changes.
fn window_events(
    state: &Arc<AppState>,
) -> (
    tauri::App<tauri::test::MockRuntime>,
    mpsc::UnboundedReceiver<serde_json::Value>,
) {
    let app = tauri::test::mock_app();
    let (sender, events) = mpsc::unbounded_channel();
    app.listen_any(APP_EVENT_NAME, move |event| {
        let _ = sender.send(serde_json::from_str(event.payload()).unwrap());
    });
    state.start_event_forwarding(app.handle().clone());
    (app, events)
}

async fn next_reload(events: &mut mpsc::UnboundedReceiver<serde_json::Value>) {
    timeout(WAIT, async {
        while events.recv().await.unwrap()["kind"] != "reloadRequired" {}
    })
    .await
    .expect("no ReloadRequired");
}

#[tokio::test]
async fn each_call_goes_to_the_instance_it_names() {
    let folder = tempfile::tempdir().unwrap();
    let server = CloudServer::start(folder.path()).await;
    let url = Arc::new(Mutex::new(server.url()));
    let state = mac(folder.path(), Some(connection(&url))).await;

    let cloud = create(&state, Instance::Cloud, "Cloud chat").await;
    let local = create(&state, Instance::Local, "Mac chat").await;
    assert_eq!(cloud.instance, Instance::Cloud);
    assert_eq!(local.instance, Instance::Local);
    assert_eq!(
        load(&state, Instance::Cloud, &cloud.id)
            .await
            .unwrap()
            .title,
        "Cloud chat"
    );
    assert_eq!(
        load(&state, Instance::Local, &local.id)
            .await
            .unwrap()
            .title,
        "Mac chat"
    );
    assert_eq!(
        load(&state, Instance::Local, &cloud.id)
            .await
            .unwrap_err()
            .code,
        "not-found"
    );
    assert_eq!(
        load(&state, Instance::Cloud, &local.id)
            .await
            .unwrap_err()
            .code,
        "not-found"
    );

    // A cloud chat has no folder on this Mac to work in yet.
    let app = tauri::test::mock_app();
    app.manage(Arc::clone(&state));
    let request = CreateConversationRequest {
        workspace: ConversationWorkspaceRequest::Direct {
            path: folder.path().display().to_string(),
        },
        ..projectless("Folder chat")
    };
    let refused = create_conversation(app.state(), Instance::Cloud, request)
        .await
        .unwrap_err();
    assert_eq!(refused.code, "invalid-request");
    assert!(refused.message.contains("No folder"), "{}", refused.message);

    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn a_merged_list_has_every_row_of_both_instances_once_in_order() {
    let folder = tempfile::tempdir().unwrap();
    let server = CloudServer::start(folder.path()).await;
    let url = Arc::new(Mutex::new(server.url()));
    let state = mac(folder.path(), Some(connection(&url))).await;
    let mut created = Vec::new();
    for index in 0..7 {
        let instance = if index % 3 == 1 {
            Instance::Cloud
        } else {
            Instance::Local
        };
        created.push((
            create(&state, instance, &format!("Chat {index}")).await.id,
            instance,
        ));
        tokio::time::sleep(Duration::from_millis(2)).await;
    }

    let mut rows = Vec::new();
    let mut cursor = None;
    let mut pages = 0;
    loop {
        let page = list(&state, cursor, 3).await;
        assert_eq!(page.cloud, CloudStatus::Connected);
        pages += 1;
        rows.extend(page.items);
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(pages, 3);
    let mut expected = rows.clone();
    expected.sort_by(|a, b| {
        let key =
            |row: &ConversationSummary| (row.updated_at.parse::<i64>().unwrap(), row.id.clone());
        key(b).cmp(&key(a))
    });
    assert_eq!(rows, expected, "the merged list is out of order");
    let mut listed: Vec<_> = rows
        .iter()
        .map(|row| (row.id.clone(), row.instance))
        .collect();
    listed.sort_by(|a, b| a.0.cmp(&b.0));
    created.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(listed, created);

    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn a_stopped_cloud_leaves_the_macs_rows_and_a_restarted_one_returns() {
    let folder = tempfile::tempdir().unwrap();
    let server = CloudServer::start(folder.path()).await;
    let url = Arc::new(Mutex::new(server.url()));
    let state = mac(folder.path(), Some(connection(&url))).await;
    let (_app, mut events) = window_events(&state);
    // Connecting is the first reload: changes made before it were missed.
    next_reload(&mut events).await;
    let local = create(&state, Instance::Local, "Mac chat").await;
    let cloud = create(&state, Instance::Cloud, "Cloud chat").await;
    assert_eq!(list(&state, None, 20).await.items.len(), 2);

    server.stop().await;
    next_reload(&mut events).await;
    let page = list(&state, None, 20).await;
    assert_eq!(page.cloud, CloudStatus::Unreachable);
    assert_eq!(page.next_cursor, None);
    assert_eq!(
        page.items
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        [local.id.as_str()]
    );
    assert_eq!(
        load(&state, Instance::Cloud, &cloud.id)
            .await
            .unwrap_err()
            .code,
        "cloud-unreachable"
    );

    // The cloud instance comes back on the same data, at a new address the next find returns.
    let server = CloudServer::start(folder.path()).await;
    *url.lock().unwrap() = server.url();
    next_reload(&mut events).await;
    let page = list(&state, None, 20).await;
    assert_eq!(page.cloud, CloudStatus::Connected);
    assert!(
        page.items
            .iter()
            .any(|row| row.id == cloud.id && row.instance == Instance::Cloud)
    );

    state.shutdown().await;
    server.stop().await;
}

/// A stand-in cloud instance at the returned URL that answers each connection with `respond`.
async fn stand_in<F, Fut>(respond: F) -> String
where
    F: Fn(tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            if let Ok(socket) = tokio_tungstenite::accept_async(stream).await {
                respond(socket).await;
            }
        }
    });
    url
}

#[tokio::test]
async fn a_submit_whose_reply_is_lost_has_an_unknown_outcome() {
    let folder = tempfile::tempdir().unwrap();
    // Welcomes the shell, takes its call, and drops the socket without replying.
    let url = stand_in(|mut socket| async move {
        socket.next().await;
        let welcome = serde_json::to_string(&ServerFrame::Welcome).unwrap();
        socket.send(Message::text(welcome)).await.unwrap();
        while let Some(Ok(message)) = socket.next().await {
            if let Message::Text(text) = message
                && let Ok(ClientFrame::Call { .. }) = serde_json::from_str(&text)
            {
                return;
            }
        }
    })
    .await;
    let state = mac(folder.path(), Some(connection(&Arc::new(Mutex::new(url))))).await;

    let request = Request::SubmitMessage(SubmitMessageRequest {
        context_budget: None,
        thinking: None,
        conversation_id: "019b0000-0000-7000-8000-000000000001".to_owned(),
        text: "Hello?".to_owned(),
        provider_override: None,
        command_id: "019b0000-0000-7000-8000-000000000002".to_owned(),
    });
    let error = state
        .route(Instance::Cloud, request, &|_| {})
        .await
        .unwrap_err();
    assert_eq!(error.code, "outcome-unknown");

    state.shutdown().await;
}

#[tokio::test]
async fn a_cloud_instance_on_another_protocol_version_asks_for_an_update() {
    let folder = tempfile::tempdir().unwrap();
    let url = stand_in(|mut socket| async move {
        socket.next().await;
        let _ = socket
            .close(Some(CloseFrame {
                code: 4000.into(),
                reason: "update Prompting Time".into(),
            }))
            .await;
    })
    .await;
    let state = mac(folder.path(), Some(connection(&Arc::new(Mutex::new(url))))).await;

    let error = load(
        &state,
        Instance::Cloud,
        "019b0000-0000-7000-8000-000000000001",
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "cloud-unreachable");
    assert!(
        error.message.contains("update Prompting Time"),
        "{}",
        error.message
    );
    let page = list(&state, None, 20).await;
    assert_eq!(page.cloud, CloudStatus::Unreachable);

    state.shutdown().await;
}

#[tokio::test]
async fn without_a_cloud_instance_the_list_is_the_macs_and_cloud_is_off() {
    let folder = tempfile::tempdir().unwrap();
    let state = mac(folder.path(), None).await;
    let local = create(&state, Instance::Local, "Mac chat").await;
    let page = list(&state, None, 20).await;
    assert_eq!(page.cloud, CloudStatus::Off);
    assert_eq!(page.next_cursor, None);
    assert_eq!(page.items, [local]);
    assert_eq!(
        load(&state, Instance::Cloud, &page.items[0].id)
            .await
            .unwrap_err()
            .code,
        "cloud-unreachable"
    );
    state.shutdown().await;
}

/// A stand-in `pt-cloud` in `folder`, run by `/bin/sh`: it records each command line in
/// `pt-cloud.calls`, and until `pt-cloud.ready` exists it fails as `pt-cloud find` does when
/// nothing runs; then it prints `endpoint` as the running sandbox's.
fn stand_in_pt_cloud(folder: &Path, endpoint: &str) -> PtCloud {
    let script = folder.join("pt-cloud");
    std::fs::write(
        &script,
        format!(
            r#"printf '%s\n' "$*" >> "$0.calls"
if [ ! -e "$0.ready" ]; then
  echo "pt-cloud: no sandbox tagged $3 is running" >&2
  exit 3
fi
printf '{{"sandbox_id":"sandbox-1","url":"%s"}}\n' '{endpoint}'
"#
        ),
    )
    .unwrap();
    PtCloud::new("/bin/sh", vec![script.into()])
}

fn calls(folder: &Path) -> Vec<String> {
    std::fs::read_to_string(folder.join("pt-cloud.calls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// A connection that finds the cloud instance by its tag with `pt_cloud`.
fn tagged(pt_cloud: PtCloud) -> Cloud {
    cloud::connect_to(
        CloudLocation::Tag("prompting-time".to_owned()),
        pt_cloud,
        || async { Ok(TOKEN.to_owned()) },
    )
}

#[tokio::test]
async fn a_tagged_cloud_is_where_pt_cloud_find_says() {
    let folder = tempfile::tempdir().unwrap();
    let server = CloudServer::start(folder.path()).await;
    let pt_cloud = stand_in_pt_cloud(folder.path(), &format!("http://{}", server.address));
    std::fs::write(folder.path().join("pt-cloud.ready"), "").unwrap();
    let state = mac(folder.path(), Some(tagged(pt_cloud))).await;

    let chat = create(&state, Instance::Cloud, "Cloud chat").await;
    let page = list(&state, None, 20).await;
    assert_eq!(page.cloud, CloudStatus::Connected);
    assert_eq!(page.items, [chat]);
    assert_eq!(calls(folder.path()), ["find --tag prompting-time"]);

    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn a_failed_find_leaves_the_cloud_unreachable_and_the_next_attempt_finds_again() {
    let folder = tempfile::tempdir().unwrap();
    let server = CloudServer::start(folder.path()).await;
    let pt_cloud = stand_in_pt_cloud(folder.path(), &format!("http://{}", server.address));
    let state = mac(folder.path(), Some(tagged(pt_cloud))).await;
    let (_app, mut events) = window_events(&state);

    let page = list(&state, None, 20).await;
    assert_eq!(page.cloud, CloudStatus::Unreachable);
    let error = load(
        &state,
        Instance::Cloud,
        "019b0000-0000-7000-8000-000000000001",
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "cloud-unreachable");
    assert_eq!(
        error.message,
        "No cloud instance tagged prompting-time is running on CoreWeave."
    );
    assert!(!calls(folder.path()).is_empty());

    // Once a sandbox runs, the next attempt finds it and connects.
    std::fs::write(folder.path().join("pt-cloud.ready"), "").unwrap();
    next_reload(&mut events).await;
    assert_eq!(list(&state, None, 20).await.cloud, CloudStatus::Connected);
    let made = calls(folder.path());
    assert!(made.len() >= 2, "{made:?}");
    assert!(made.iter().all(|call| call == "find --tag prompting-time"));

    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn pt_cloud_find_failures_say_what_went_wrong() {
    let folder = tempfile::tempdir().unwrap();
    let script = |name: &str, body: &str| {
        let path = folder.path().join(name);
        std::fs::write(&path, body).unwrap();
        PtCloud::new("/bin/sh", vec![path.into()])
    };

    let failing = script(
        "failing",
        "echo 'some progress' >&2\necho 'pt-cloud: the Forge API key was refused' >&2\nexit 1\n",
    );
    assert_eq!(
        failing.find("prompting-time").await.unwrap_err(),
        "Prompting Time can't ask CoreWeave where the cloud instance runs: the Forge API key was refused."
    );
    let garbled = script("garbled", "echo 'not json'\n");
    assert_eq!(
        garbled.find("prompting-time").await.unwrap_err(),
        "pt-cloud find answered with something Prompting Time can't read."
    );
    let tls = script(
        "tls",
        "echo '{\"sandbox_id\":\"sandbox-1\",\"url\":\"https://abc.example-sandbox.test\"}'\n",
    );
    assert_eq!(
        tls.find("prompting-time").await.unwrap(),
        "wss://abc.example-sandbox.test/ws"
    );

    let missing = PtCloud::bundled(folder.path().join("pt-cloud.mjs"));
    let error = missing.find("prompting-time").await.unwrap_err();
    assert!(error.contains("lacks pt-cloud"), "{error}");
    let no_program = PtCloud::new(folder.path().join("no-such-node"), Vec::new());
    let error = no_program.find("prompting-time").await.unwrap_err();
    assert!(error.contains("Node 22 or later"), "{error}");
}

#[test]
fn the_websocket_is_ws_on_the_https_endpoint() {
    assert_eq!(
        cloud::websocket_url("https://abc.example-sandbox.test").unwrap(),
        "wss://abc.example-sandbox.test/ws"
    );
    assert_eq!(
        cloud::websocket_url("https://abc.example-sandbox.test/").unwrap(),
        "wss://abc.example-sandbox.test/ws"
    );
    assert_eq!(
        cloud::websocket_url("http://127.0.0.1:8443").unwrap(),
        "ws://127.0.0.1:8443/ws"
    );
    for bad in [
        "ftp://abc.test",
        "abc.test",
        "https://",
        "https://abc.test/path",
    ] {
        assert!(cloud::websocket_url(bad).is_err(), "{bad}");
    }
}
