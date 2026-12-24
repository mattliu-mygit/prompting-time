use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use prompting_time_api::{
    AppInvalidation, CloudStatus, CommandError, ConversationCapabilities, ConversationPage,
    ConversationSummary, Handler, Host, HostEvent, HostOptions, Instance, ListConversationsRequest,
    MoveConversationRequest, MoveDirection, Request, Response, StartupDiagnostic,
    parse_conversation_id,
};
use prompting_time_core::ai_config::AiConfig;
use prompting_time_core::app::{ConversationOverview, PromptingTime};
use prompting_time_core::domain::{ConversationId, RollupStatus};
use prompting_time_core::plugins::{PluginHost, PluginHostConfig};
use prompting_time_core::providers::provider_command;
use prompting_time_core::runtime::MAX_CONCURRENT_ROOT_RUNS;
use prompting_time_core::store::{conversation_list_after, conversation_list_cursor};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Runtime};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;

use crate::cloud::{self, CloudConnection, PtCloud};
use crate::commands::{APP_EVENT_NAME, AppEvent};
use crate::plugin_pages::cloud_page_url;
use prompting_time_core::spawn::TokioSpawn;

const NOTIFICATION_RESYNC_PAGE_SIZE: u32 = 200;
/// How long the merged list waits for the cloud instance's page before listing without it.
const CLOUD_LIST_TIMEOUT: Duration = Duration::from_secs(5);

/// A connection to the cloud instance, and the changes it receives until the window's event
/// forwarding takes them.
pub(crate) type Cloud = (CloudConnection, mpsc::UnboundedReceiver<HostEvent>);

pub struct AppState {
    host: Host,
    /// None when config.json names no cloud instance.
    cloud: Option<CloudConnection>,
    cloud_events: Mutex<Option<mpsc::UnboundedReceiver<HostEvent>>>,
    event_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    focused: AtomicBool,
    notifications: Mutex<NotificationTracker>,
    /// The cloud instance's last answer to each read of its chats this run, by the request: what
    /// the Mac shows of them, read-only, while the cloud is unreachable. Kept in memory for every
    /// chat Matt opened, which a long run with many cloud chats would grow; cap it if that shows.
    last_reads: Mutex<HashMap<String, Response>>,
    /// The cloud's root chats its list pages gave this run, by id, each where a move left it:
    /// what a list of them shows, read-only, from any cursor, while the cloud is unreachable; None
    /// until it first lists.
    cloud_rows: Mutex<Option<HashMap<String, ConversationSummary>>>,
    /// The chat each move to the Mac this run is of, by the move's ID, so its row leaves
    /// `cloud_rows` once the cloud finishes the move.
    moving_to_mac: Mutex<HashMap<String, String>>,
    /// Woken when the cloud's secrets change or the connection is made, so this Mac refreshes the
    /// due ones it approved (`crate::secrets::run`).
    secrets_wake: Arc<tokio::sync::Notify>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct NotificationMessage {
    title: String,
    body: String,
}

pub(crate) trait NotificationSink: Send + Sync {
    fn notify(&self, message: NotificationMessage);
}

pub(crate) struct TauriNotifier {
    app: AppHandle,
    permission_requested: AtomicBool,
}

impl TauriNotifier {
    pub(crate) fn new(app: AppHandle) -> Self {
        Self {
            app,
            permission_requested: AtomicBool::new(false),
        }
    }
}

impl NotificationSink for TauriNotifier {
    fn notify(&self, message: NotificationMessage) {
        if !self.permission_requested.swap(true, Ordering::AcqRel) {
            let _ = self.app.notification().request_permission();
        }
        let _ = self
            .app
            .notification()
            .builder()
            .title(message.title)
            .body(message.body)
            .show();
    }
}

pub(crate) struct NoopNotifier;

impl NotificationSink for NoopNotifier {
    fn notify(&self, _message: NotificationMessage) {}
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NotificationStatus {
    Active,
    NeedsAttention,
    Completed,
    Failed,
    Interrupted,
}

impl NotificationStatus {
    fn body(self) -> Option<&'static str> {
        match self {
            Self::NeedsAttention => Some("Needs attention"),
            Self::Completed => Some("Completed"),
            Self::Failed => Some("Failed"),
            Self::Active | Self::Interrupted => None,
        }
    }
}

struct NotificationTracker {
    notifier: Arc<dyn NotificationSink>,
    observed: HashMap<ConversationId, NotificationStatus>,
}

impl NotificationTracker {
    fn new(notifier: Arc<dyn NotificationSink>) -> Self {
        Self {
            notifier,
            observed: HashMap::new(),
        }
    }

    fn observe(
        &mut self,
        conversation_id: ConversationId,
        status: NotificationStatus,
        focused: bool,
    ) {
        let previous = self.observed.insert(conversation_id, status);
        if focused || previous == Some(status) {
            return;
        }
        if let Some(body) = status.body() {
            self.notifier.notify(NotificationMessage {
                title: "Prompting Time".to_owned(),
                body: body.to_owned(),
            });
        }
    }

