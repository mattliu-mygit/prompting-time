//! The Slack bot. Matt starts a cloud task with a message in his DM with the bot and follows it in
//! the thread under that message: the bot keeps the task's status in its first reply, and pings
//! him only with a question or approval to answer, and with the result. Slack reaches the instance
//! over Socket Mode, so the instance needs no public address. Only Matt's messages and taps count.

mod api;
mod render;
mod socket;
mod threads;

use std::collections::HashMap;
use std::sync::Arc;

use prompting_time_api::{
    AppInvalidation, ApprovalDetailSnapshot, ApprovalQuestionPage, ApprovalStatus,
    BootstrapSnapshot, CommandError, ConversationPage, ConversationSummary,
    ConversationWorkspaceRequest, CreateConversationRequest, Host, HostEvent, InterruptRunRequest,
    ListConversationsRequest, LoadApprovalDetailRequest, LoadApprovalQuestionsRequest,
    LoadConversationRequest, LoadTimelineRequest, MessageRole, ProviderCapability, ProviderId,
    Request, RespondToApprovalRequest, Response, RollupStatus, RoutingProfile, RunStatus,
    SteerRunRequest, SubmissionSnapshot, SubmitMessageRequest, TimelineItem, TimelinePage,
    TimelinePresentation, parse_conversation_id,
};
use prompting_time_core::domain::ConversationId;
use prompting_time_core::store::{SlackThread, Store};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use api::{Api, Message};
use render::Answer;
use socket::{Incoming, Session};

/// Slack's Web API.
const SLACK_API_URL: &str = "https://slack.com/api/";
/// How many tasks "status" lists, newest first.
const STATUS_TASKS: u32 = 50;
/// How much of a task's timeline the bot reads for its result.
const RESULT_ITEMS: u32 = 50;
/// The most questions of one request the bot reads, as many as the store returns at once.
const MAX_QUESTIONS: u32 = 50;

/// What the bot signs in with.
pub struct SlackConfig {
    /// Slack's Web API, or a test's stand-in.
    pub api_url: String,
    /// The app-level token (`xapp-`), for Socket Mode.
    pub app_token: String,
    /// The bot token (`xoxb-`), for the bot's own messages.
    pub bot_token: String,
    /// Matt's user token (`xoxp-`), which says who Matt is.
    pub user_token: String,
}

impl SlackConfig {
    /// SLACK_APP_TOKEN, SLACK_BOT_TOKEN and SLACK_USER_TOKEN, and SLACK_API_URL when set; None
    /// unless all three tokens are set.
    pub fn from_environment() -> Option<Self> {
        let set = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
        Some(Self {
            api_url: set("SLACK_API_URL").unwrap_or_else(|| SLACK_API_URL.to_owned()),
            app_token: set("SLACK_APP_TOKEN")?,
            bot_token: set("SLACK_BOT_TOKEN")?,
            user_token: set("SLACK_USER_TOKEN")?,
        })
    }
}

/// The running bot.
pub struct Slack {
    open: watch::Sender<bool>,
    connected: watch::Receiver<bool>,
    incoming: mpsc::UnboundedSender<Incoming>,
}

impl Slack {
    /// Starts the bot on `host`, which must have its conversations.
    pub async fn start(host: Arc<Host>, config: SlackConfig) -> Result<Slack, String> {
        let api = Api::new(&config)?;
        let store = host
            .handler()
            .core()
            .map_err(|_| "conversations are unavailable".to_owned())?
            .store()
            .clone();
        let last_handled = match store.last_handled_slack_ts().await {
            Ok(Some(ts)) => ts,
            // The first start catches up on nothing older than itself.
            Ok(None) => threads::now_ts(),
            Err(error) => return Err(format!("can't read the Slack threads: {error}")),
        };
        let mut bot = Bot {
            events: host.subscribe(),
            host,
            api: api.clone(),
            store,
            session: None,
            last_handled,
            shown: HashMap::new(),
        };
        bot.remember_shown().await;
        let (open, open_now) = watch::channel(true);
        let (connected_now, connected) = watch::channel(false);
        let (incoming, received) = mpsc::unbounded_channel();
        tokio::spawn(socket::run(api, open_now, connected_now, incoming.clone()));
        tokio::spawn(bot.run(received));
        Ok(Slack {
            open,
            connected,
            incoming,
        })
    }

