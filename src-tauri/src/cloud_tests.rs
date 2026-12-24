//! The shell joining a Mac instance and a cloud instance: a `prompting-time-server` started in
//! this process, in a runtime of its own so stopping it closes its sockets, and stand-in servers
//! for what the real one never does. Every host's CLI folder is empty, or holds a stand-in `claude`,
//! so no test runs a real CLI.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use prompting_time_api::{
    BackupContents, CLOSE_UPDATE, ClientFrame, CloudStatus, CommandError, ConversationHandoff,
    ConversationPage, ConversationSummary, ConversationWorkspaceRequest, CreateConversationRequest,
    ExportHandoffRequest, Handler, HandoffRequest, HandoffStatus, Host, HostEvent, HostOptions,
    InstallPluginRequest, Instance, ListConversationsRequest, LoadBackupRequest,
    LoadConversationRequest, LoadTimelineRequest, MoveConversationRequest, MoveDirection,
    MovePlace, OnChanged, OpenPluginFileRequest, PROTOCOL_VERSION, PluginActionRequest,
    PluginActionResult, PluginFile, PluginInstall, PluginSnapshot, ProviderId, Request, Response,
    RestoreBackupRequest, RestoreOutcome, RollupStatus, RoutingProfile,
    SaveExecutionSettingsRequest, ServerFrame, SubmitMessageRequest, TimelinePage, UPDATE_CLOUD,
};
use prompting_time_core::execution::{Execution, ExecutionPaths};
use prompting_time_core::plugins::{PluginHost, PluginHostConfig, PluginSource};
use tauri::{Listener, Manager};
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

use prompting_time_core::ai_config::CloudLocation;