    fn forget(&mut self, conversation_id: ConversationId) {
        self.observed.remove(&conversation_id);
    }
}

impl AppState {
    /// The Mac's instance on `app_data_dir`, joined with the cloud instance config.json names,
    /// which `pt_cloud` finds on CoreWeave when config.json gives its tag.
    pub(crate) async fn new(
        app_data_dir: PathBuf,
        pt_cloud: PtCloud,
        notifier: Arc<dyn NotificationSink>,
    ) -> Arc<Self> {
        let cloud = AiConfig::load(&app_data_dir)
            .ok()
            .and_then(|config| config.cloud().cloned())
            .map(|location| cloud::connect_to(location, pt_cloud, cloud::bearer_token));
        let host = Host::start(HostOptions {
            data_dir: app_data_dir,
            plugin_state_dir: PluginHostConfig::state_home_from_environment(),
            plugin_cache_dir: PluginHostConfig::cache_home_from_environment(),
            withheld_variables: &[],
            plugin_users: false,
            forge_key_file: None,
            storage_helper: None,
            max_root_runs: MAX_CONCURRENT_ROOT_RUNS,
            codex_signed_in: codex_login_status().await.ok(),
            cli_dir: None,
            claude_health: None,
            sandboxes: None,
            cli_home: None,
            forge: None,
        })
        .await;
        Self::with_host(host, cloud, notifier)
    }

    pub fn failed(diagnostic: StartupDiagnostic, plugins: Option<PluginHost>) -> Arc<Self> {
        Self::with_host(
            Host::failed(diagnostic, plugins),
            None,
            Arc::new(NoopNotifier),
        )
    }

    /// A state without conversations whose execution settings use `execution`, for tests of the
    /// commands that read and change them.
    #[cfg(test)]
    pub(crate) fn for_execution_tests(
        plugins: Option<PluginHost>,
        execution: prompting_time_core::execution::Execution,
    ) -> Arc<Self> {
        Self::with_host(
            Host::new(Handler::new(None, Vec::new(), None, plugins, Ok(execution))),
            None,
            Arc::new(NoopNotifier),
        )
    }

    pub(crate) fn with_host(
        host: Host,
        cloud: Option<Cloud>,
        notifier: Arc<dyn NotificationSink>,
    ) -> Arc<Self> {
        let (cloud, cloud_events) = cloud.unzip();
        Arc::new(Self {
            host,
            cloud,
            cloud_events: Mutex::new(cloud_events),
            event_task: Mutex::new(None),
            focused: AtomicBool::new(true),
            notifications: Mutex::new(NotificationTracker::new(notifier)),
            last_reads: Mutex::default(),
            cloud_rows: Mutex::default(),
            moving_to_mac: Mutex::default(),
            secrets_wake: Arc::default(),
        })
    }

    pub fn handler(&self) -> &Handler {
        self.host.handler()
    }

    pub(crate) fn cloud_connected(&self) -> bool {
        self.cloud
            .as_ref()
            .is_some_and(CloudConnection::is_connected)
    }

    /// Wakes this Mac's refresh of the secrets it makes, as a change of them does.
    pub(crate) fn wake_secrets(&self) {
        self.secrets_wake.notify_one();
    }

    /// Runs `request` on `instance`, passing `progress` each line a plugin action reports. The
    /// cloud instance's tasks in its response are named Cloud, and its plugins' pages get URLs
    /// this Mac makes the tokens of. A read of the cloud's chats it can't reach answers what the
    /// same read last did this run, its chats read-only (`last_read`), and a list what its pages
    /// gave this run (`kept_cloud_rows`).
    pub async fn route(
        &self,
        instance: Instance,
        request: Request,
        progress: &(dyn Fn(String) + Sync),
    ) -> Result<Response, CommandError> {
        let cloud = match instance {
            Instance::Local => return self.handler().handle(request, progress).await,
            Instance::Cloud => self.cloud.as_ref().ok_or_else(|| {
                cloud::cloud_unreachable("No cloud instance is set up in config.json.")
            })?,
        };
        let read = reads_chats(&request).then(|| request_key(&request));
        let told = Told::of(&request);
        let mut response = match cloud.call(request, progress).await {
            Ok(response) => response,
            Err(error) if matches!(&*error.code, "cloud-unreachable" | "outcome-unknown") => {
                let kept = match told {
                    Some(Told::Listed(list)) => {
                        self.kept_cloud_rows(&list).map(Response::ConversationPage)
                    }
                    _ => read.and_then(|key| self.last_read(&key)),
                };
                return kept.ok_or(error);
            }
            Err(error) => return Err(error),
        };
        match &mut response {
            Response::ConversationSummary(summary) => summary.instance = Instance::Cloud,
            Response::ConversationPage(page) => {
                page.items
                    .iter_mut()
                    .for_each(|summary| summary.instance = Instance::Cloud);
            }
            Response::ConversationPath(path) => {
                path.items
                    .iter_mut()
                    .for_each(|summary| summary.instance = Instance::Cloud);
            }
            Response::ArchivedConversationPage(page) => {
                page.items
                    .iter_mut()
                    .for_each(|archived| archived.instance = Instance::Cloud);
            }
            Response::Plugin(plugin) => {
                plugin.page_url = cloud_page_url(&plugin.name, &plugin.page_url);
            }
            Response::Plugins(plugins) => plugins.iter_mut().for_each(|plugin| {
                plugin.page_url = cloud_page_url(&plugin.name, &plugin.page_url);
            }),
            _ => {}
        }
        if let Response::Secrets(view) = &mut response {
            crate::secrets::mark_approved(self.handler().core()?.store(), view).await?;
        }
        if let Some(key) = read {
            let mut last_reads = self.last_reads.lock().unwrap_or_else(|e| e.into_inner());
            last_reads.insert(key, response.clone());
        }
        if let Some(told) = told {
            self.keep_cloud_rows(told, &response);
        }
        Ok(response)
    }