    /// Closes the socket, and returns once it's closed and the bot has handled what came on it.
    /// Until `reopen`, Slack keeps Matt's messages for the next catch-up.
    pub async fn close(&self) {
        self.open.send_replace(false);
        let _ = self
            .connected
            .clone()
            .wait_for(|connected| !connected)
            .await;
        let (flushed, handled) = oneshot::channel();
        if self.incoming.send(Incoming::Flush(flushed)).is_ok() {
            let _ = handled.await;
        }
    }

    pub fn reopen(&self) {
        self.open.send_replace(true);
    }
}

/// What a thread last showed of its task, so the bot posts only what's new.
#[derive(Clone, Default)]
struct Shown {
    line: Option<&'static str>,
    /// The newest pending question or approval it posted.
    approval: Option<String>,
    /// The turn whose result it posted.
    finished_run: Option<String>,
}

struct Bot {
    host: Arc<Host>,
    events: broadcast::Receiver<HostEvent>,
    api: Api,
    store: Store,
    /// None until the socket first connects.
    session: Option<Session>,
    /// The newest of Matt's messages handled, as the store keeps it.
    last_handled: String,
    shown: HashMap<ConversationId, Shown>,
}

impl Bot {
    async fn run(mut self, mut incoming: mpsc::UnboundedReceiver<Incoming>) {
        loop {
            tokio::select! {
                received = incoming.recv() => match received {
                    Some(Incoming::Connected(session)) => {
                        self.session = Some(session);
                        self.catch_up().await;
                        self.refresh_all().await;
                    }
                    Some(Incoming::Event(payload)) => {
                        let event = &payload["event"];
                        let ours = self.session.as_ref().is_some_and(|session| {
                            event["channel"] == session.channel.as_str()
                        });
                        if event["type"] == "message" && ours
                            && let Ok(message) = serde_json::from_value(event.clone())
                        {
                            self.message(message).await;
                        }
                    }
                    Some(Incoming::Interaction(payload)) => {
                        if payload["type"] == "block_actions"
                            && let Err(error) = self.tap(&payload).await
                        {
                            eprintln!("prompting-time-server: Slack: a button tap failed: {error}");
                        }
                    }
                    Some(Incoming::Flush(flushed)) => {
                        let _ = flushed.send(());
                    }
                    None => return,
                },
                event = self.events.recv() => match event {
                    Ok(HostEvent::Changed(
                        AppInvalidation::Conversation { conversation_id }
                        | AppInvalidation::Run { conversation_id, .. },
                    )) => self.refresh(conversation_id).await,
                    Ok(HostEvent::Changed(AppInvalidation::Plugin { .. })) => {}
                    Ok(HostEvent::Lagged) | Err(broadcast::error::RecvError::Lagged(_)) => {
                        self.refresh_all().await;
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                },
            }
        }
    }

    /// Handles the messages Matt sent while the bot was disconnected. conversations.history lists
    /// top-level messages only, so a thread reply sent meanwhile is missed; read each open
    /// thread's replies too (conversations.replies) once Matt loses one that way.
    async fn catch_up(&mut self) {
        let Some(session) = &self.session else {
            return;
        };
        match self.api.history(&session.channel, &self.last_handled).await {
            Ok(messages) => {
                for message in messages {
                    self.message(message).await;
                }
            }
            Err(error) => eprintln!("prompting-time-server: Slack: can't catch up: {error}"),
        }
    }

    /// Handles one message in the DM once: Matt's, new, and written rather than edited.
    async fn message(&mut self, message: Message) {
        let Some(session) = &self.session else {
            return;
        };
        if message.user.as_deref() != Some(session.matt.as_str())
            || message.subtype.is_some()
            || !threads::is_new(&message.ts, &self.last_handled)
        {
            return;
        }
        let channel = session.channel.clone();
        let thread_ts = message
            .thread_ts
            .clone()
            .unwrap_or_else(|| message.ts.clone());
        let handled = if thread_ts != message.ts {
            self.reply(&thread_ts, &message).await
        } else if is_word(&message.text, "status") {
            self.status().await
        } else {
            self.start_task(&message).await
        };
        if let Err(error) = handled {
            let reply = render::error(&error);
            if let Err(error) = self
                .api
                .post_message(&channel, Some(&thread_ts), &reply, None)
                .await
            {
                eprintln!("prompting-time-server: Slack: can't post an error: {error}");
            }
        }
        self.last_handled = message.ts;
        if let Err(error) = self
            .store
            .set_last_handled_slack_ts(&self.last_handled)
            .await
        {
            eprintln!("prompting-time-server: Slack: can't record a handled message: {error}");
        }
    }

    /// A top-level message starts a task, with a thread under the message.
    ///
    /// Every task starts without a project for now: phase 7 adds cloud tasks on a repository,
    /// with the repository and branch read from the message.
    async fn start_task(&mut self, message: &Message) -> Result<(), String> {
        let thread = match self.store.slack_thread(&message.ts).await.map_err(text)? {
            Some(thread) => thread,
            None => {
                let task: ConversationSummary = self
                    .call(Request::CreateConversation(CreateConversationRequest {
                        title: render::title(&message.text),
                        objective: String::new(),
                        constraints: Vec::new(),
                        workspace: ConversationWorkspaceRequest::Projectless,
                        routing_profile: RoutingProfile::Balanced,
                    }))
                    .await?;
                let conversation_id = parse_conversation_id(&task.id).map_err(|e| e.message)?;
                // Saved before the status reply, so handling this message again finds the task.
                self.store
                    .save_slack_thread(&message.ts, conversation_id)
                    .await
                    .map_err(text)?;
                SlackThread {
                    thread_ts: message.ts.clone(),
                    conversation_id,
                    status_ts: None,
                }
            }
        };
        if thread.status_ts.is_none() {
            let channel = &self.session().channel;
            let status_ts = self
                .api
                .post_message(channel, Some(&message.ts), render::STARTING, None)
                .await?;
            self.store
                .set_slack_status_ts(&message.ts, &status_ts)
                .await
                .map_err(text)?;
            self.shown.entry(thread.conversation_id).or_default().line = Some(render::STARTING);
        }
        self.submit(thread.conversation_id, message).await
    }

    /// A reply in a task's thread goes to its agent, as the app's composer sends it: it steers a
    /// running turn the provider can steer, and starts a new turn otherwise. "stop" interrupts.
    async fn reply(&mut self, thread_ts: &str, message: &Message) -> Result<(), String> {
        let Some(thread) = self.store.slack_thread(thread_ts).await.map_err(text)? else {
            // A thread with no task, such as one under "status".
            return Ok(());
        };
        let task = self.load(thread.conversation_id).await?;
        let conversation_id = task.id.clone();
        if is_word(&message.text, "stop") {
            let running = matches!(
                task.run_status,
                Some(RunStatus::Queued | RunStatus::Running | RunStatus::Waiting)
            );
            let Some(run_id) = task.current_run_id.filter(|_| running) else {
                return Err("nothing is running".to_owned());
            };
            let request = InterruptRunRequest {
                conversation_id,
                run_id,
            };
            return self.call::<()>(Request::InterruptRun(request)).await;
        }
        if task.capabilities.can_send
            && task.run_status == Some(RunStatus::Running)
            && let Some(run_id) = task.current_run_id
            && self.can_steer(task.provider).await?
        {
            let request = SteerRunRequest {
                conversation_id,
                run_id,
                text: message.text.clone(),
            };
            return self.call::<()>(Request::SteerRun(request)).await;
        }
        self.submit(thread.conversation_id, message).await
    }

    async fn can_steer(&self, provider: Option<ProviderId>) -> Result<bool, String> {
        let bootstrap: BootstrapSnapshot = self.call(Request::Bootstrap).await?;
        Ok(bootstrap.providers.iter().any(|installed| {
            Some(installed.id) == provider
                && installed
                    .capabilities
                    .contains(&ProviderCapability::Steering)
        }))
    }

    /// Sends `message` to the task as a new turn. Its command ID is the message's ts, so sending
    /// the same message again starts no second turn.
    async fn submit(
        &self,
        conversation_id: ConversationId,
        message: &Message,
    ) -> Result<(), String> {
        let request = SubmitMessageRequest {
            context_budget: None,
            thinking: None,
            conversation_id: conversation_id.to_string(),
            text: message.text.clone(),
            provider_override: None,
            command_id: format!("slack-{}", message.ts),
        };
        self.call::<SubmissionSnapshot>(Request::SubmitMessage(request))
            .await
            .map(drop)
    }

    /// "status": every task with its state, linked to its thread.
    async fn status(&self) -> Result<(), String> {
        let page: ConversationPage = self
            .call(Request::ListConversations(ListConversationsRequest {
                cursor: None,
                limit: STATUS_TASKS,
            }))
            .await?;
        let session = self.session();
        let mut tasks = Vec::new();
        for task in page.items {
            let id = parse_conversation_id(&task.id).map_err(|e| e.message)?;
            let link = self
                .store
                .slack_thread_for(id)
                .await
                .map_err(text)?
                .map(|thread| {
                    threads::thread_link(&session.workspace, &session.channel, &thread.thread_ts)
                });
            tasks.push((task, link));
        }
        self.api
            .post_message(&session.channel, None, &render::status_list(&tasks), None)
            .await
            .map(drop)
    }

    /// A button tap answers its question or approval, unless it's already answered or expired.
    async fn tap(&self, payload: &Value) -> Result<(), String> {
        let Some(session) = &self.session else {
            return Ok(());
        };
        if payload["user"]["id"] != session.matt.as_str() {
            return Ok(());
        }
        let action = &payload["actions"][0];
        let Ok(answer) =
            serde_json::from_str::<Answer>(action["value"].as_str().unwrap_or_default())
        else {
            return Ok(());
        };
        let detail: ApprovalDetailSnapshot = self
            .call(Request::LoadApprovalDetail(LoadApprovalDetailRequest {
                approval_id: answer.approval.clone(),
            }))
            .await?;
        if detail.status != ApprovalStatus::Pending || detail.response_pending {
            return Ok(());
        }
        self.call::<()>(Request::RespondToApproval(RespondToApprovalRequest {
            approval_id: answer.approval,
            response: answer.response,
        }))
        .await?;
        let (Some(channel), Some(ts)) = (
            payload["container"]["channel_id"].as_str(),
            payload["container"]["message_ts"].as_str(),
        ) else {
            return Ok(());
        };
        let posted = payload["message"]["text"].as_str().unwrap_or_default();
        let choice = action["text"]["text"].as_str().unwrap_or_default();
        self.api
            .update_message(channel, ts, &render::answered(posted, choice))
            .await
    }

    /// Records what each thread shows now, as the bot starts, so it posts only what changes.
    async fn remember_shown(&mut self) {
        let Ok(threads) = self.store.slack_threads().await else {
            return;
        };
        for thread in threads {
            if let Ok(task) = self.load(thread.conversation_id).await {
                let finished = matches!(
                    task.rollup_status,
                    Some(RollupStatus::Completed | RollupStatus::Failed)
                );
                let shown = Shown {
                    line: None,
                    approval: task.newest_pending_approval_id,
                    finished_run: task.current_run_id.filter(|_| finished),
                };
                self.shown.insert(thread.conversation_id, shown);
            }
        }
    }

    async fn refresh_all(&mut self) {
        let Ok(threads) = self.store.slack_threads().await else {
            return;
        };
        for thread in threads {
            self.refresh(thread.conversation_id).await;
        }
    }

    async fn refresh(&mut self, conversation_id: ConversationId) {
        if let Err(error) = self.show(conversation_id).await {
            eprintln!("prompting-time-server: Slack: can't update a task's thread: {error}");
        }
    }

    /// Brings the task's thread up to date: the status line is edited in place, which notifies no
    /// one; a new question or approval, and the result, are new replies, which notify Matt.
    ///
    /// The status line says only the task's state. The step the agent is on would edit it at every
    /// tool call, past what Slack allows chat.update; add it, throttled per thread, if Matt wants
    /// that detail.
    async fn show(&mut self, conversation_id: ConversationId) -> Result<(), String> {
        let Some(session) = &self.session else {
            return Ok(());
        };
        let channel = session.channel.clone();
        let Some(thread) = self
            .store
            .slack_thread_for(conversation_id)
            .await
            .map_err(text)?
        else {
            return Ok(());
        };
        let task = self.load(conversation_id).await?;
        let shown = self
            .shown
            .get(&conversation_id)
            .cloned()
            .unwrap_or_default();
        let line = render::status_line(&task);
        if let Some(status_ts) = &thread.status_ts
            && shown.line != Some(line)
        {
            self.api.update_message(&channel, status_ts, line).await?;
            self.shown.entry(conversation_id).or_default().line = Some(line);
        }
        if let Some(approval) = &task.newest_pending_approval_id
            && shown.approval.as_ref() != Some(approval)
        {
            self.post_approval(&channel, &thread.thread_ts, approval)
                .await?;
            self.shown.entry(conversation_id).or_default().approval = Some(approval.clone());
        }
        let finished = matches!(
            task.rollup_status,
            Some(RollupStatus::Completed | RollupStatus::Failed)
        );
        if finished && task.current_run_id.is_some() && task.current_run_id != shown.finished_run {
            let reply = self.result(&task).await?;
            self.api
                .post_message(&channel, Some(&thread.thread_ts), &reply, None)
                .await?;
            self.shown.entry(conversation_id).or_default().finished_run = task.current_run_id;
        }
        Ok(())
    }

    async fn post_approval(
        &self,
        channel: &str,
        thread_ts: &str,
        approval_id: &str,
    ) -> Result<(), String> {
        let detail: ApprovalDetailSnapshot = self
            .call(Request::LoadApprovalDetail(LoadApprovalDetailRequest {
                approval_id: approval_id.to_owned(),
            }))
            .await?;
        if detail.status != ApprovalStatus::Pending || detail.response_pending {
            return Ok(());
        }
        let questions = if detail.question_count == 0 {
            Vec::new()
        } else {
            let page: ApprovalQuestionPage = self
                .call(Request::LoadApprovalQuestions(
                    LoadApprovalQuestionsRequest {
                        approval_id: approval_id.to_owned(),
                        cursor: None,
                        limit: detail.question_count.min(MAX_QUESTIONS),
                    },
                ))
                .await?;
            page.items
        };
        let (text, blocks) = render::approval(&detail, &questions);
        self.api
            .post_message(channel, Some(thread_ts), &text, Some(blocks))
            .await
            .map(drop)
    }

    /// A finished turn's result: the agent's last message in it, or its failure.
    async fn result(&self, task: &ConversationSummary) -> Result<String, String> {
        let page: TimelinePage = self
            .call(Request::LoadTimeline(LoadTimelineRequest {
                conversation_id: task.id.clone(),
                cursor: None,
                limit: RESULT_ITEMS,
            }))
            .await?;
        let newest = |keep: &dyn Fn(&TimelineItem) -> bool| {
            page.items
                .iter()
                .filter(|item| Some(&item.run_id) == task.current_run_id.as_ref() && keep(item))
                .max_by_key(|item| item.sequence.parse::<u64>().unwrap_or(0))
        };
        Ok(match task.rollup_status {
            Some(RollupStatus::Failed) => render::failed(newest(&|item| {
                item.presentation == TimelinePresentation::Failure
            })),
            _ => render::finished(newest(&|item| item.role == Some(MessageRole::Assistant))),
        })
    }

    async fn load(&self, conversation_id: ConversationId) -> Result<ConversationSummary, String> {
        self.call(Request::LoadConversation(LoadConversationRequest {
            conversation_id: conversation_id.to_string(),
        }))
        .await
    }

    async fn call<T: TryFrom<Response, Error = CommandError>>(
        &self,
        request: Request,
    ) -> Result<T, String> {
        self.host
            .handler()
            .handle(request, &|_| {})
            .await
            .and_then(T::try_from)
            .map_err(|error| error.message)
    }

    /// The session, which every message and tap comes after.
    fn session(&self) -> &Session {
        self.session
            .as_ref()
            .expect("messages arrive only after the socket connected")
    }
}

/// Whether `text` is `word` alone, in any case, perhaps with a question mark.
fn is_word(text: &str, word: &str) -> bool {
    text.trim().trim_end_matches('?').eq_ignore_ascii_case(word)
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}