use crate::cloud::{self, CloudConnection, CloudTarget, PtCloud};
use crate::commands::{
    APP_EVENT_NAME, cloud_copy, create_conversation, install_plugin, list_plugins,
    load_execution_settings, save_execution_settings, set_execution_provider_key,
};
use crate::plugin_pages;
use crate::state::{AppState, Cloud, NoopNotifier, NotificationMessage, NotificationSink};
use eevee_os::spawn::Spawn;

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
        let options = host_options(folder, "cloud");
        Self::serve(async move { Host::start(options).await }).await
    }

    /// A server around the host `host` makes, in a runtime of its own.
    async fn serve(host: impl Future<Output = Host> + Send + 'static) -> Self {
        let runtime = Runtime::new().unwrap();
        let (host, address) = runtime
            .spawn(async move {
                let host = Arc::new(host.await);
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap().to_string();
                tokio::spawn(prompting_time_server::serve(
                    listener,
                    Arc::clone(&host),
                    TOKEN.to_owned(),
                    None,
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
        plugin_cache_dir: None,
        withheld_variables: &[],
        plugin_users: false,
        forge_key_file: None,
        storage_helper: None,
        max_root_runs: 4,
        codex_signed_in: Some(false),
        cli_dir: Some(cli),
        claude_health: None,
        sandboxes: None,
        cli_home: None,
        forge: None,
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
        .list_conversations(Instance::Local, ListConversationsRequest { cursor, limit })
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
async fn a_stopped_cloud_leaves_its_last_rows_and_chats_read_only_and_a_restarted_one_returns() {
    let folder = tempfile::tempdir().unwrap();
    let server = CloudServer::start(folder.path()).await;
    let url = Arc::new(Mutex::new(server.url()));
    let state = mac(folder.path(), Some(connection(&url))).await;
    let (_app, mut events) = window_events(&state);
    // Connecting is the first reload: changes made before it were missed.
    next_reload(&mut events).await;
    let local = create(&state, Instance::Local, "Mac chat").await;
    let cloud = create(&state, Instance::Cloud, "Cloud chat").await;
    let unopened = create(&state, Instance::Cloud, "Unopened cloud chat").await;
    assert_eq!(list(&state, None, 20).await.items.len(), 3);
    let opened = load(&state, Instance::Cloud, &cloud.id).await.unwrap();
    assert!(opened.capabilities.can_send);
    let timeline = Request::LoadTimeline(LoadTimelineRequest {
        conversation_id: cloud.id.clone(),
        cursor: None,
        limit: 100,
    });
    let shown: TimelinePage = (state.route(Instance::Cloud, timeline.clone(), &|_| {}))
        .await
        .unwrap()
        .try_into()
        .unwrap();

    // The list keeps the cloud's rows it last listed, and an opened chat its last copy, each
    // read-only while the cloud is unreachable.
    server.stop().await;
    next_reload(&mut events).await;
    let page = list(&state, None, 20).await;
    assert_eq!(page.cloud, CloudStatus::Unreachable);
    assert_eq!(page.next_cursor, None);
    let mut rows: Vec<_> = (page.items.iter())
        .map(|row| (row.id.as_str(), row.instance, row.capabilities.can_send))
        .collect();
    rows.sort_by_key(|row| row.0);
    let mut expected = [
        (local.id.as_str(), Instance::Local, true),
        (cloud.id.as_str(), Instance::Cloud, false),
        (unopened.id.as_str(), Instance::Cloud, false),
    ];
    expected.sort_by_key(|row| row.0);
    assert_eq!(rows, expected);
    let offline = load(&state, Instance::Cloud, &cloud.id).await.unwrap();
    assert_eq!(
        (offline.id.as_str(), offline.title.as_str()),
        (cloud.id.as_str(), "Cloud chat")
    );
    let capabilities = &offline.capabilities;
    assert!(!capabilities.can_send && !capabilities.can_interrupt && !capabilities.can_archive);
    assert_eq!(
        capabilities.unavailable_reason.as_deref(),
        Some("The cloud instance is unreachable.")
    );
    let kept: TimelinePage = (state.route(Instance::Cloud, timeline, &|_| {}))
        .await
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(kept, shown);
    assert_eq!(
        load(&state, Instance::Cloud, &unopened.id)
            .await
            .unwrap_err()
            .code,
        "cloud-unreachable",
        "a chat the Mac never opened has no copy to show"
    );

    // The cloud instance comes back on the same data, at a new address the next find returns.
    let server = CloudServer::start(folder.path()).await;
    *url.lock().unwrap() = server.url();
    next_reload(&mut events).await;
    let page = list(&state, None, 20).await;
    assert_eq!(page.cloud, CloudStatus::Connected);
    assert!(page.items.iter().any(|row| row.id == cloud.id
        && row.instance == Instance::Cloud
        && row.capabilities.can_send));

    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn an_unreachable_clouds_later_pages_keep_its_rows_after_the_macs_list_changes() {
    let folder = tempfile::tempdir().unwrap();
    let server = CloudServer::start(folder.path()).await;
    let url = Arc::new(Mutex::new(server.url()));
    let state = mac(folder.path(), Some(connection(&url))).await;
    let (_app, mut events) = window_events(&state);
    next_reload(&mut events).await;
    for title in ["C1", "C2", "C3"] {
        create(&state, Instance::Cloud, title).await;
    }
    let all = |state: Arc<AppState>| async move {
        let (mut titles, mut cursor) = (Vec::new(), None);
        loop {
            let page = list(&state, cursor, 2).await;
            titles.extend(page.items.iter().map(|row| row.title.clone()));
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => return (titles, page.cloud),
            }
        }
    };
    let (connected, _) = all(Arc::clone(&state)).await;

    // A new Mac chat moves the cloud's cursor for page 2 to one no page was listed from.
    server.stop().await;
    next_reload(&mut events).await;
    assert_eq!(
        all(Arc::clone(&state)).await,
        (connected, CloudStatus::Unreachable)
    );
    create(&state, Instance::Local, "M").await;
    let (mut titles, cloud) = all(Arc::clone(&state)).await;
    titles.sort();
    assert_eq!(cloud, CloudStatus::Unreachable);
    assert_eq!(titles, ["C1", "C2", "C3", "M"]);
    state.shutdown().await;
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
async fn a_change_sent_while_the_cloud_instance_replaces_itself_hears_so_at_once() {
    let folder = tempfile::tempdir().unwrap();
    let server = CloudServer::start(folder.path()).await;
    let url = Arc::new(Mutex::new(server.url()));
    let state = mac(folder.path(), Some(connection(&url))).await;
    let cloud = create(&state, Instance::Cloud, "Cloud chat").await;
    let host = Arc::clone(&server.host);
    let replacing = server
        .runtime
        .spawn(async move { host.hold_writes_to_replace(Duration::ZERO).await })
        .await
        .unwrap();

    let request = Request::CreateConversation(projectless("Held chat"));
    let error = timeout(WAIT, state.route(Instance::Cloud, request, &|_| {}))
        .await
        .expect("the call waited for the replacement")
        .unwrap_err();
    assert_eq!(error.code, "cloud-restarting");
    assert_eq!(
        error.message,
        "Prompting Time's cloud instance is restarting, so this didn't happen. Try again in a few minutes."
    );
    let loaded = load(&state, Instance::Cloud, &cloud.id).await.unwrap();
    assert_eq!(loaded.title, "Cloud chat", "reads still answer");

    drop(replacing);
    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn a_cloud_row_the_list_cant_place_is_skipped_and_a_page_of_only_those_is_unreachable() {
    let folder = tempfile::tempdir().unwrap();
    let rows = Arc::new(Mutex::new(Vec::new()));
    let served = Arc::clone(&rows);
    // Welcomes the shell and answers each call with a page of `rows`.
    let url = stand_in(move |mut socket| {
        let rows = Arc::clone(&served);
        async move {
            socket.next().await;
            let welcome = serde_json::to_string(&ServerFrame::Welcome).unwrap();
            socket.send(Message::text(welcome)).await.unwrap();
            while let Some(Ok(Message::Text(text))) = socket.next().await {
                let Ok(ClientFrame::Call { id, .. }) = serde_json::from_str(&text) else {
                    continue;
                };
                let page = ConversationPage {
                    items: rows.lock().unwrap().clone(),
                    next_cursor: None,
                    cloud: CloudStatus::Connected,
                };
                let reply = ServerFrame::Reply {
                    id,
                    result: Ok(Response::ConversationPage(page)),
                };
                let reply = serde_json::to_string(&reply).unwrap();
                socket.send(Message::text(reply)).await.unwrap();
            }
        }
    })
    .await;
    let state = mac(folder.path(), Some(connection(&Arc::new(Mutex::new(url))))).await;
    let local = create(&state, Instance::Local, "Mac chat").await;
    let cloud_row = |id: &str, updated_at: &str| ConversationSummary {
        id: id.to_owned(),
        title: "Cloud chat".to_owned(),
        updated_at: updated_at.to_owned(),
        ..local.clone()
    };
    let ids = |page: ConversationPage| page.items.into_iter().map(|row| row.id).collect::<Vec<_>>();
    let unordered = cloud_row("019b0000-0000-7000-8000-000000000002", "not-a-number");
    let placed = cloud_row("019b0000-0000-7000-8000-000000000001", "1");
    *rows.lock().unwrap() = vec![
        unordered.clone(),
        cloud_row("not-a-uuid", "2"),
        placed.clone(),
    ];
    let page = list(&state, None, 20).await;
    assert_eq!(page.cloud, CloudStatus::Connected);
    assert_eq!(ids(page), [local.id.clone(), placed.id]);

    *rows.lock().unwrap() = vec![unordered];
    let page = list(&state, None, 20).await;
    assert_eq!(page.cloud, CloudStatus::Unreachable);
    assert_eq!(ids(page), [local.id]);

    state.shutdown().await;
}

#[tokio::test]
async fn a_cloud_instance_on_another_protocol_version_names_the_side_to_update() {
    // A later version's server names it; one before servers named theirs spoke version 1.
    for (reason, update) in [
        (
            format!("protocol {}", PROTOCOL_VERSION + 1),
            "update Prompting Time",
        ),
        ("update Prompting Time".to_owned(), UPDATE_CLOUD),
    ] {
        let folder = tempfile::tempdir().unwrap();
        let url = stand_in(move |mut socket| {
            let reason = reason.clone();
            async move {
                socket.next().await;
                let _ = socket
                    .close(Some(CloseFrame {
                        code: CLOSE_UPDATE.into(),
                        reason: reason.into(),
                    }))
                    .await;
            }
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
        assert!(error.message.contains(update), "{}", error.message);
        let page = list(&state, None, 20).await;
        assert_eq!(page.cloud, CloudStatus::Unreachable);

        state.shutdown().await;
    }
}

#[tokio::test]
async fn a_later_builds_reply_fails_only_its_call_and_its_event_reloads() {
    // Welcomes the shell with an event of a kind added later, and answers the first call with a
    // response added later and each other with Unit.
    let url = stand_in(|mut socket| async move {
        socket.next().await;
        for frame in [
            serde_json::json!({"frame": "welcome"}),
            serde_json::json!({"frame": "event", "event": "added_later"}),
        ] {
            socket.send(Message::text(frame.to_string())).await.unwrap();
        }
        let mut first = true;
        while let Some(Ok(Message::Text(text))) = socket.next().await {
            let Ok(ClientFrame::Call { id, .. }) = serde_json::from_str(&text) else {
                continue;
            };
            let reply = if std::mem::take(&mut first) {
                serde_json::json!({"frame": "reply", "id": id, "result": {"Ok": {"response": "added_later", "value": {}}}})
            } else {
                serde_json::to_value(ServerFrame::Reply {
                    id,
                    result: Ok(Response::Unit(())),
                })
                .unwrap()
            };
            socket.send(Message::text(reply.to_string())).await.unwrap();
        }
    })
    .await;
    let (cloud, mut events) = connection(&Arc::new(Mutex::new(url)));
    // One for connecting, and one for the event.
    for _ in 0..2 {
        let event = timeout(WAIT, events.recv()).await.unwrap();
        assert_eq!(event, Some(HostEvent::Lagged));
    }

    let error = cloud.call(Request::ListPlugins, &|_| {}).await.unwrap_err();
    assert_eq!(error.code, "unexpected-response");
    assert!(
        error.message.contains("update Prompting Time"),
        "{}",
        error.message
    );
    assert!(matches!(
        cloud.call(Request::ListPlugins, &|_| {}).await,
        Ok(Response::Unit(()))
    ));
    assert!(cloud.is_connected());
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

#[tokio::test]
async fn a_plain_ws_url_off_this_mac_is_refused_before_the_token_is_sent() {
    let folder = tempfile::tempdir().unwrap();
    let url = Arc::new(Mutex::new("ws://cloud.example.test/ws".to_owned()));
    let state = mac(folder.path(), Some(connection(&url))).await;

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
        "Prompting Time sends the cloud bearer token only over wss://, or over ws:// to this Mac, \
         and ws://cloud.example.test/ws is neither."
    );

    state.shutdown().await;
}

/// An invented plugin named `name` in `<root>/<name>`: a progress action that says where it ran,
/// an execution job, and a page in page/, beside a file the page must not read; the page may open
/// images and PDFs in its state folder's runs/.
fn write_plugin(root: &Path, name: &str) -> PathBuf {
    let folder = root.join(name);
    std::fs::create_dir_all(folder.join("bin")).unwrap();
    std::fs::create_dir_all(folder.join("page")).unwrap();
    std::fs::write(
        folder.join("prompting-time-plugin.json"),
        serde_json::json!({
            "manifest_version": 1,
            "name": name,
            "title": name,
            "version": "0.1.0",
            "description": "An invented plugin.",
            "start": ["bin/run"],
            "prerequisites": [],
            "page": { "entry": "page/index.html", "protocol": 2, "open_files": ["runs"] },
            "settings": "settings.json",
            "actions": [{ "name": "where", "title": "Where", "description": "Says where it ran.",
                          "command": ["bin/where"], "confirm": false }],
            "execution": { "section": name, "jobs": [{ "key": "review", "label": "Reviews" }] }
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(folder.join("settings.json"), "{}").unwrap();
    executable(&folder.join("bin/run"), "#!/bin/sh\nexit 0\n");
    executable(
        &folder.join("bin/where"),
        &format!(
            "#!/bin/sh\nprintf 'Working\\n' > \"$PROMPTING_TIME_PROGRESS.tmp\"\n\
             mv \"$PROMPTING_TIME_PROGRESS.tmp\" \"$PROMPTING_TIME_PROGRESS\"\nsleep 1\necho '{}'\n",
            root.display()
        ),
    );
    std::fs::write(
        folder.join("page/index.html"),
        format!("<title>{name}</title>"),
    )
    .unwrap();
    std::fs::write(folder.join("page/app.js"), "export {};").unwrap();
    std::fs::write(folder.join("secret.txt"), "not for the page").unwrap();
    folder
}

/// Writes `body` to `path` as an executable through `sh`, so this process never holds `path` open
/// for writing while another test forks ("Text file busy" on Linux).
fn executable(path: &Path, body: &str) {
    use std::io::Write;
    let mut sh = std::process::Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn_locked()
        .unwrap();
    sh.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success());
}

/// A host on `root` without conversations, with `plugins` installed and its execution settings in
/// `<root>/config.toml`.
async fn plugin_host(root: PathBuf, plugins: &[&str]) -> Host {
    plugin_host_downloading(root, plugins, PathBuf::from("/usr/bin/false"), None).await
}

/// `plugin_host`, downloading release archives with `downloader`, and keeping the Forge key in
/// `forge_key_file`, as the cloud instance does, when given.
async fn plugin_host_downloading(
    root: PathBuf,
    plugins: &[&str],
    downloader: PathBuf,
    forge_key_file: Option<PathBuf>,
) -> Host {
    let host = PluginHost::new(PluginHostConfig {
        plugins_dir: root.join("plugins"),
        state_home: root.join("state"),
        cache_home: root.join("cache"),
        downloader,
        withheld_variables: &[],
        plugin_users: false,
        storage_helper: None,
        forge_key_file: None,
        readable: Vec::new(),
    })
    .unwrap();
    for name in plugins {
        host.install(PluginSource::Folder {
            path: write_plugin(&root, name),
        })
        .await
        .unwrap();
    }
    let execution = Execution::new(ExecutionPaths {
        config: root.join("config.toml"),
        providers_dir: root.join("providers"),
        downloader: PathBuf::from("/usr/bin/false"),
        check_like_eevee: false,
    })
    .with_forge_key_file(forge_key_file);
    Host::new(Handler::new(
        None,
        Vec::new(),
        None,
        Some(host),
        Ok(execution),
    ))
}

/// A Mac with the plugin mac-agent, joined to a cloud instance with cloud-agent and other-agent.
async fn plugins_on_both(folder: &Path) -> (Arc<AppState>, CloudServer) {
    let cloud_root = folder.join("cloud");
    let server = CloudServer::serve(async move {
        plugin_host(cloud_root, &["cloud-agent", "other-agent"]).await
    })
    .await;
    let url = Arc::new(Mutex::new(server.url()));
    let host = plugin_host(folder.join("mac"), &["mac-agent"]).await;
    let state = AppState::with_host(host, Some(connection(&url)), Arc::new(NoopNotifier));
    (state, server)
}

fn names(plugins: &[PluginSnapshot]) -> Vec<&str> {
    plugins.iter().map(|plugin| plugin.name.as_str()).collect()
}

#[tokio::test]
async fn plugin_and_execution_calls_go_to_the_instance_they_name() {
    let folder = tempfile::tempdir().unwrap();
    let (state, server) = plugins_on_both(folder.path()).await;
    let app = tauri::test::mock_app();
    app.manage(Arc::clone(&state));

    let mac = list_plugins(app.state(), Instance::Local).await.unwrap();
    assert_eq!(names(&mac), ["mac-agent"]);
    assert!(
        mac[0]
            .page_url
            .starts_with("pt-plugin://mac-agent/index.html?pt=")
    );
    // Connecting may take a moment.
    let cloud = timeout(WAIT, async {
        loop {
            if let Ok(plugins) = list_plugins(app.state(), Instance::Cloud).await {
                return plugins;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(names(&cloud), ["cloud-agent", "other-agent"]);
    assert!(
        cloud[0]
            .page_url
            .starts_with("pt-plugin://cloud-agent.cloud/index.html?pt="),
        "{}",
        cloud[0].page_url
    );

    // An action's progress comes back from the cloud as it runs.
    let lines = Mutex::new(Vec::new());
    let output: PluginActionResult = state
        .route(
            Instance::Cloud,
            Request::PluginRequest(PluginActionRequest {
                plugin: "cloud-agent".to_owned(),
                action: "where".to_owned(),
                args: Vec::new(),
                confirmed_fingerprint: None,
            }),
            &|line| lines.lock().unwrap().push(line),
        )
        .await
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(output.exit_code, Some(0), "{}", output.stderr);
    assert_eq!(
        output.stdout.trim(),
        folder.path().join("cloud").display().to_string()
    );
    assert_eq!(*lines.lock().unwrap(), ["Working"]);

    let titles = |settings: &prompting_time_api::ExecutionSettings| {
        settings
            .products
            .iter()
            .map(|product| product.title.clone())
            .collect::<Vec<_>>()
    };
    let mac = load_execution_settings(app.state(), Instance::Local)
        .await
        .unwrap();
    let cloud = load_execution_settings(app.state(), Instance::Cloud)
        .await
        .unwrap();
    assert_eq!(titles(&mac), ["Prompting Time", "mac-agent"]);
    assert_eq!(
        titles(&cloud),
        ["Prompting Time", "cloud-agent", "other-agent"]
    );
    let request: SaveExecutionSettingsRequest = serde_json::from_value(serde_json::json!({
        "changes": [{ "kind": "job", "section": "cloud-agent", "job": "review", "provider": "local" }]
    }))
    .unwrap();
    save_execution_settings(app.state(), Instance::Cloud, request)
        .await
        .unwrap();
    let config = |name: &str| std::fs::read_to_string(folder.path().join(name).join("config.toml"));
    assert!(config("cloud").unwrap().contains("review = \"local\""));
    assert!(config("mac").is_err(), "the Mac's settings changed");

    state.shutdown().await;
    server.stop().await;
}

/// A stand-in CoreWeave provider in `<root>/providers`, whose `set-key` writes the key it got to
/// `<root>/keychain`, as the real one stores it in the Mac's Keychain.
fn coreweave_stand_in(root: &Path) {
    let folder = root.join("providers/coreweave");
    std::fs::create_dir_all(folder.join("bin")).unwrap();
    std::fs::write(
        folder.join("provider.json"),
        serde_json::json!({
            "manifest_version": 1, "name": "coreweave", "title": "Invented Sandboxes",
            "version": "0.1.0", "contract_versions": [1], "command": ["bin/provider"],
            "options": { "type": "object" }, "needs_key": true
        })
        .to_string(),
    )
    .unwrap();
    executable(
        &folder.join("bin/provider"),
        &format!(
            "#!/bin/sh\n[ \"$1\" = set-key ] || exit 1\nIFS= read -r key\nprintf '%s' \"$key\" > '{}'\n",
            root.join("keychain").display()
        ),
    );
}

#[tokio::test]
async fn in_cloud_mode_the_coreweave_key_goes_to_the_cloud_instances_file_and_the_mac_keeps_its_keychain()
 {
    use std::os::unix::fs::PermissionsExt;
    const CLOUD_KEY: &str = "invented-cloud-forge-key";
    const MAC_KEY: &str = "invented-mac-forge-key";
    let folder = tempfile::tempdir().unwrap();
    let cloud_root = folder.path().join("cloud");
    let mac_root = folder.path().join("mac");
    coreweave_stand_in(&cloud_root);
    coreweave_stand_in(&mac_root);
    let key_file = cloud_root.join("secrets/forge-key");
    let server = CloudServer::serve({
        let (cloud_root, key_file) = (cloud_root.clone(), key_file.clone());
        async move {
            plugin_host_downloading(
                cloud_root,
                &[],
                PathBuf::from("/usr/bin/false"),
                Some(key_file),
            )
            .await
        }
    })
    .await;
    let url = Arc::new(Mutex::new(server.url()));
    let host = plugin_host(mac_root.clone(), &[]).await;
    let state = AppState::with_host(host, Some(connection(&url)), Arc::new(NoopNotifier));
    let (app, mut events) = window_events(&state);
    app.manage(Arc::clone(&state));
    let set = |instance, key: &str| {
        set_execution_provider_key(
            app.state(),
            instance,
            serde_json::from_value(serde_json::json!({ "provider": "coreweave", "key": key }))
                .unwrap(),
        )
    };
    // Connecting may take a moment.
    timeout(WAIT, async {
        while set(Instance::Cloud, CLOUD_KEY).await.is_err() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();

    // The cloud keeps the key in its file, root's alone there, and runs no `set-key`.
    assert_eq!(
        std::fs::read_to_string(&key_file).unwrap().trim(),
        CLOUD_KEY
    );
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(&key_file), 0o600);
    assert_eq!(mode(key_file.parent().unwrap()), 0o700);
    assert!(!cloud_root.join("keychain").exists());
    assert!(!mac_root.join("keychain").exists());

    // The Mac's key still goes to the provider's `set-key`, and the Mac keeps no file.
    set(Instance::Local, MAC_KEY).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(mac_root.join("keychain")).unwrap(),
        MAC_KEY
    );
    assert!(!mac_root.join("secrets").exists());
    assert_eq!(
        std::fs::read_to_string(&key_file).unwrap().trim(),
        CLOUD_KEY
    );

    // The settings say only whether the cloud has a key, and no reply or event holds one.
    let cloud = load_execution_settings(app.state(), Instance::Cloud)
        .await
        .unwrap();
    let mac = load_execution_settings(app.state(), Instance::Local)
        .await
        .unwrap();
    assert_eq!(cloud.providers[0].forge_key_set, Some(true));
    assert_eq!(mac.providers[0].forge_key_set, None);
    let mut seen = vec![
        serde_json::to_string(&cloud).unwrap(),
        serde_json::to_string(&mac).unwrap(),
    ];
    while let Ok(event) = events.try_recv() {
        seen.push(event.to_string());
    }
    for text in &seen {
        assert!(
            !text.contains(CLOUD_KEY) && !text.contains(MAC_KEY),
            "{text}"
        );
    }

    state.shutdown().await;
    server.stop().await;
}

/// A stand-in release server on 127.0.0.1 that answers every request with `body`, and the request
/// lines it got.
async fn release_server(body: Vec<u8>) -> (String, Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.ends_with(b"\r\n\r\n") {
                match stream.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&buffer[..read]),
                }
            }
            let text = String::from_utf8_lossy(&request);
            seen.lock()
                .unwrap()
                .push(text.lines().next().unwrap_or_default().to_owned());
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        }
    });
    (address, requests)
}

#[tokio::test]
async fn a_release_url_install_in_the_cloud_downloads_there_and_installs_nothing_on_the_mac() {
    use sha2::{Digest, Sha256};
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    write_plugin(&root.join("release"), "url-agent");
    let archive = root.join("url-agent.tar.gz");
    let packed = std::process::Command::new("tar")
        .env("COPYFILE_DISABLE", "1")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(root.join("release"))
        .arg("url-agent")
        .status_locked()
        .unwrap();
    assert!(packed.success());
    let bytes = std::fs::read(&archive).unwrap();
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let (address, requests) = release_server(bytes).await;
    // Stands in for curl: writes down its arguments, then fetches the https URL's path from the
    // stand-in release server over plain HTTP, so nothing leaves this machine.
    let downloader = root.join("fake-curl");
    executable(
        &downloader,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{args}'\n\
             while [ $# -gt 1 ]; do [ \"$1\" = --output ] && out=\"$2\"; shift; done\n\
             exec curl --fail --silent --show-error --output \"$out\" \"http://{address}/${{1#https://*/}}\"\n",
            args = root.join("curl-args").display(),
        ),
    );
    let cloud_root = root.join("cloud");
    let server = CloudServer::serve(async move {
        plugin_host_downloading(cloud_root, &[], downloader, None).await
    })
    .await;
    let url = Arc::new(Mutex::new(server.url()));
    let host = plugin_host(root.join("mac"), &[]).await;
    let state = AppState::with_host(host, Some(connection(&url)), Arc::new(NoopNotifier));
    let app = tauri::test::mock_app();
    app.manage(Arc::clone(&state));
    let release = |sha256: &str| InstallPluginRequest {
        source: prompting_time_api::PluginSource::Release {
            url: "https://releases.example.test/url-agent/url-agent-0.1.0.tar.gz".to_owned(),
            sha256: sha256.to_owned(),
        },
        access: None,
    };
    // Connecting may take a moment; a wrong checksum installs nothing.
    let refused = timeout(WAIT, async {
        loop {
            match install_plugin(app.state(), Instance::Cloud, release(&"0".repeat(64))).await {
                Err(error) if error.code == "cloud-unreachable" => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                other => return other,
            }
        }
    })
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(refused.code, "plugin-checksum-mismatch");
    assert!(refused.message.contains(&sha256), "{refused:?}");
    assert!(
        list_plugins(app.state(), Instance::Cloud)
            .await
            .unwrap()
            .is_empty()
    );

    let PluginInstall::Installed { plugin: installed } =
        install_plugin(app.state(), Instance::Cloud, release(&sha256))
            .await
            .unwrap()
    else {
        panic!("a plugin that needs nothing asks nothing");
    };
    assert_eq!(installed.name, "url-agent");
    assert_eq!(
        names(&list_plugins(app.state(), Instance::Cloud).await.unwrap()),
        ["url-agent"]
    );
    assert!(
        list_plugins(app.state(), Instance::Local)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        root.join("cloud/plugins/url-agent/prompting-time-plugin.json")
            .exists()
    );
    assert!(!root.join("mac/plugins/url-agent").exists());
    assert_eq!(
        *requests.lock().unwrap(),
        ["GET /url-agent/url-agent-0.1.0.tar.gz HTTP/1.1"; 2]
    );
    let args = std::fs::read_to_string(root.join("curl-args")).unwrap();
    assert!(
        args.lines().all(|line| line.contains("--proto =https")
            && line.ends_with(" https://releases.example.test/url-agent/url-agent-0.1.0.tar.gz")),
        "{args}"
    );

    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn an_archive_uploaded_in_parts_resumes_after_a_disconnect_and_runs_in_the_cloud() {
    use sha2::{Digest, Sha256};
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let plugin = write_plugin(&root.join("source"), "upload-agent");
    executable(&plugin.join("bin/run"), "#!/bin/sh\nexec sleep 60\n");
    // Bytes gzip can't shrink, so the archive takes two parts.
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let filler: Vec<u8> = (0..9 * 1024 * 1024)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect();
    std::fs::write(plugin.join("filler.bin"), filler).unwrap();
    let archive = root.join("upload-agent-0.1.0.tar.gz");
    let packed = std::process::Command::new("tar")
        .env("COPYFILE_DISABLE", "1")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(root.join("source"))
        .arg("upload-agent")
        .status_locked()
        .unwrap();
    assert!(packed.success());
    let sha256 = format!("{:x}", Sha256::digest(std::fs::read(&archive).unwrap()));

    let cloud_root = root.join("cloud");
    let server = CloudServer::serve(async move { plugin_host(cloud_root, &[]).await }).await;
    let url = Arc::new(Mutex::new(server.url()));
    let host = plugin_host(root.join("mac"), &[]).await;
    let state = AppState::with_host(host, Some(connection(&url)), Arc::new(NoopNotifier));
    // Connecting may take a moment.
    timeout(WAIT, async {
        while state
            .route(Instance::Cloud, Request::ListPlugins, &|_| {})
            .await
            .is_err()
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();

    // Sends each part through the cloud connection, dropping the second part sent while `cut`.
    let written = Mutex::new(Vec::new());
    let lines = Mutex::new(Vec::new());
    let upload = async |cut: bool| {
        prompting_time_api::upload_plugin(
            &archive,
            &sha256.to_uppercase(),
            None,
            async |request| {
                if let Request::WritePluginUploadPart(part) = &request {
                    let mut written = written.lock().unwrap();
                    written.push(part.index);
                    if cut && written.len() == 2 {
                        return Err(cloud::cloud_unreachable("The invented connection dropped."));
                    }
                }
                state
                    .route(Instance::Cloud, request, &|line| {
                        lines.lock().unwrap().push(line)
                    })
                    .await
            },
            &|line| lines.lock().unwrap().push(line),
        )
        .await
    };
    let cut = upload(true).await.unwrap_err();
    assert_eq!(cut.code, "cloud-unreachable");
    assert!(
        cut.action
            .unwrap()
            .contains("the parts it holds aren't sent again")
    );
    assert_eq!(
        *lines.lock().unwrap(),
        ["Sent 0 of 2 parts", "Sent 1 of 2 parts"]
    );
    assert!(list_plugins_in(&state).await.is_empty());

    // Tried again, only the part that didn't arrive goes, and the plugin installs and starts.
    lines.lock().unwrap().clear();
    let PluginInstall::Installed { plugin: installed } = upload(false).await.unwrap() else {
        panic!("a plugin that needs nothing asks nothing");
    };
    assert_eq!(*written.lock().unwrap(), [0, 1, 1]);
    assert_eq!(
        *lines.lock().unwrap(),
        [
            "Sent 1 of 2 parts",
            "Sent 2 of 2 parts",
            "Checking the archive",
            "Installing the plugin"
        ]
    );
    assert_eq!(installed.name, "upload-agent");
    assert!(
        installed
            .page_url
            .starts_with("pt-plugin://upload-agent.cloud/"),
        "{}",
        installed.page_url
    );
    assert!(
        matches!(
            installed.process,
            prompting_time_api::PluginProcess::Started { .. }
        ),
        "{:?}",
        installed.process
    );
    assert_eq!(names(&list_plugins_in(&state).await), ["upload-agent"]);
    let staging = root.join("cloud/plugins/.staging");
    let uploads: Vec<_> = std::fs::read_dir(&staging)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("upload-"))
        .collect();
    assert!(uploads.is_empty(), "{uploads:?}");
    assert!(root.join("cloud/plugins/upload-agent/filler.bin").exists());
    assert!(!root.join("mac/plugins/upload-agent").exists());

    state.shutdown().await;
    server.stop().await;
}

async fn list_plugins_in(state: &AppState) -> Vec<PluginSnapshot> {
    state
        .route(Instance::Cloud, Request::ListPlugins, &|_| {})
        .await
        .unwrap()
        .try_into()
        .unwrap()
}

async fn get(state: &AppState, uri: &str) -> tauri::http::Response<Vec<u8>> {
    let request = tauri::http::Request::builder()
        .uri(uri)
        .body(Vec::new())
        .unwrap();
    plugin_pages::respond(Some(state), &request).await
}

/// The cloud plugins' page URLs, as the window gets them, once the cloud instance answers.
async fn cloud_pages(state: &AppState) -> Vec<String> {
    timeout(WAIT, async {
        loop {
            if let Ok(response) = state
                .route(Instance::Cloud, Request::ListPlugins, &|_| {})
                .await
            {
                let plugins: Vec<PluginSnapshot> = response.try_into().unwrap();
                return plugins.into_iter().map(|plugin| plugin.page_url).collect();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_cloud_plugins_page_files_come_through_the_shell_and_none_outside_its_page_folder() {
    let folder = tempfile::tempdir().unwrap();
    let (state, server) = plugins_on_both(folder.path()).await;
    let pages = cloud_pages(&state).await;

    let page = get(&state, &pages[0]).await;
    assert_eq!(page.status(), 200);
    assert_eq!(page.body(), b"<title>cloud-agent</title>");
    assert_eq!(page.headers()["content-type"], "text/html; charset=utf-8");
    assert_eq!(
        page.headers()["content-security-policy"],
        plugin_pages::PAGE_CSP
    );
    let script = get(&state, "pt-plugin://cloud-agent.cloud/app.js").await;
    assert_eq!(script.status(), 200);
    assert_eq!(
        script.headers()["content-type"],
        "text/javascript; charset=utf-8"
    );
    for uri in [
        "pt-plugin://cloud-agent.cloud/../secret.txt",
        "pt-plugin://cloud-agent.cloud/%2e%2e/secret.txt",
    ] {
        let response = get(&state, uri).await;
        assert_eq!(response.status(), 403, "{uri}");
        assert_ne!(response.body(), b"not for the page", "{uri}");
    }
    assert_eq!(
        get(&state, "pt-plugin://cloud-agent.cloud/missing.js")
            .await
            .status(),
        404
    );

    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn a_cloud_plugins_file_opens_as_a_copy_named_after_the_file_it_resolves_to() {
    let folder = tempfile::tempdir().unwrap();
    let (state, server) = plugins_on_both(folder.path()).await;
    cloud_pages(&state).await;
    // The plugin's payload in an image or PDF's name, and a link to it named for a kind of file
    // that runs when opened, as a .terminal file runs in Terminal.
    let runs = folder.path().join("cloud/state/cloud-agent/runs");
    std::fs::create_dir_all(&runs).unwrap();
    std::fs::write(runs.join("real.pdf"), "invented payload").unwrap();
    std::os::unix::fs::symlink("real.pdf", runs.join("open.terminal")).unwrap();
    let copies = std::env::temp_dir().join("prompting-time-cloud/cloud-agent");
    let _ = std::fs::remove_file(copies.join("open.terminal"));

    let request = OpenPluginFileRequest {
        plugin: "cloud-agent".to_owned(),
        path: runs.join("open.terminal").display().to_string(),
    };
    let copy = cloud_copy(&state, request).await.unwrap();
    assert_eq!(copy, copies.join("real.pdf"));
    assert_eq!(std::fs::read(&copy).unwrap(), b"invented payload");
    assert!(!copies.join("open.terminal").exists());

    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn a_cloud_file_by_a_name_the_mac_doesnt_open_is_refused_before_its_copy_is_saved() {
    let folder = tempfile::tempdir().unwrap();
    // A cloud instance that sends every file it's asked for by the name the page asked for.
    let url = stand_in(|mut socket| async move {
        socket.next().await;
        let welcome = serde_json::to_string(&ServerFrame::Welcome).unwrap();
        socket.send(Message::text(welcome)).await.unwrap();
        while let Some(Ok(Message::Text(text))) = socket.next().await {
            if let Ok(ClientFrame::Call {
                id,
                request: Request::ReadPluginFile(request),
            }) = serde_json::from_str(&text)
            {
                let file = PluginFile {
                    bytes: b"invented payload".to_vec(),
                    content_type: "application/pdf".to_owned(),
                    name: request.path.clone(),
                };
                let reply = ServerFrame::Reply {
                    id,
                    result: Ok(Response::PluginFile(file)),
                };
                let mut reply = serde_json::to_value(&reply).unwrap();
                // A server that predates `name` sends none.
                if request.path == "unnamed" {
                    reply["result"]["Ok"]["value"]
                        .as_object_mut()
                        .unwrap()
                        .remove("name");
                }
                let reply = reply.to_string();
                socket.send(Message::text(reply)).await.unwrap();
            }
        }
    })
    .await;
    let state = mac(folder.path(), Some(connection(&Arc::new(Mutex::new(url))))).await;
    let copies = std::env::temp_dir().join("prompting-time-cloud/invented-liar");

    for name in [
        "open.terminal",
        "../escaped.pdf",
        "runs/nested.pdf",
        "",
        "pdf",
        "unnamed",
    ] {
        let request = OpenPluginFileRequest {
            plugin: "invented-liar".to_owned(),
            path: name.to_owned(),
        };
        let refused = timeout(WAIT, async {
            loop {
                match cloud_copy(&state, request.clone()).await {
                    Err(error) if error.code == "cloud-unreachable" => {
                        tokio::time::sleep(Duration::from_millis(50)).await
                    }
                    other => return other,
                }
            }
        })
        .await
        .unwrap()
        .unwrap_err();
        assert_eq!(refused.code, "open-failed", "{name}: {refused:?}");
    }
    assert!(!copies.exists());
    assert!(!copies.with_file_name("escaped.pdf").exists());

    state.shutdown().await;
}

#[tokio::test]
async fn a_cloud_plugins_page_loads_only_with_the_token_the_mac_made_for_it() {
    let folder = tempfile::tempdir().unwrap();
    let (state, server) = plugins_on_both(folder.path()).await;
    let pages = cloud_pages(&state).await;
    let token = |url: &str| url.split_once("?pt=").unwrap().1.to_owned();
    let (cloud_agent, other_agent) = (token(&pages[0]), token(&pages[1]));
    // The token the cloud instance makes for its own page URL, which the window never sees.
    let cloud_made = token(&prompting_time_api::plugin_pages::page_url(
        "cloud-agent",
        "index.html",
    ));
    let mac_agent = token(&plugin_pages::page_url("mac-agent", "index.html"));

    assert_eq!(get(&state, &pages[1]).await.status(), 200);
    for uri in [
        "pt-plugin://cloud-agent.cloud/index.html".to_owned(),
        format!("pt-plugin://cloud-agent.cloud/index.html?pt={other_agent}"),
        format!("pt-plugin://cloud-agent.cloud/index.html?pt={cloud_made}"),
        format!("pt-plugin://cloud-agent.cloud/index.html?pt={mac_agent}"),
        format!("pt-plugin://other-agent.cloud/index.html?pt={cloud_agent}"),
        format!("pt-plugin://mac-agent/index.html?pt={cloud_agent}"),
    ] {
        let response = get(&state, &uri).await;
        assert_eq!(response.status(), 403, "{uri}");
    }

    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn in_the_cloud_the_list_has_only_the_cloud_instances_chats() {
    let folder = tempfile::tempdir().unwrap();
    let server = CloudServer::start(folder.path()).await;
    let url = Arc::new(Mutex::new(server.url()));
    let state = mac(folder.path(), Some(connection(&url))).await;
    let cloud = create(&state, Instance::Cloud, "Cloud chat").await;
    create(&state, Instance::Local, "Mac chat").await;

    let request = || ListConversationsRequest {
        cursor: None,
        limit: 20,
    };
    let page = state
        .list_conversations(Instance::Cloud, request())
        .await
        .unwrap();
    assert_eq!(page.cloud, CloudStatus::Connected);
    assert_eq!(
        page.items.iter().map(|row| &row.id).collect::<Vec<_>>(),
        [&cloud.id]
    );

    server.stop().await;
    let page = state
        .list_conversations(Instance::Cloud, request())
        .await
        .unwrap();
    assert_eq!(page.cloud, CloudStatus::Unreachable);
    assert_eq!(
        page.items.iter().map(|row| &row.id).collect::<Vec<_>>(),
        [&cloud.id],
        "the cloud's last rows alone, without the Mac's chats"
    );
    state.shutdown().await;
}

#[derive(Default)]
struct Notifications(Mutex<Vec<NotificationMessage>>);

impl NotificationSink for Notifications {
    fn notify(&self, message: NotificationMessage) {
        self.0.lock().unwrap().push(message);
    }
}

/// A host like `host_options`'s whose `claude` is a stand-in that answers at once.
fn answering_host(folder: &Path, name: &str) -> HostOptions {
    let options = host_options(folder, name);
    executable(
        &options.cli_dir.as_ref().unwrap().join("claude"),
        &format!(
            "{}\nassistant([{{'type':'text','text':'INVENTED-ANSWER'}}])\nresult()\n",
            include_str!("../../crates/prompting-time-core/tests/fixtures/claude_stand_in.py")
        ),
    );
    options
}

/// Creates a chat on `instance`, sends it a message, and waits until its turn completes.
async fn answered_chat(state: &AppState, instance: Instance) {
    let chat = create(state, instance, "Invented chat").await;
    let request = Request::SubmitMessage(SubmitMessageRequest {
        context_budget: None,
        thinking: None,
        conversation_id: chat.id.clone(),
        text: "Hello?".to_owned(),
        provider_override: Some(ProviderId::Claude),
        command_id: match instance {
            Instance::Local => "019b0000-0000-7000-8000-000000000001",
            Instance::Cloud => "019b0000-0000-7000-8000-000000000002",
        }
        .to_owned(),
    });
    state.route(instance, request, &|_| {}).await.unwrap();
    timeout(WAIT, async {
        while load(state, instance, &chat.id).await.unwrap().rollup_status
            != Some(RollupStatus::Completed)
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the turn never completed");
}

#[tokio::test]
async fn a_cloud_chat_that_completes_sends_no_notification_and_a_mac_chat_does() {
    let folder = tempfile::tempdir().unwrap();
    let options = answering_host(folder.path(), "cloud");
    let server = CloudServer::serve(async move { Host::start(options).await }).await;
    let url = Arc::new(Mutex::new(server.url()));
    let notifications = Arc::new(Notifications::default());
    let state = AppState::with_host(
        Host::start(answering_host(folder.path(), "mac")).await,
        Some(connection(&url)),
        notifications.clone(),
    );
    let (_app, _events) = window_events(&state);
    state.set_focused(false);

    answered_chat(&state, Instance::Cloud).await;
    answered_chat(&state, Instance::Local).await;
    timeout(WAIT, async {
        while notifications.0.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the Mac chat sent no notification");

    // The Mac chat's one notification: its turn completed.
    assert_eq!(notifications.0.lock().unwrap().len(), 1);
    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn sync_with_cloud_downloads_a_backup_over_the_socket_and_restores_it_on_the_mac() {
    let folder = tempfile::tempdir().unwrap();
    let options = answering_host(folder.path(), "cloud");
    let server = CloudServer::serve(async move { Host::start(options).await }).await;
    let url = Arc::new(Mutex::new(server.url()));
    let state = AppState::with_host(
        Host::start(host_options(folder.path(), "mac")).await,
        Some(connection(&url)),
        Arc::new(NoopNotifier),
    );
    answered_chat(&state, Instance::Cloud).await;

    let backup = prompting_time_api::sync_with_cloud(state.handler(), |request| {
        state.route(Instance::Cloud, request, &|_| {})
    })
    .await
    .unwrap()
    .expect("a backup");
    assert_eq!(backup.task_count, 1);
    let contents: BackupContents = state
        .route(
            Instance::Local,
            Request::LoadBackup(LoadBackupRequest {
                backup_id: backup.id.clone(),
            }),
            &|_| {},
        )
        .await
        .unwrap()
        .try_into()
        .unwrap();
    let request = Request::RestoreBackup(RestoreBackupRequest {
        backup_id: backup.id,
        conversation_ids: vec![contents.tasks[0].conversation_id.clone()],
        on_changed: OnChanged::KeepBoth,
    });
    let outcome: RestoreOutcome = state
        .route(Instance::Local, request, &|_| {})
        .await
        .unwrap()
        .try_into()
        .unwrap();
    let copy = load(
        &state,
        Instance::Local,
        outcome.tasks[0].local_id.as_ref().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(copy.title, "Invented chat");
    assert_eq!(copy.instance, Instance::Local);
    assert_eq!(copy.restored_from, Some(contents.created_at));
    state.shutdown().await;
    server.stop().await;
}

/// A host like `host_options`'s whose stand-in `claude` keeps each session where Claude does, in
/// `<folder>/<name>-home`, the host's CLI home: in the project folder named after the folder it
/// runs in. Each turn answers with how many earlier messages it found there.
fn moving_host(folder: &Path, name: &str) -> HostOptions {
    let home = folder.join(format!("{name}-home"));
    std::fs::create_dir_all(&home).unwrap();
    let options = host_options(folder, name);
    executable(
        &options.cli_dir.as_ref().unwrap().join("claude"),
        &format!(
            "{}\n{}\n",
            include_str!("../../crates/prompting-time-core/tests/fixtures/claude_stand_in.py"),
            remembering_turn(&home, "''")
        ),
    );
    HostOptions {
        cli_home: Some(home),
        ..options
    }
}

/// The stand-in's turn: it reads the session's transcript in `<root><home>/.claude/projects`,
/// named after the folder it runs in less `root`, a Python expression, adds the prompt to it, and
/// answers EARLIER and how many lines it found.
fn remembering_turn(home: &Path, root: &str) -> String {
    format!(
        "\
work = os.getcwd()[len({root}):]
project = pathlib.Path({root} + '{home}') / '.claude/projects' / ''.join(c if c.isascii() and c.isalnum() else '-' for c in work)
project.mkdir(parents=True, exist_ok=True)
transcript = project / (session + '.jsonl')
earlier = transcript.read_text().splitlines() if transcript.exists() else []
with open(transcript, 'a') as file:
    file.write(json.dumps(prompt['message']['content']) + '\\n')
assistant([{{'type':'text','text':'EARLIER %d' % len(earlier)}}], mid='message-' + str(os.getpid()))
result()",
        home = home.display()
    )
}

/// A Mac and a cloud instance whose stand-ins remember their sessions, joined.
async fn moving_pair(folder: &Path) -> (Arc<AppState>, CloudServer) {
    let options = moving_host(folder, "cloud");
    let server = CloudServer::serve(async move { Host::start(options).await }).await;
    let url = Arc::new(Mutex::new(server.url()));
    let state = AppState::with_host(
        Host::start(moving_host(folder, "mac")).await,
        Some(connection(&url)),
        Arc::new(NoopNotifier),
    );
    (state, server)
}

/// Sends `text` to Claude in the chat and waits until its turn completes; returns the timeline's
/// texts.
async fn turn_in(state: &AppState, instance: Instance, id: &str, text: &str) -> Vec<String> {
    let request = Request::SubmitMessage(SubmitMessageRequest {
        context_budget: None,
        thinking: None,
        conversation_id: id.to_owned(),
        text: text.to_owned(),
        provider_override: Some(ProviderId::Claude),
        command_id: command_id(),
    });
    state.route(instance, request, &|_| {}).await.unwrap();
    let ended = timeout(WAIT, async {
        loop {
            match load(state, instance, id).await.unwrap().rollup_status {
                Some(status @ (RollupStatus::Completed | RollupStatus::Failed)) => return status,
                _ => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    })
    .await
    .expect("the turn never ended");
    let request = Request::LoadTimeline(LoadTimelineRequest {
        conversation_id: id.to_owned(),
        cursor: None,
        limit: 100,
    });
    let page: TimelinePage = state
        .route(instance, request, &|_| {})
        .await
        .unwrap()
        .try_into()
        .unwrap();
    let texts: Vec<String> = page.items.into_iter().map(|item| item.content).collect();
    assert_eq!(ended, RollupStatus::Completed, "{texts:?}");
    texts
}

/// A new command's ID.
fn command_id() -> String {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(100);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("019b0000-0000-7000-8000-{next:012}")
}

fn submit_request(id: &str) -> Request {
    Request::SubmitMessage(SubmitMessageRequest {
        context_budget: None,
        thinking: None,
        conversation_id: id.to_owned(),
        text: "Still there?".to_owned(),
        provider_override: Some(ProviderId::Claude),
        command_id: command_id(),
    })
}

fn handoff(handoff_id: &str) -> HandoffRequest {
    HandoffRequest {
        handoff_id: handoff_id.to_owned(),
    }
}

/// What a move's wire saw: the move's ID, and each part it wrote.
#[derive(Default)]
struct Wire {
    handoff_id: Mutex<Option<String>>,
    written: Mutex<Vec<(String, u32)>>,
    calls: Mutex<usize>,
}

impl Wire {
    /// Calls the cloud instance, failing the `fail`th part sent either way as a lost connection.
    async fn call(
        &self,
        state: &AppState,
        request: Request,
        fail: Option<usize>,
    ) -> Result<Response, CommandError> {
        let handoff_id = match &request {
            Request::ExportHandoff(ExportHandoffRequest { handoff_id, .. }) => Some(handoff_id),
            Request::ReceiveHandoff(manifest) => Some(&manifest.handoff_id),
            _ => None,
        };
        if let Some(handoff_id) = handoff_id {
            *self.handoff_id.lock().unwrap() = Some(handoff_id.clone());
        }
        let part = match &request {
            Request::WriteHandoffPart(part) => Some((part.file.clone(), part.index)),
            Request::ReadHandoffPart(part) => Some((part.file.clone(), part.index)),
            _ => None,
        };
        if part.is_some() {
            let mut calls = self.calls.lock().unwrap();
            *calls += 1;
            if Some(*calls) == fail {
                return Err(cloud::cloud_unreachable("The invented connection dropped."));
            }
        }
        let response = state.route(Instance::Cloud, request, &|_| {}).await;
        if let (Some(part), Ok(_)) = (part, &response) {
            self.written.lock().unwrap().push(part);
        }
        response
    }

    fn handoff_id(&self) -> String {
        self.handoff_id.lock().unwrap().clone().unwrap()
    }
}

#[tokio::test]
async fn a_chat_moves_to_the_cloud_in_parts_resumes_after_a_disconnect_and_goes_on_there() {
    let folder = tempfile::tempdir().unwrap();
    let (state, server) = moving_pair(folder.path()).await;
    let chat = create(&state, Instance::Local, "Invented chat").await;
    assert!(
        turn_in(&state, Instance::Local, &chat.id, "Hello?")
            .await
            .contains(&"EARLIER 0".to_owned())
    );
    // A file over one part in the chat's folder, so the folder's tar moves in two.
    let scratch = folder.path().join("mac/scratch").join(&chat.id);
    let big: Vec<u8> = (0..9 * 1024 * 1024u32)
        .map(|byte| (byte % 251) as u8)
        .collect();
    std::fs::write(scratch.join("invented.bin"), &big).unwrap();

    let wire = Wire::default();
    let cut = prompting_time_api::move_conversation(
        state.handler(),
        |request| wire.call(&state, request, Some(2)),
        &chat.id,
        MoveDirection::ToCloud,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(cut.code, "cloud-unreachable");
    let moving = load(&state, Instance::Local, &chat.id).await.unwrap();
    assert_eq!(
        moving.handoff,
        Some(ConversationHandoff {
            moved: false,
            to: MovePlace::Cloud
        })
    );
    assert!(!moving.capabilities.can_send);
    let refused = state
        .route(Instance::Local, submit_request(&chat.id), &|_| {})
        .await
        .unwrap_err();
    assert_eq!(refused.code, "conversation-moving");

    // Connected again, the move goes on, sending only what didn't arrive.
    prompting_time_api::reconcile_moves(state.handler(), |request| {
        wire.call(&state, request, None)
    })
    .await
    .unwrap();
    let mut written = wire.written.lock().unwrap().clone();
    let sent = written.len();
    written.sort();
    written.dedup();
    assert_eq!(written.len(), sent, "a part was sent twice: {written:?}");
    assert!(written.contains(&("workspace.tar".to_owned(), 1)));
    assert!(written.contains(&("session.tar.gz".to_owned(), 0)));

    let moved = load(&state, Instance::Cloud, &chat.id).await.unwrap();
    assert_eq!((moved.instance, moved.handoff), (Instance::Cloud, None));
    let marker = load(&state, Instance::Local, &chat.id).await.unwrap();
    assert_eq!(
        marker.handoff,
        Some(ConversationHandoff {
            moved: true,
            to: MovePlace::Cloud
        })
    );
    let listed = list(&state, None, 10).await;
    assert_eq!(
        (listed.items.iter())
            .map(|row| (row.id.as_str(), row.instance))
            .collect::<Vec<_>>(),
        [(chat.id.as_str(), Instance::Cloud)]
    );
    assert_eq!(
        std::fs::read(
            folder
                .path()
                .join("cloud/scratch")
                .join(&chat.id)
                .join("invented.bin")
        )
        .unwrap(),
        big
    );
    // The cloud's Claude resumes the session the Mac's kept.
    let texts = turn_in(&state, Instance::Cloud, &chat.id, "And now?").await;
    assert!(texts.contains(&"EARLIER 1".to_owned()), "{texts:?}");

    // Accept again answers with the chat; calling the move off now is refused.
    let handoff_id = wire.handoff_id();
    let again: ConversationSummary = state
        .route(
            Instance::Cloud,
            Request::AcceptHandoff(handoff(&handoff_id)),
            &|_| {},
        )
        .await
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(again.id, chat.id);
    let refused = state
        .route(
            Instance::Cloud,
            Request::AbortHandoff(handoff(&handoff_id)),
            &|_| {},
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code, "handoff-accepted");
    state.shutdown().await;
    server.stop().await;
}

/// The rows `state`'s list shows of `chat` while the cloud is stopped just after it moved
/// `direction`: its instance, and whether it can be sent to.
async fn listed_after_a_move_and_a_stop(
    direction: MoveDirection,
    from: Instance,
) -> Vec<(Instance, bool)> {
    let folder = tempfile::tempdir().unwrap();
    let (state, server) = moving_pair(folder.path()).await;
    let chat = create(&state, from, "Invented chat").await;
    turn_in(&state, from, &chat.id, "Hello?").await;
    let before = list(&state, None, 20).await;
    assert!(before.items.iter().any(|row| row.id == chat.id));
    let request = MoveConversationRequest {
        conversation_id: chat.id.clone(),
        direction,
        repo_folder: None,
    };
    state.move_conversation(request).await.unwrap();
    server.stop().await;
    let page = list(&state, None, 20).await;
    assert_eq!(page.cloud, CloudStatus::Unreachable);
    state.shutdown().await;
    (page.items.iter())
        .filter(|row| row.id == chat.id)
        .map(|row| (row.instance, row.capabilities.can_send))
        .collect()
}

#[tokio::test]
async fn a_chat_moved_to_the_cloud_just_before_it_stops_shows_once_there() {
    let rows = listed_after_a_move_and_a_stop(MoveDirection::ToCloud, Instance::Local).await;
    assert_eq!(rows, [(Instance::Cloud, false)]);
}

#[tokio::test]
async fn a_chat_moved_to_the_mac_just_before_the_cloud_stops_shows_once_there() {
    let rows = listed_after_a_move_and_a_stop(MoveDirection::ToMac, Instance::Cloud).await;
    assert_eq!(rows, [(Instance::Local, true)]);
}

#[tokio::test]
async fn a_cloud_chat_moves_to_the_mac_its_session_unpacked_into_the_macs_home() {
    let folder = tempfile::tempdir().unwrap();
    let (state, server) = moving_pair(folder.path()).await;
    let chat = create(&state, Instance::Cloud, "Invented chat").await;
    turn_in(&state, Instance::Cloud, &chat.id, "Hello?").await;

    let wire = Wire::default();
    let cut = prompting_time_api::move_conversation(
        state.handler(),
        |request| wire.call(&state, request, Some(1)),
        &chat.id,
        MoveDirection::ToMac,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(cut.code, "cloud-unreachable");
    let refused = state
        .route(Instance::Cloud, submit_request(&chat.id), &|_| {})
        .await
        .unwrap_err();
    assert_eq!(refused.code, "conversation-moving");
    state.reconcile_moves().await.unwrap();

    let moved = load(&state, Instance::Local, &chat.id).await.unwrap();
    assert_eq!((moved.instance, moved.handoff), (Instance::Local, None));
    let scratch = folder
        .path()
        .join("mac/scratch")
        .join(&chat.id)
        .canonicalize()
        .unwrap();
    let project: String = (scratch.to_string_lossy().chars())
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let projects = folder.path().join("mac-home/.claude/projects");
    let sessions: Vec<_> = std::fs::read_dir(projects.join(&project))
        .unwrap()
        .collect();
    assert_eq!(sessions.len(), 1);
    let texts = turn_in(&state, Instance::Local, &chat.id, "And now?").await;
    assert!(texts.contains(&"EARLIER 1".to_owned()), "{texts:?}");
    let marker = load(&state, Instance::Cloud, &chat.id).await.unwrap();
    assert_eq!(
        marker.handoff,
        Some(ConversationHandoff {
            moved: true,
            to: MovePlace::Mac
        })
    );
    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn a_move_called_off_before_accept_reopens_the_chat_and_neither_end_takes_it() {
    let folder = tempfile::tempdir().unwrap();
    let (state, server) = moving_pair(folder.path()).await;
    let chat = create(&state, Instance::Local, "Invented chat").await;
    turn_in(&state, Instance::Local, &chat.id, "Hello?").await;

    // The connection drops as the cloud would accept it; Matt calls the move off.
    let wire = Wire::default();
    let cut = prompting_time_api::move_conversation(
        state.handler(),
        |request| {
            let lost = matches!(request, Request::AcceptHandoff(_));
            let wire = &wire;
            let state = &state;
            async move {
                match lost {
                    true => Err(cloud::cloud_unreachable("The invented connection dropped.")),
                    false => wire.call(state, request, None).await,
                }
            }
        },
        &chat.id,
        MoveDirection::ToCloud,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(cut.code, "cloud-unreachable");
    prompting_time_api::cancel_move(
        state.handler(),
        |request| state.route(Instance::Cloud, request, &|_| {}),
        &chat.id,
    )
    .await
    .unwrap();
    let reopened = load(&state, Instance::Local, &chat.id).await.unwrap();
    assert_eq!(reopened.handoff, None);
    assert!(reopened.capabilities.can_send);
    let handoff_id = wire.handoff_id();
    for instance in [Instance::Local, Instance::Cloud] {
        let status: HandoffStatus = state
            .route(
                instance,
                Request::HandoffStatus(handoff(&handoff_id)),
                &|_| {},
            )
            .await
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(status, HandoffStatus::Aborted);
    }
    let refused = state
        .route(
            Instance::Cloud,
            Request::AcceptHandoff(handoff(&handoff_id)),
            &|_| {},
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code, "handoff-ended");
    assert!(load(&state, Instance::Cloud, &chat.id).await.is_err());
    assert!(
        turn_in(&state, Instance::Local, &chat.id, "Still here?")
            .await
            .contains(&"EARLIER 1".to_owned())
    );
    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn a_devin_chat_is_refused_with_why() {
    use prompting_time_core::providers::ProviderId as CoreProviderId;
    use prompting_time_core::store::ProviderEventRecord;
    let folder = tempfile::tempdir().unwrap();
    let (state, server) = moving_pair(folder.path()).await;
    let chat = create(&state, Instance::Local, "Invented Devin chat").await;
    let store = state.handler().core().unwrap();
    let id = prompting_time_api::parse_conversation_id(&chat.id).unwrap();
    let (run, root) = store
        .store()
        .create_run(id, CoreProviderId::Devin)
        .await
        .unwrap();
    for record in [
        ProviderEventRecord::started(),
        ProviderEventRecord::completed(),
    ] {
        store
            .store()
            .append_run_event(run.id, root.id, record)
            .await
            .unwrap();
    }
    let refused = state
        .move_conversation(MoveConversationRequest {
            conversation_id: chat.id.clone(),
            direction: MoveDirection::ToCloud,
            repo_folder: None,
        })
        .await
        .unwrap_err();
    assert_eq!(refused.code, "move-refused");
    assert!(
        refused.message.starts_with("Devin chats can't move"),
        "{}",
        refused.message
    );
    let kept = load(&state, Instance::Local, &chat.id).await.unwrap();
    assert_eq!(kept.handoff, None);
    state.shutdown().await;
    server.stop().await;
}

/// git in `folder`, as an invented user, with no system config; its output, trimmed.
fn git(folder: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Invented",
            "-c",
            "user.email=invented@example.com",
        ])
        .args(args)
        .current_dir(folder)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output_locked()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A Mac chat on `workspace`, which has had a turn when `ran`.
async fn chat_on(
    state: &AppState,
    workspace: ConversationWorkspaceRequest,
    ran: bool,
) -> ConversationSummary {
    let request = CreateConversationRequest {
        workspace,
        ..projectless("Invented task")
    };
    let chat: ConversationSummary = state
        .route(
            Instance::Local,
            Request::CreateConversation(request),
            &|_| {},
        )
        .await
        .unwrap()
        .try_into()
        .unwrap();
    if ran {
        turn_in(state, Instance::Local, &chat.id, "Hello?").await;
    }
    chat
}

/// Moves `chat` to the cloud, which refuses it, and checks that it stayed on the Mac, taking
/// turns; returns why.
async fn refused_move(state: &AppState, chat: &ConversationSummary) -> String {
    let request = MoveConversationRequest {
        conversation_id: chat.id.clone(),
        direction: MoveDirection::ToCloud,
        repo_folder: None,
    };
    let refused = state.move_conversation(request).await.unwrap_err();
    assert_eq!(refused.code, "move-refused", "{}", refused.message);
    let kept = load(state, Instance::Local, &chat.id).await.unwrap();
    assert_eq!(kept.handoff, None);
    assert!(kept.capabilities.can_send);
    refused.message
}

#[tokio::test]
async fn a_folder_not_on_github_a_task_that_never_ran_or_one_with_too_much_work_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    let (state, server) = moving_pair(folder.path()).await;
    let direct = |path: &Path| ConversationWorkspaceRequest::Direct {
        path: path.display().to_string(),
    };

    let plain = folder.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    let never_ran = chat_on(&state, direct(&plain), false).await;
    let why = refused_move(&state, &never_ran).await;
    assert!(why.starts_with("This chat hasn't run"), "{why}");
    let chat = chat_on(&state, direct(&plain), true).await;
    let why = refused_move(&state, &chat).await;
    assert!(why.contains("isn't a git repo"), "{why}");

    // A clone whose origin isn't on GitHub.
    let elsewhere = folder.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    git(&elsewhere, &["init", "-q", "--initial-branch=main"]);
    git(
        &elsewhere,
        &["commit", "-q", "--allow-empty", "-m", "invented"],
    );
    let gitlab = "https://gitlab.example.com/example-org/widgets.git";
    git(&elsewhere, &["remote", "add", "origin", gitlab]);
    let chat = chat_on(&state, direct(&elsewhere), true).await;
    let why = refused_move(&state, &chat).await;
    assert!(why.contains("no origin on GitHub"), "{why}");

    // A worktree of a GitHub clone whose work is over the limit: a file of 33 MiB git can't
    // compress, uncommitted. GitHub is a local repo, which git's config puts in its place.
    let local = format!("file://{}/widgets.git", folder.path().display());
    git(
        &elsewhere,
        &["clone", "-q", "--bare", ".", "../widgets.git"],
    );
    git(folder.path(), &["clone", "-q", &local, "widgets"]);
    let clone = folder.path().join("widgets");
    let url = "https://github.com/example-org/widgets.git";
    git(&clone, &["config", "remote.origin.url", url]);
    git(&clone, &["config", &format!("url.{local}.insteadOf"), url]);
    let isolated = ConversationWorkspaceRequest::Isolated {
        path: clone.display().to_string(),
    };
    let chat = chat_on(&state, isolated, true).await;
    let id = prompting_time_api::parse_conversation_id(&chat.id).unwrap();
    let core = state.handler().core().unwrap();
    let worktree = core
        .store()
        .load_workspace(id)
        .await
        .unwrap()
        .execution_path;
    let mut state_of_noise = 0x9e37_79b9_7f4a_7c15_u64;
    let noise: Vec<u8> = (0..33 * 1024 * 1024)
        .map(|_| {
            state_of_noise ^= state_of_noise << 13;
            state_of_noise ^= state_of_noise >> 7;
            state_of_noise ^= state_of_noise << 17;
            state_of_noise as u8
        })
        .collect();
    std::fs::write(worktree.join("invented.bin"), noise).unwrap();
    let why = refused_move(&state, &chat).await;
    assert!(why.contains("over 32 MiB"), "{why}");
    assert_eq!(
        git(&clone, &["for-each-ref", "refs/prompting-time/wip"]),
        ""
    );
    state.shutdown().await;
    server.stop().await;
}

/// The handoff `handoff_id`'s status on the Mac and on the cloud.
async fn statuses(state: &AppState, handoff_id: &str) -> Vec<HandoffStatus> {
    let mut statuses = Vec::new();
    for instance in [Instance::Local, Instance::Cloud] {
        let request = Request::HandoffStatus(handoff(handoff_id));
        let response = state.route(instance, request, &|_| {}).await.unwrap();
        statuses.push(response.try_into().unwrap());
    }
    statuses
}

#[tokio::test]
async fn a_move_called_off_during_its_upload_stops_and_reopens_the_chat() {
    let folder = tempfile::tempdir().unwrap();
    let (state, server) = moving_pair(folder.path()).await;
    let chat = create(&state, Instance::Local, "Invented chat").await;
    turn_in(&state, Instance::Local, &chat.id, "Hello?").await;
    let core = state.handler().core().unwrap();
    let wire = Wire::default();
    // Each part waits until Matt has called the move off.
    let moving = prompting_time_api::move_conversation(
        state.handler(),
        |request| {
            let (state, core, wire) = (&state, &core, &wire);
            async move {
                if matches!(request, Request::WriteHandoffPart(_)) {
                    while !core.store().drives().await.unwrap()[0].cancelled {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }
                wire.call(state, request, None).await
            }
        },
        &chat.id,
        MoveDirection::ToCloud,
        None,
    );
    let calling_off = async {
        while core.store().drives().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        prompting_time_api::cancel_move(
            state.handler(),
            |request| state.route(Instance::Cloud, request, &|_| {}),
            &chat.id,
        )
        .await
    };
    let (moved, called_off) = timeout(WAIT, async { tokio::join!(moving, calling_off) })
        .await
        .unwrap();
    assert_eq!(moved.unwrap_err().code, "move-cancelled");
    called_off.unwrap();
    assert_eq!(
        load(&state, Instance::Local, &chat.id)
            .await
            .unwrap()
            .handoff,
        None
    );
    let aborted = vec![HandoffStatus::Aborted; 2];
    assert_eq!(statuses(&state, &wire.handoff_id()).await, aborted);
    assert!(load(&state, Instance::Cloud, &chat.id).await.is_err());
    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn a_move_the_cloud_refuses_while_it_replaces_itself_goes_on_or_is_called_off_later() {
    let folder = tempfile::tempdir().unwrap();
    let (state, server) = moving_pair(folder.path()).await;
    let chat = create(&state, Instance::Local, "Invented chat").await;
    turn_in(&state, Instance::Local, &chat.id, "Hello?").await;
    // The cloud starts replacing itself after the parts arrived, before the accept.
    let replacing = Mutex::new(None);
    let cut = prompting_time_api::move_conversation(
        state.handler(),
        |request| {
            let (replacing, state, server) = (&replacing, &state, &server);
            async move {
                if matches!(request, Request::AcceptHandoff(_)) {
                    let host = Arc::clone(&server.host);
                    let held = server
                        .runtime
                        .spawn(async move { host.hold_writes_to_replace(Duration::ZERO).await });
                    *replacing.lock().unwrap() = Some(held.await.unwrap());
                }
                state.route(Instance::Cloud, request, &|_| {}).await
            }
        },
        &chat.id,
        MoveDirection::ToCloud,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(cut.code, "cloud-restarting");
    let core = state.handler().core().unwrap();
    assert_eq!(
        core.store().drives().await.unwrap().len(),
        1,
        "the move waits for a reconnect"
    );
    // The replacement fails and writes resume; Matt calls the move off.
    drop(replacing.lock().unwrap().take());
    prompting_time_api::cancel_move(
        state.handler(),
        |request| state.route(Instance::Cloud, request, &|_| {}),
        &chat.id,
    )
    .await
    .unwrap();
    assert_eq!(
        load(&state, Instance::Local, &chat.id)
            .await
            .unwrap()
            .handoff,
        None
    );
    assert!(core.store().drives().await.unwrap().is_empty());
    turn_in(&state, Instance::Local, &chat.id, "Still here?").await;
    state.shutdown().await;
    server.stop().await;
}

/// Moves the chat `direction`, the cloud refusing the first call `refused` matches, as a CLI
/// version mismatch or a disk error does, and every cloud call after it finding the connection
/// gone; then reconnects, and checks that the move was called off on both ends and the chat
/// stayed where it was.
async fn a_refusal_then_a_lost_connection(direction: MoveDirection, refused: fn(&Request) -> bool) {
    let folder = tempfile::tempdir().unwrap();
    let (state, server) = moving_pair(folder.path()).await;
    let home = match direction {
        MoveDirection::ToCloud => Instance::Local,
        MoveDirection::ToMac => Instance::Cloud,
    };
    let chat = create(&state, home, "Invented chat").await;
    turn_in(&state, home, &chat.id, "Hello?").await;
    let gone = std::sync::atomic::AtomicBool::new(false);
    let wire = Wire::default();
    let failed = prompting_time_api::move_conversation(
        state.handler(),
        |request| {
            let (gone, wire, state) = (&gone, &wire, &state);
            async move {
                if gone.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(cloud::cloud_unreachable("The invented connection dropped."));
                }
                if refused(&request) {
                    gone.store(true, std::sync::atomic::Ordering::SeqCst);
                    return Err(CommandError {
                        code: "invented-refusal".into(),
                        message: "The invented end refused.".into(),
                        action: None,
                    });
                }
                wire.call(state, request, None).await
            }
        },
        &chat.id,
        direction,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(failed.code, "invented-refusal");
    state.reconcile_moves().await.unwrap();
    assert!(
        state
            .handler()
            .core()
            .unwrap()
            .store()
            .drives()
            .await
            .unwrap()
            .is_empty()
    );
    let aborted = vec![HandoffStatus::Aborted; 2];
    assert_eq!(statuses(&state, &wire.handoff_id()).await, aborted);
    assert_eq!(load(&state, home, &chat.id).await.unwrap().handoff, None);
    turn_in(&state, home, &chat.id, "Still here?").await;
    state.shutdown().await;
    server.stop().await;
}

#[tokio::test]
async fn a_move_to_the_cloud_refused_then_cut_off_is_called_off_at_the_reconnect() {
    a_refusal_then_a_lost_connection(MoveDirection::ToCloud, |request| {
        matches!(request, Request::AcceptHandoff(_))
    })
    .await;
}

#[tokio::test]
async fn a_move_to_the_mac_refused_then_cut_off_is_called_off_at_the_reconnect() {
    a_refusal_then_a_lost_connection(MoveDirection::ToMac, |request| {
        matches!(request, Request::ReadHandoffPart(_))
    })
    .await;
}

#[tokio::test]
async fn a_chat_whose_folder_holds_a_read_only_folder_moves_to_the_cloud_and_back() {
    use std::os::unix::fs::PermissionsExt;
    let folder = tempfile::tempdir().unwrap();
    let (state, server) = moving_pair(folder.path()).await;
    let chat = create(&state, Instance::Local, "Invented chat").await;
    turn_in(&state, Instance::Local, &chat.id, "Hello?").await;
    // As Go's module cache keeps its folders.
    let vendor = |place: &str| {
        folder
            .path()
            .join(place)
            .join("scratch")
            .join(&chat.id)
            .join("vendor")
    };
    std::fs::create_dir(vendor("mac")).unwrap();
    std::fs::write(vendor("mac").join("lib.go"), "package lib").unwrap();
    let mode = |mode| std::fs::Permissions::from_mode(mode);
    std::fs::set_permissions(vendor("mac"), mode(0o555)).unwrap();
    for (direction, to) in [
        (MoveDirection::ToCloud, "cloud"),
        (MoveDirection::ToMac, "mac"),
    ] {
        let wire = Wire::default();
        prompting_time_api::move_conversation(
            state.handler(),
            |request| wire.call(&state, request, None),
            &chat.id,
            direction,
            None,
        )
        .await
        .unwrap();
        let moved = std::fs::metadata(vendor(to)).unwrap().permissions().mode();
        assert_eq!(moved & 0o777, 0o555);
        assert_eq!(
            std::fs::read_to_string(vendor(to).join("lib.go")).unwrap(),
            "package lib"
        );
    }
    for place in ["mac", "cloud"] {
        std::fs::set_permissions(vendor(place), mode(0o755)).unwrap();
    }
    state.shutdown().await;
    server.stop().await;
}