    /// Keeps what the cloud's `response` to a request that `told` of its root chats says: a page
    /// it listed stands for the span of its list it covers, from after the cursor to its last
    /// row, or to the end; a move it accepted gives the chat's row there; a move to the Mac it
    /// finished takes the chat's row out.
    fn keep_cloud_rows(&self, told: Told, response: &Response) {
        let mut rows = self.cloud_rows.lock().unwrap_or_else(|e| e.into_inner());
        let mut to_mac = self.moving_to_mac.lock().unwrap_or_else(|e| e.into_inner());
        match (told, response) {
            (Told::Listed(list), Response::ConversationPage(page)) => {
                let Ok(after) = (list.cursor.as_deref().map(conversation_list_after)).transpose()
                else {
                    return;
                };
                let last = match page.next_cursor {
                    Some(_) => page.items.last().and_then(|row| sort_key(row).ok()),
                    None => Some((i64::MIN, "")),
                };
                let covered = |key: (i64, &str)| {
                    listed_after(key, after.as_ref()) && last.is_some_and(|last| key >= last)
                };
                let given: HashSet<&str> = page.items.iter().map(|row| row.id.as_str()).collect();
                let rows = rows.get_or_insert_default();
                rows.retain(|id, row| {
                    given.contains(id.as_str()) || !sort_key(row).is_ok_and(covered)
                });
                let placed = page.items.iter().filter(|row| sort_key(row).is_ok());
                rows.extend(placed.map(|row| (row.id.clone(), row.clone())));
            }
            (Told::Accepted, Response::ConversationSummary(moved)) if sort_key(moved).is_ok() => {
                (rows.get_or_insert_default()).insert(moved.id.clone(), moved.clone());
            }
            (Told::Exported(handoff_id, conversation_id), _) => {
                to_mac.insert(handoff_id, conversation_id);
            }
            (Told::Finished(handoff_id), _) => {
                if let (Some(moved), Some(rows)) = (to_mac.remove(&handoff_id), rows.as_mut()) {
                    rows.remove(&moved);
                }
            }
            _ => {}
        }
    }

    /// The cloud's page of root chats from `list`'s cursor, as its pages gave them this run,
    /// read-only, as it is unreachable; None before it first listed.
    fn kept_cloud_rows(&self, list: &ListConversationsRequest) -> Option<ConversationPage> {
        let after = (list.cursor.as_deref().map(conversation_list_after))
            .transpose()
            .ok()?;
        let rows = self.cloud_rows.lock().unwrap_or_else(|e| e.into_inner());
        let mut items: Vec<_> = (rows.as_ref()?.values())
            .filter(|row| sort_key(row).is_ok_and(|key| listed_after(key, after.as_ref())))
            .cloned()
            .collect();
        drop(rows);
        items.sort_by(|a, b| sort_key(b).ok().cmp(&sort_key(a).ok()));
        let more = items.len() > list.limit as usize;
        items.truncate(list.limit as usize);
        let next_cursor = match more {
            true => Some(cursor_after(items.last()?).ok()?),
            false => None,
        };
        items.iter_mut().for_each(offline);
        Some(ConversationPage {
            items,
            next_cursor,
            cloud: CloudStatus::Unreachable,
        })
    }

    /// What the read `key` of the cloud's chats last answered this run, its chats read-only, as
    /// the cloud is unreachable; a list says so.
    fn last_read(&self, key: &str) -> Option<Response> {
        let last_reads = self.last_reads.lock().unwrap_or_else(|e| e.into_inner());
        let mut response = last_reads.get(key)?.clone();
        match &mut response {
            Response::ConversationSummary(summary) => offline(summary),
            Response::ConversationPage(page) => {
                page.items.iter_mut().for_each(offline);
                page.cloud = CloudStatus::Unreachable;
            }
            Response::ConversationPath(path) => path.items.iter_mut().for_each(offline),
            _ => {}
        }
        Some(response)
    }

    /// Moves a chat to the other instance, this Mac driving (`prompting_time_api::move_conversation`).
    pub async fn move_conversation(
        &self,
        request: MoveConversationRequest,
    ) -> Result<ConversationSummary, CommandError> {
        prompting_time_api::move_conversation(
            self.handler(),
            |request| self.route(Instance::Cloud, request, &|_| {}),
            &request.conversation_id,
            request.direction,
            request.repo_folder.as_deref().map(std::path::Path::new),
        )
        .await
    }

    /// Takes up the moves a lost connection or a quit cut off (`prompting_time_api::reconcile_moves`).
    pub async fn reconcile_moves(&self) -> Result<(), CommandError> {
        prompting_time_api::reconcile_moves(self.handler(), |request| {
            self.route(Instance::Cloud, request, &|_| {})
        })
        .await
    }

    /// One list of both instances' root chats, newest change first, ties by id as each store
    /// orders them. The cursor keeps each instance's own cursor after the last row this page took
    /// from it. A cloud instance that doesn't answer within 5 s leaves the Mac's rows and the
    /// cloud's rows the same page last listed this run, read-only; one that answers only rows the
    /// list can't place leaves the Mac's rows; either with `cloud: "unreachable"`, and the rest of
    /// this listing skips it. With `instance` Cloud, the app is in the cloud, and the list leaves
    /// the Mac's chats out.
    pub async fn list_conversations(
        &self,
        instance: Instance,
        request: ListConversationsRequest,
    ) -> Result<ConversationPage, CommandError> {
        let cursor: MergedCursor = match &request.cursor {
            None => MergedCursor::default(),
            Some(text) => serde_json::from_str(text).map_err(|_| CommandError {
                code: "invalid-request".into(),
                message: "The conversation list cursor is invalid.".to_owned(),
                action: None,
            })?,
        };
        let cloud_from = if self.cloud.is_some() {
            &cursor.cloud
        } else {
            &ListPosition::End
        };
        let local_from = match instance {
            Instance::Local => &cursor.local,
            Instance::Cloud => &ListPosition::End,
        };
        let (local, cloud) = tokio::join!(
            self.list_page(Instance::Local, local_from, request.limit),
            tokio::time::timeout(
                CLOUD_LIST_TIMEOUT,
                self.list_page(Instance::Cloud, cloud_from, request.limit)
            ),
        );
        let local = local?;
        let (cloud, status) = match (&self.cloud, cloud) {
            (None, _) => (None, CloudStatus::Off),
            (Some(connection), Ok(Ok(None))) if !connection.is_connected() => {
                (None, CloudStatus::Unreachable)
            }
            // The rows it last listed from there, read-only.
            (Some(_), Ok(Ok(Some(page)))) if page.cloud == CloudStatus::Unreachable => {
                (placeable(page), CloudStatus::Unreachable)
            }
            (Some(_), Ok(Ok(Some(page)))) => match placeable(page) {
                Some(page) => (Some(page), CloudStatus::Connected),
                None => (None, CloudStatus::Unreachable),
            },
            (Some(_), Ok(Ok(None))) => (None, CloudStatus::Connected),
            // A cloud too slow to answer lists the rows it last listed from there, read-only.
            (Some(_), Err(_)) => {
                let list = list_request(cloud_from, request.limit);
                let page = list.and_then(|list| self.kept_cloud_rows(&list));
                (page.and_then(placeable), CloudStatus::Unreachable)
            }
            (Some(_), _) => (None, CloudStatus::Unreachable),
        };
        // With both instances listed, a chat that moved shows once, where it is now: its marker
        // where it was is left out, unless the cloud is unreachable and lists no row of it.
        let kept: HashSet<String> = match status {
            CloudStatus::Connected => HashSet::new(),
            _ => {
                let rows = self.cloud_rows.lock().unwrap_or_else(|e| e.into_inner());
                rows.iter().flat_map(HashMap::keys).cloned().collect()
            }
        };
        let merged = |row: &ConversationSummary| {
            instance == Instance::Local
                && (status == CloudStatus::Connected || kept.contains(&row.id))
        };
        let mut sources = [
            Source::new(local, &cursor.local),
            Source::new(cloud, &cursor.cloud),
        ];
        let mut items = Vec::new();
        while items.len() < request.limit as usize {
            let [local, cloud] = &sources;
            let from_cloud = match (local.rows.front(), cloud.rows.front()) {
                (None, None) => break,
                (Some(_), None) => false,
                (None, Some(_)) => true,
                (Some(local), Some(cloud)) => sort_key(cloud)? > sort_key(local)?,
            };
            let source = &mut sources[usize::from(from_cloud)];
            let row = source
                .rows
                .pop_front()
                .expect("the chosen source has a row");
            source.position = ListPosition::After(cursor_after(&row)?);
            if !(merged(&row) && row.handoff.is_some_and(|handoff| handoff.moved)) {
                items.push(row);
            }
        }
        let [local, cloud] = sources.map(Source::next);
        Ok(ConversationPage {
            items,
            next_cursor: (local != ListPosition::End || cloud != ListPosition::End).then(|| {
                serde_json::to_string(&MergedCursor { local, cloud })
                    .expect("cursors encode as JSON")
            }),
            cloud: status,
        })
    }

    /// `instance`'s page of root chats from `position`, or None when it has given them all.
    async fn list_page(
        &self,
        instance: Instance,
        position: &ListPosition,
        limit: u32,
    ) -> Result<Option<ConversationPage>, CommandError> {
        let Some(list) = list_request(position, limit) else {
            return Ok(None);
        };
        self.route(instance, Request::ListConversations(list), &|_| {})
            .await?
            .try_into()
            .map(Some)
    }

    /// Forwards the host's changes to the window. Only the first call does anything: a second
    /// would forward every change twice.
    pub fn start_event_forwarding<R: Runtime>(self: &Arc<Self>, app: AppHandle<R>) {
        let mut event_task = self
            .event_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if event_task.is_some() {
            return;
        }
        let mut changes = self.host.subscribe();
        let mut cloud_events = self
            .cloud_events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let state = Arc::clone(self);
        if self.cloud.is_some() {
            let wake = Arc::clone(&self.secrets_wake);
            tauri::async_runtime::spawn(crate::secrets::run(Arc::clone(self), wake));
        }
        let task = tauri::async_runtime::spawn(async move {
            let mut events = AppEventSequencer::new();
            let service = state.handler().core().ok();
            if let Some(service) = &service {
                state.resync_notifications(service, false).await;
            }
            loop {
                let change = tokio::select! {
                    change = changes.recv() => change,
                    Some(event) = async { cloud_events.as_mut()?.recv().await } => {
                        match event {
                            HostEvent::Changed(invalidation) => {
                                if invalidation == AppInvalidation::Secrets {
                                    state.wake_secrets();
                                }
                                events.emit(&app, Instance::Cloud, invalidation);
                            }
                            HostEvent::Lagged => {
                                events.emit_reload(&app);
                                // Connected again: the moves the connection cut off go on.
                                if state.cloud_connected() {
                                    state.wake_secrets();
                                    let state = Arc::clone(&state);
                                    tauri::async_runtime::spawn(async move {
                                        let _ = state.reconcile_moves().await;
                                    });
                                }
                            }
                        }
                        continue;
                    }
                };
                match change {
                    Ok(HostEvent::Changed(invalidation)) => {
                        let conversation_id = match &invalidation {
                            AppInvalidation::Conversation { conversation_id }
                            | AppInvalidation::Run {
                                conversation_id, ..
                            } => Some(*conversation_id),
                            AppInvalidation::Plugin { .. } | AppInvalidation::Secrets => None,
                        };
                        events.emit(&app, Instance::Local, invalidation);
                        if let Some(service) = &service
                            && let Some(conversation_id) = conversation_id
                            && let Ok(overview) =
                                service.load_conversation_overview(conversation_id).await
                        {
                            state.observe_notification(&overview, true);
                        }
                    }
                    Ok(HostEvent::Lagged) | Err(RecvError::Lagged(_)) => {
                        events.emit_reload(&app);
                        if let Some(service) = &service {
                            state.resync_notifications(service, true).await;
                        }
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });
        *event_task = Some(task);
    }

    fn observe_notification(&self, overview: &ConversationOverview, allow_notification: bool) {
        let mut notifications = self
            .notifications
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if overview.conversation.archived {
            notifications.forget(overview.conversation.id);
            return;
        }
        let status = match overview.rollup_status {
            Some(RollupStatus::NeedsAttention) => NotificationStatus::NeedsAttention,
            Some(RollupStatus::Failed) => NotificationStatus::Failed,
            Some(RollupStatus::Completed) => NotificationStatus::Completed,
            Some(RollupStatus::Interrupted) => NotificationStatus::Interrupted,
            Some(RollupStatus::Active) | None => NotificationStatus::Active,
        };
        notifications.observe(
            overview.conversation.id,
            status,
            !allow_notification || self.focused.load(Ordering::Acquire),
        );
    }

    async fn resync_notifications(&self, service: &PromptingTime, allow_notification: bool) {
        let mut cursor = None;
        let mut active_conversation_ids = HashSet::new();
        loop {
            let Ok(page) = service
                .list_conversation_overviews(cursor, NOTIFICATION_RESYNC_PAGE_SIZE)
                .await
            else {
                return;
            };
            for overview in page.items {
                active_conversation_ids.insert(overview.conversation.id);
                self.observe_notification(&overview, allow_notification);
            }
            let Some(next_cursor) = page.next_cursor else {
                self.notifications
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .observed
                    .retain(|conversation_id, _| active_conversation_ids.contains(conversation_id));
                return;
            };
            cursor = Some(next_cursor);
        }
    }

    pub fn set_focused(&self, focused: bool) {
        self.focused.store(focused, Ordering::Release);
    }

    pub async fn shutdown(&self) {
        let event_task = self
            .event_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(event_task) = event_task {
            event_task.abort();
            let _ = event_task.await;
        }
        self.host.shutdown().await;
    }
}

struct AppEventSequencer {
    next_sequence: u64,
}

impl AppEventSequencer {
    fn new() -> Self {
        Self { next_sequence: 1 }
    }

    fn next(&mut self, instance: Instance, invalidation: AppInvalidation) -> AppEvent {
        let (sequence, reload_required) = self.take_sequence();
        if reload_required {
            return AppEvent::ReloadRequired {
                sequence: sequence.to_string(),
            };
        }
        match invalidation {
            AppInvalidation::Conversation { conversation_id } => AppEvent::ConversationChanged {
                sequence: sequence.to_string(),
                instance,
                conversation_id: conversation_id.to_string(),
            },
            AppInvalidation::Run {
                conversation_id,
                run_id,
            } => AppEvent::RunChanged {
                sequence: sequence.to_string(),
                instance,
                conversation_id: conversation_id.to_string(),
                run_id: run_id.to_string(),
            },
            AppInvalidation::Plugin { plugin, files } => AppEvent::PluginChanged {
                sequence: sequence.to_string(),
                instance,
                plugin,
                files,
            },
            AppInvalidation::Secrets => AppEvent::SecretsChanged {
                sequence: sequence.to_string(),
            },
        }
    }

    fn emit<R: Runtime>(
        &mut self,
        app: &AppHandle<R>,
        instance: Instance,
        invalidation: AppInvalidation,
    ) {
        let _ = app.emit(APP_EVENT_NAME, self.next(instance, invalidation));
    }

    fn emit_reload<R: Runtime>(&mut self, app: &AppHandle<R>) {
        let (sequence, _) = self.take_sequence();
        let _ = app.emit(
            APP_EVENT_NAME,
            AppEvent::ReloadRequired {
                sequence: sequence.to_string(),
            },
        );
    }

    fn take_sequence(&mut self) -> (u64, bool) {
        let sequence = self.next_sequence;
        if sequence == u64::MAX {
            self.next_sequence = 1;
            (sequence, true)
        } else {
            self.next_sequence = sequence + 1;
            (sequence, false)
        }
    }
}

/// Where the merged list continues in one instance's list: from its top, after a row's cursor, or
/// nowhere once it has given all its rows.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ListPosition {
    #[default]
    Start,
    After(String),
    End,
}

/// The merged list's cursor, as JSON the window passes back.
#[derive(Default, Deserialize, Serialize)]
struct MergedCursor {
    local: ListPosition,
    cloud: ListPosition,
}

/// One instance's rows for a merged page: those not taken yet, whether its list goes on past
/// them, and where it continues.
struct Source {
    rows: VecDeque<ConversationSummary>,
    more: bool,
    position: ListPosition,
}

impl Source {
    /// `page` read from `position`; no page, when the instance was skipped or failed, ends it.
    fn new(page: Option<ConversationPage>, position: &ListPosition) -> Self {
        match page {
            Some(page) => Self {
                more: page.next_cursor.is_some(),
                rows: page.items.into(),
                position: position.clone(),
            },
            None => Self {
                rows: VecDeque::new(),
                more: false,
                position: ListPosition::End,
            },
        }
    }

    fn next(self) -> ListPosition {
        if self.rows.is_empty() && !self.more {
            ListPosition::End
        } else {
            self.position
        }
    }
}

/// The cloud's `page` without the rows the merge can't place, such as one whose `updated_at`
/// isn't a number, each logged; None when it had rows and none of them can be placed.
fn placeable(mut page: ConversationPage) -> Option<ConversationPage> {
    let had_rows = !page.items.is_empty();
    page.items.retain(|row| {
        let placed = sort_key(row).is_ok() && parse_conversation_id(&row.id).is_ok();
        if !placed {
            eprintln!(
                "prompting-time: skipped a cloud task the list can't place: id {:?}, updated_at {:?}",
                row.id, row.updated_at
            );
        }
        placed
    });
    (!had_rows || !page.items.is_empty()).then_some(page)
}

/// The request for an instance's page of root chats from `position`; None once it gave them all.
fn list_request(position: &ListPosition, limit: u32) -> Option<ListConversationsRequest> {
    let cursor = match position {
        ListPosition::Start => None,
        ListPosition::After(cursor) => Some(cursor.clone()),
        ListPosition::End => return None,
    };
    Some(ListConversationsRequest { cursor, limit })
}

/// What a request to the cloud tells of its root chats once it answers (`keep_cloud_rows`).
enum Told {
    /// A page of its list, from the request's cursor.
    Listed(ListConversationsRequest),
    /// A move to it accepted, whose answer is the chat there.
    Accepted,
    /// A move from it to the Mac, by its ID, of the chat.
    Exported(String, String),
    /// A move from it finished, by its ID.
    Finished(String),
}

impl Told {
    fn of(request: &Request) -> Option<Told> {
        match request {
            Request::ListConversations(list) => Some(Told::Listed(list.clone())),
            Request::AcceptHandoff(_) => Some(Told::Accepted),
            Request::ExportHandoff(export) if export.direction == MoveDirection::ToMac => Some(
                Told::Exported(export.handoff_id.clone(), export.conversation_id.clone()),
            ),
            Request::FinishHandoff(finish) => Some(Told::Finished(finish.handoff_id.clone())),
            _ => None,
        }
    }
}

/// A cloud chat as the Mac shows it while the cloud is unreachable: read-only, saying so.
fn offline(summary: &mut ConversationSummary) {
    summary.capabilities = ConversationCapabilities {
        can_send: false,
        can_interrupt: false,
        can_archive: false,
        can_route: false,
        can_rebuild_worktree: false,
        unavailable_reason: Some("The cloud instance is unreachable.".to_owned()),
    };
}

/// Whether a row at `key` comes after `cursor`'s row in a list, as any does with no cursor.
fn listed_after(key: (i64, &str), cursor: Option<&(i64, String)>) -> bool {
    cursor.is_none_or(|(at, id)| key < (*at, id.as_str()))
}

/// The cursor of the list's page that starts after `row`.
fn cursor_after(row: &ConversationSummary) -> Result<String, CommandError> {
    conversation_list_cursor(sort_key(row)?.0, parse_conversation_id(&row.id)?)
        .map_err(|_| unexpected_response())
}

/// Whether `request` reads what the app shows of chats, which the cloud's last answer stands in for
/// while it's unreachable.
fn reads_chats(request: &Request) -> bool {
    matches!(
        request,
        Request::ListChildConversations(_)
            | Request::LoadConversation(_)
            | Request::LoadConversationPath(_)
            | Request::LoadTimeline(_)
            | Request::LoadApprovals(_)
            | Request::LoadApprovalDetail(_)
            | Request::LoadApprovalQuestions(_)
            | Request::LoadDiagnostics(_)
            | Request::LoadEventDetail(_)
    )
}

fn request_key(request: &Request) -> String {
    serde_json::to_string(request).expect("requests encode as JSON")
}

/// A row's place in its store's order: its `updated_at`, then its id.
fn sort_key(row: &ConversationSummary) -> Result<(i64, &str), CommandError> {
    let updated_at = row.updated_at.parse().map_err(|_| unexpected_response())?;
    Ok((updated_at, row.id.as_str()))
}

fn unexpected_response() -> CommandError {
    CommandError {
        code: "unexpected-response".into(),
        message: "Prompting Time got an unexpected response.".to_owned(),
        action: None,
    }
}

async fn codex_login_status() -> Result<bool, ()> {
    let mut command = provider_command("codex");
    command.args(["login", "status"]).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(5), command.output_locked())
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
    Ok(output.status.success())
}

#[cfg(test)]
mod tests {
    use prompting_time_core::router::Router;
    use prompting_time_core::store::Store;
    use prompting_time_core::workspace::WorkspaceManager;
    use tempfile::tempdir;

    use super::*;

    #[derive(Default)]
    struct FakeNotifier(Mutex<Vec<NotificationMessage>>);

    impl NotificationSink for FakeNotifier {
        fn notify(&self, message: NotificationMessage) {
            self.0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(message);
        }
    }

    #[test]
    fn background_notifications_are_terminal_actionable_and_deduplicated() {
        let notifier = Arc::new(FakeNotifier::default());
        let mut tracker = NotificationTracker::new(notifier.clone());
        let conversation_id = prompting_time_core::domain::ConversationId::new();

        tracker.observe(conversation_id, NotificationStatus::Active, false);
        tracker.observe(conversation_id, NotificationStatus::NeedsAttention, false);
        tracker.observe(conversation_id, NotificationStatus::NeedsAttention, false);
        tracker.observe(conversation_id, NotificationStatus::Completed, true);
        tracker.observe(conversation_id, NotificationStatus::Failed, false);
        tracker.observe(
            prompting_time_core::domain::ConversationId::new(),
            NotificationStatus::Completed,
            false,
        );

        assert_eq!(
            *notifier
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            vec![
                NotificationMessage {
                    title: "Prompting Time".to_owned(),
                    body: "Needs attention".to_owned(),
                },
                NotificationMessage {
                    title: "Prompting Time".to_owned(),
                    body: "Failed".to_owned(),
                },
                NotificationMessage {
                    title: "Prompting Time".to_owned(),
                    body: "Completed".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn notification_payload_is_limited_to_title_and_fixed_status() {
        let notifier = Arc::new(FakeNotifier::default());
        let mut tracker = NotificationTracker::new(notifier.clone());
        let conversation_id = prompting_time_core::domain::ConversationId::new();

        tracker.observe(conversation_id, NotificationStatus::Active, false);
        tracker.observe(conversation_id, NotificationStatus::Completed, false);

        let messages = notifier
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].title, "Prompting Time");
        assert_eq!(messages[0].body, "Completed");
    }

    #[test]
    fn notification_deduplication_survives_repeated_full_resyncs() {
        let notifier = Arc::new(FakeNotifier::default());
        let mut tracker = NotificationTracker::new(notifier.clone());
        let conversation_ids = (0..513)
            .map(|_| prompting_time_core::domain::ConversationId::new())
            .collect::<Vec<_>>();

        for conversation_id in &conversation_ids {
            tracker.observe(*conversation_id, NotificationStatus::Completed, false);
        }
        for conversation_id in &conversation_ids {
            tracker.observe(*conversation_id, NotificationStatus::Completed, false);
        }

        assert_eq!(
            notifier
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .len(),
            conversation_ids.len()
        );
    }

    #[tokio::test]
    async fn notification_resync_pages_beyond_one_sidebar_batch() {
        let temporary = tempdir().unwrap();
        let service = PromptingTime::new(
            Store::open_in_memory().await.unwrap(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            Vec::new(),
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let mut conversation_ids = Vec::new();
        for index in 0..201 {
            let conversation = service
                .create_conversation(prompting_time_core::app::ConversationRequest::projectless(
                    format!("notification resync {index}"),
                ))
                .await
                .unwrap();
            conversation_ids.push(conversation.id);
        }
        let notifier = Arc::new(FakeNotifier::default());
        let state = AppState::with_host(
            Host::new(Handler::new(None, Vec::new(), None, None, Err("HOME"))),
            None,
            notifier.clone(),
        );
        state.set_focused(false);

        state.resync_notifications(&service, false).await;

        assert_eq!(
            state
                .notifications
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .observed
                .len(),
            201
        );
        assert!(
            notifier
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_empty()
        );
        service.archive(conversation_ids[0]).await.unwrap();

        state.resync_notifications(&service, true).await;
        state.resync_notifications(&service, true).await;

        {
            let notifications = state
                .notifications
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert_eq!(notifications.observed.len(), 200);
            assert!(!notifications.observed.contains_key(&conversation_ids[0]));
        }
        assert!(
            notifier
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_empty()
        );
        service.shutdown().await.unwrap();
    }

    #[test]
    fn one_sequencer_orders_all_invalidation_sources() {
        let conversation_id = prompting_time_core::domain::ConversationId::new();
        let run_id = prompting_time_core::domain::RunId::new();
        let mut sequencer = AppEventSequencer::new();

        assert_eq!(
            sequencer.next(
                Instance::Local,
                AppInvalidation::Conversation { conversation_id }
            ),
            AppEvent::ConversationChanged {
                sequence: "1".to_owned(),
                instance: Instance::Local,
                conversation_id: conversation_id.to_string(),
            }
        );
        assert_eq!(
            sequencer.next(
                Instance::Local,
                AppInvalidation::Run {
                    conversation_id,
                    run_id,
                }
            ),
            AppEvent::RunChanged {
                sequence: "2".to_owned(),
                instance: Instance::Local,
                conversation_id: conversation_id.to_string(),
                run_id: run_id.to_string(),
            }
        );
        assert_eq!(
            sequencer.next(
                Instance::Local,
                AppInvalidation::Plugin {
                    plugin: "fixture-agent".to_owned(),
                    files: Some(vec!["runs/run-1/drafts.json".to_owned()]),
                }
            ),
            AppEvent::PluginChanged {
                sequence: "3".to_owned(),
                instance: Instance::Local,
                plugin: "fixture-agent".to_owned(),
                files: Some(vec!["runs/run-1/drafts.json".to_owned()]),
            }
        );
    }

    #[test]
    fn sequence_exhaustion_emits_reload_before_resetting_without_wrapping() {
        let conversation_id = prompting_time_core::domain::ConversationId::new();
        let mut sequencer = AppEventSequencer {
            next_sequence: u64::MAX,
        };

        assert_eq!(
            sequencer.next(
                Instance::Local,
                AppInvalidation::Conversation { conversation_id }
            ),
            AppEvent::ReloadRequired {
                sequence: u64::MAX.to_string(),
            }
        );
        assert_eq!(
            sequencer.next(
                Instance::Local,
                AppInvalidation::Conversation { conversation_id }
            ),
            AppEvent::ConversationChanged {
                sequence: "1".to_owned(),
                instance: Instance::Local,
                conversation_id: conversation_id.to_string(),
            }
        );
    }
}
