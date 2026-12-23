//! The Slack bot. Matt starts a cloud task with a message in his DM with the bot and follows it in
//! the thread under that message: the bot keeps the task's status in its first reply, and pings
//! him only with a question or approval to answer, and with the result. A message naming a repo
//! starts the task on it (`repos.rs`); one naming several gets a question in its thread, whose
//! answer starts the task. Slack reaches the instance
//! over Socket Mode, so the instance needs no public address. Only Matt's messages and taps count.
//!
//! "sign in to <cli>" signs an agent in instead (`crate::logins`), in a thread of its own under the
//! message: the bot posts the login's link there and passes Matt's reply in it to the login. Once
//! a day, and each time it connects, it DMs Matt about a login that's ending or has ended; on the
//! cloud instance, once a day, also about one whose status command failed in a sandbox. It DMs
//! him once about each other secret that turns stale or failing (`crate::secrets`).

mod api;
mod form;
mod render;
mod repos;
mod socket;
mod threads;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use prompting_time_api::{
    AppInvalidation, ApprovalDetailSnapshot, ApprovalQuestionPage, ApprovalQuestionPreview,
    ApprovalResponse, ApprovalStatus, ArchiveConversationRequest, BootstrapSnapshot, CommandError,
    ConversationPage, ConversationSummary, ConversationWorkspaceRequest, CreateConversationRequest,
    Host, HostEvent, InterruptRunRequest, ListConversationsRequest, LoadApprovalDetailRequest,
    LoadApprovalQuestionsRequest, LoadConversationRequest, LoadTimelineRequest, MessageRole,
    ProviderCapability, ProviderId, Request, RespondToApprovalRequest, Response, RollupStatus,
    RoutingProfile, RunStatus, SteerRunRequest, SubmissionSnapshot, SubmitMessageRequest,
    TimelineItem, TimelineItemKind, TimelinePage, TimelinePresentation, parse_conversation_id,
};
use prompting_time_core::app::PromptingTime;
use prompting_time_core::domain::ConversationId;
use prompting_time_core::providers::eevee::Sandboxes;
use prompting_time_core::store::{SavedLogin, SlackThread, Store};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout};

use crate::logins::{self, Cli, Login, Logins};
use crate::secrets;
use api::{Api, Message};
use render::{Answer, ProposalAnswer};
use repos::Named;
use socket::{Incoming, Session};

/// Slack's Web API.
const SLACK_API_URL: &str = "https://slack.com/api/";
/// How many tasks "status" lists, newest first.
const STATUS_TASKS: u32 = 50;
/// How many of the newest tasks' threads a catch-up reads the replies of, one call each: those
/// Matt is likely still answering, within Slack's rate limit for conversations.replies.
const CAUGHT_UP_THREADS: usize = 20;
/// How much of a task's timeline the bot reads for its result.
const RESULT_ITEMS: u32 = 50;
/// The most questions of one request the bot reads, as many as the store returns at once.
const MAX_QUESTIONS: u32 = 50;
/// How much of a working task's timeline the bot reads for its newest step.
const STEP_ITEMS: u32 = 20;
/// How often the bot may edit a status line. Slack allows chat.update about once a second per
/// channel, and every thread is in the one DM, so the threads whose line changed take turns.
const STATUS_EVERY: Duration = Duration::from_secs(1);

/// What the bot signs in with.
pub struct SlackConfig {
    /// Slack's Web API, or a test's stand-in.
    pub api_url: String,
    /// The app-level token (`xapp-`), for Socket Mode.
    pub app_token: String,
    /// The bot token (`xoxb-`), for the bot's own messages.
    pub bot_token: String,
    /// Matt's Slack member ID, such as `U0123ABCD`: the only person the bot answers.
    pub user_id: String,
    /// Where "sign in to <cli>" saves logins; None refuses it.
    pub logins: Option<Logins>,
    /// The cloud instance's sandboxes, where the daily check runs each saved login's status
    /// command (`logins::status_failures`); None checks only what's known of each login's life.
    pub sandboxes: Option<Sandboxes>,
    /// How often the logins are checked: `logins::CHECK_EVERY`, or a test's.
    pub check_every: Duration,
}

impl SlackConfig {
    /// SLACK_APP_TOKEN, SLACK_BOT_TOKEN and SLACK_USER_ID, and SLACK_API_URL when set; None
    /// unless all three are set.
    pub fn from_environment() -> Option<Self> {
        let set = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
        Some(Self {
            api_url: set("SLACK_API_URL").unwrap_or_else(|| SLACK_API_URL.to_owned()),
            app_token: set("SLACK_APP_TOKEN")?,
            bot_token: set("SLACK_BOT_TOKEN")?,
            user_id: set("SLACK_USER_ID")?,
            logins: Logins::from_environment(),
            sandboxes: None,
            check_every: logins::CHECK_EVERY,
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
        if !is_member_id(&config.user_id) {
            return Err(format!(
                "SLACK_USER_ID {:?} isn't a Slack member ID, such as U0123ABCD",
                config.user_id
            ));
        }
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
        // A login past its end, or one Matt was told failed, refuses its agent's turns from the
        // start; Matt hears once the socket is open.
        if let Ok(core) = host.handler().core()
            && let Err(error) = logins::check(&core, SystemTime::now(), &[]).await
        {
            eprintln!("prompting-time-server: {error}");
        }
        let (open, open_now) = watch::channel(true);
        let mut bot = Bot {
            open: open_now.clone(),
            events: host.subscribe(),
            host,
            api: api.clone(),
            store,
            session: None,
            last_handled,
            shown: HashMap::new(),
            edited: None,
            waiting: VecDeque::new(),
            logins: config.logins.map(Arc::new),
            sign_ins: HashMap::new(),
            signing_in: JoinSet::new(),
            sandboxes: config.sandboxes,
            checking: JoinSet::new(),
        };
        bot.remember_shown().await;
        let (connected_now, connected) = watch::channel(false);
        let (incoming, received) = mpsc::unbounded_channel();
        tokio::spawn(socket::run(
            api,
            config.user_id,
            open_now,
            connected_now,
            incoming.clone(),
        ));
        tokio::spawn(bot.run(received, config.check_every));
        Ok(Slack {
            open,
            connected,
            incoming,
        })
    }

    /// Closes the socket, and returns once it's closed, the bot has handled what came on it, and
    /// the sign-ins running have ended. Until `reopen`, Slack keeps Matt's messages for the next
    /// catch-up, and the bot writes nothing to the store: a replacement's snapshot follows.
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
    line: Option<String>,
    /// The newest pending question or approval it posted.
    approval: Option<String>,
    /// The turn whose result it posted.
    finished_run: Option<String>,
    /// The hash of the environment file proposed for the task's repo it posted.
    proposal: Option<String>,
}

struct Bot {
    /// Whether the socket is to be open: false from `Slack::close` until `Slack::reopen`.
    open: watch::Receiver<bool>,
    host: Arc<Host>,
    events: broadcast::Receiver<HostEvent>,
    api: Api,
    store: Store,
    /// None until the socket first connects.
    session: Option<Session>,
    /// The newest of Matt's messages handled, as the store keeps it.
    last_handled: String,
    shown: HashMap<ConversationId, Shown>,
    /// When the bot last edited a status line.
    edited: Option<Instant>,
    /// The threads whose status line changed while `STATUS_EVERY` held edits back, in the order
    /// they changed: each takes its turn showing its newest line.
    waiting: VecDeque<ConversationId>,
    logins: Option<Arc<Logins>>,
    /// Each sign-in's thread, the CLI it signs in, and where Matt's replies in it go.
    sign_ins: HashMap<String, (Cli, mpsc::UnboundedSender<String>)>,
    /// The sign-ins running, which end once the bot closes.
    signing_in: JoinSet<()>,
    /// Where the daily check runs the status commands, as `SlackConfig::sandboxes`.
    sandboxes: Option<Sandboxes>,
    /// The status commands running in a sandbox, at most one check at a time, which answers the
    /// logins that failed.
    checking: JoinSet<Vec<SavedLogin>>,
}

impl Bot {
    async fn run(mut self, mut incoming: mpsc::UnboundedReceiver<Incoming>, every: Duration) {
        let mut checks = tokio::time::interval_at(Instant::now() + every, every);
        loop {
            let due = (self.waiting.front())
                .and(self.edited)
                .map(|edited| edited + STATUS_EVERY);
            tokio::select! {
                _ = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                    self.refresh_due().await;
                }
                _ = checks.tick() => {
                    if *self.open.borrow() {
                        self.daily_check().await;
                    }
                }
                Some(checked) = self.checking.join_next(), if !self.checking.is_empty() => {
                    // A bot closed for a replacement writes nothing; its successor checks again.
                    if *self.open.borrow() {
                        self.check_logins(&checked.unwrap_or_default()).await;
                    }
                }
                received = incoming.recv() => match received {
                    Some(Incoming::Connected(session)) => {
                        self.session = Some(session);
                        self.check_logins(&[]).await;
                        self.check_secrets().await;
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
                        let handled = if payload["type"] == "block_actions" {
                            self.tap(&payload).await
                        } else if form::is_submission(&payload) {
                            self.submitted(&payload).await
                        } else {
                            Ok(())
                        };
                        if let Err(error) = handled {
                            eprintln!("prompting-time-server: Slack: an answer failed: {error}");
                        }
                    }
                    Some(Incoming::Flush(flushed)) => {
                        while self.signing_in.join_next().await.is_some() {}
                        let _ = flushed.send(());
                    }
                    None => return,
                },
                event = self.events.recv() => match event {
                    Ok(HostEvent::Changed(
                        AppInvalidation::Conversation { conversation_id }
                        | AppInvalidation::Run { conversation_id, .. },
                    )) => self.refresh(conversation_id, false).await,
                    Ok(HostEvent::Changed(AppInvalidation::Secrets)) => self.check_secrets().await,
                    Ok(HostEvent::Changed(AppInvalidation::Plugin { .. })) => {}
                    Ok(HostEvent::Lagged) | Err(broadcast::error::RecvError::Lagged(_)) => {
                        self.refresh_all().await;
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                },
            }
        }
    }

    /// Handles the messages Matt sent while the bot was disconnected, in the order he sent them:
    /// the top-level ones (conversations.history), and the replies (conversations.replies, which
    /// history doesn't list) in the newest `CAUGHT_UP_THREADS` tasks' threads and in the threads
    /// of the sign-ins that may have been running. A sign-in runs at most
    /// `logins::SIGN_IN_TIMEOUT` from Matt's request, so those are the ones he asked for within
    /// that of the newest message handled, or since. A reply in an older task's thread, or in an
    /// older sign-in's, is missed; read more threads, or those with a task still running, if Matt
    /// loses one that way.
    async fn catch_up(&mut self) {
        let Some(session) = &self.session else {
            return;
        };
        let (channel, matt) = (session.channel.clone(), session.matt.clone());
        let since = threads::ts_before(&self.last_handled, logins::SIGN_IN_TIMEOUT);
        let mut messages = match self.api.history(&channel, &since).await {
            Ok(messages) => messages,
            Err(error) => {
                eprintln!("prompting-time-server: Slack: can't catch up: {error}");
                return;
            }
        };
        let sign_ins = messages.iter().filter(|message| {
            message.user.as_deref() == Some(matt.as_str())
                && matches!(Cli::requested(&message.text), Some(Ok(_)))
        });
        let sign_ins: Vec<String> = sign_ins.map(|message| message.ts.clone()).collect();
        let tracked = match self.store.slack_threads().await {
            Ok(threads) => threads,
            Err(error) => {
                eprintln!(
                    "prompting-time-server: Slack: can't read the threads to catch up: {error}"
                );
                Vec::new()
            }
        };
        let tasks = tracked.iter().rev().take(CAUGHT_UP_THREADS);
        for thread_ts in tasks.map(|thread| &thread.thread_ts).chain(&sign_ins) {
            match self
                .api
                .replies(&channel, thread_ts, &self.last_handled)
                .await
            {
                Ok(replies) => {
                    messages.extend(replies.into_iter().filter(|reply| reply.ts != *thread_ts))
                }
                Err(error) => eprintln!(
                    "prompting-time-server: Slack: can't catch up on a thread's replies: {error}"
                ),
            }
        }
        messages.sort_by_key(|message| threads::ts_order(&message.ts));
        messages.dedup_by(|a, b| a.ts == b.ts);
        for message in messages {
            self.message(message).await;
        }
    }

    /// Handles one message in the DM once: Matt's, new, and written rather than edited.
    async fn message(&mut self, message: Message) {
        let Some(session) = &self.session else {
            return;
        };
        // A reply also sent to the DM is written too, marked `thread_broadcast`.
        if message.user.as_deref() != Some(session.matt.as_str())
            || message
                .subtype
                .as_deref()
                .is_some_and(|subtype| subtype != "thread_broadcast")
            || !threads::is_new(&message.ts, &self.last_handled)
        {
            return;
        }
        if !threads::is_plausible(&message.ts) {
            eprintln!(
                "prompting-time-server: Slack: skipped a message dated {}, ahead of this clock",
                message.ts
            );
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
        } else if let Some(requested) = Cli::requested(&message.text) {
            self.sign_in(requested, &message)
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

    /// A top-level message starts a task, with a thread under the message, on the repo it names.
    /// One that names several asks which, in its thread.
    async fn start_task(&mut self, message: &Message) -> Result<(), String> {
        let workspace = match repos::named(&message.text, &self.known_repos()) {
            Named::Nothing => ConversationWorkspaceRequest::Projectless,
            Named::One { repository, branch } => ConversationWorkspaceRequest::Remote {
                repository,
                git_ref: branch,
            },
            Named::Several(repos) => {
                let channel = &self.session().channel;
                let asked = render::which_repo(&repos);
                return (self
                    .api
                    .post_message(channel, Some(&message.ts), &asked, None))
                .await
                .map(drop);
            }
        };
        self.start_task_in(message, workspace).await
    }

    /// The repos the instance has an environment file for.
    fn known_repos(&self) -> Vec<String> {
        (self.host.handler().core())
            .map(|core| core.cloud_repos())
            .unwrap_or_default()
    }

    /// Starts `message`'s task in `workspace`, with a thread under the message.
    async fn start_task_in(
        &mut self,
        message: &Message,
        workspace: ConversationWorkspaceRequest,
    ) -> Result<(), String> {
        let thread = match self.store.slack_thread(&message.ts).await.map_err(text)? {
            Some(thread) => thread,
            None => {
                let task: ConversationSummary = self
                    .call(Request::CreateConversation(CreateConversationRequest {
                        title: render::title(&message.text),
                        objective: String::new(),
                        constraints: Vec::new(),
                        workspace,
                        routing_profile: RoutingProfile::Balanced,
                    }))
                    .await?;
                let conversation_id = parse_conversation_id(&task.id).map_err(|e| e.message)?;
                // Saved before the status reply, so handling this message again finds the task.
                if let Err(error) = self
                    .store
                    .save_slack_thread(&message.ts, conversation_id)
                    .await
                {
                    // Without its thread, nothing here would follow or steer the task.
                    let request = ArchiveConversationRequest {
                        conversation_id: task.id.clone(),
                    };
                    let archived = self.call::<()>(Request::ArchiveConversation(request)).await;
                    return Err(match archived {
                        Ok(()) => format!(
                            "couldn't keep track of the task ({error}), so I archived it; send it again"
                        ),
                        Err(archiving) => format!(
                            "couldn't keep track of the task ({error}) or archive it ({archiving}), so archive “{}” in the app",
                            task.title
                        ),
                    });
                }
                SlackThread {
                    thread_ts: message.ts.clone(),
                    conversation_id,
                    status_ts: None,
                }
            }
        };
        // Submitted before the status reply, which may fail: the message's command ID makes a
        // second submission of it, when this message is handled again, a no-op.
        self.submit(thread.conversation_id, message).await?;
        if thread.status_ts.is_none() {
            let channel = &self.session().channel;
            // Without its status line the task still posts its questions and result.
            let status_ts = match self
                .api
                .post_message(channel, Some(&message.ts), render::STARTING, None)
                .await
            {
                Ok(status_ts) => status_ts,
                Err(error) => {
                    eprintln!("prompting-time-server: Slack: can't post a task's status: {error}");
                    return Ok(());
                }
            };
            self.store
                .set_slack_status_ts(&message.ts, &status_ts)
                .await
                .map_err(text)?;
            self.shown.entry(thread.conversation_id).or_default().line =
                Some(render::STARTING.to_owned());
        }
        Ok(())
    }

    /// A reply in a task's thread goes to its agent, as the app's composer sends it: it steers a
    /// running turn the provider can steer, and starts a new turn otherwise. "stop" interrupts.
    async fn reply(&mut self, thread_ts: &str, message: &Message) -> Result<(), String> {
        if let Some((cli, replies)) = self.sign_ins.get(thread_ts) {
            self.ask_to_delete_paste(thread_ts).await;
            let (cli, passed_on) = (*cli, replies.send(message.text.clone()).is_ok());
            if passed_on {
                return Ok(());
            }
            self.sign_ins.remove(thread_ts);
            return Err(sign_in_ended(cli));
        }
        let Some(thread) = self.store.slack_thread(thread_ts).await.map_err(text)? else {
            // A thread with no task: one under "status", a task that asked which repo, or a
            // sign-in this bot no longer tracks, such as one a restart ended. What Matt pastes
            // under a sign-in can be the login.
            let session = self.session();
            let root = self.api.thread_root(&session.channel, thread_ts).await?;
            let Some(root) = root.filter(|root| root.user.as_deref() == Some(&session.matt)) else {
                return Ok(());
            };
            if let Some(Ok(cli)) = Cli::requested(&root.text) {
                self.ask_to_delete_paste(thread_ts).await;
                return Err(sign_in_ended(cli));
            }
            // The answer to "which repo?" starts the task the thread's message asked for, once.
            if let Named::Several(asked) = repos::named(&root.text, &self.known_repos()) {
                let Named::One { repository, branch } = repos::named(&message.text, &asked) else {
                    return Err(render::still_which_repo(&asked));
                };
                let workspace = ConversationWorkspaceRequest::Remote {
                    repository,
                    git_ref: branch,
                };
                return self.start_task_in(&root, workspace).await;
            }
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

    /// Asks Matt to delete what he pasted in a sign-in's thread: it can be the login itself, such
    /// as Devin's token, and the bot can delete only its own messages.
    async fn ask_to_delete_paste(&self, thread_ts: &str) {
        let posted = self
            .api
            .post_message(
                &self.session().channel,
                Some(thread_ts),
                render::DELETE_PASTE,
                None,
            )
            .await;
        if let Err(error) = posted {
            eprintln!("prompting-time-server: Slack: can't ask to delete a paste: {error}");
        }
    }

    /// "sign in to <cli>" runs the CLI's login, with the thread under the message for its link and
    /// Matt's reply.
    fn sign_in(&mut self, requested: Result<Cli, String>, message: &Message) -> Result<(), String> {
        let cli = requested.map_err(|name| {
            format!("I can sign in to claude, codex, devin or github, not {name}")
        })?;
        let logins = self
            .logins
            .clone()
            .ok_or("signing in needs PT_FORGE_KEY, the Forge key the instance saves logins with")?;
        let core = self
            .host
            .handler()
            .core()
            .map_err(|_| "conversations are unavailable".to_owned())?;
        self.sign_ins.retain(|_, (_, replies)| !replies.is_closed());
        while self.signing_in.try_join_next().is_some() {}
        let (replies, received) = mpsc::unbounded_channel();
        self.sign_ins.insert(message.ts.clone(), (cli, replies));
        let thread = Thread {
            api: self.api.clone(),
            channel: self.session().channel.clone(),
            ts: message.ts.clone(),
        };
        let open = self.open.clone();
        self.signing_in
            .spawn(run_sign_in(thread, cli, logins, core, received, open));
        Ok(())
    }

    /// The daily check: on the cloud instance, runs the saved logins' status commands in a
    /// sandbox, and checks the logins once they're done; elsewhere, checks them now. One still
    /// running is left to finish.
    async fn daily_check(&mut self) {
        let Some(sandboxes) = self.sandboxes.clone() else {
            return self.check_logins(&[]).await;
        };
        if !self.checking.is_empty() {
            return;
        }
        let Ok(core) = self.host.handler().core() else {
            return;
        };
        self.checking.spawn(async move {
            let checked = match core.store().saved_logins().await {
                Ok(saved) => {
                    tokio::task::spawn_blocking(move || logins::status_failures(&sandboxes, saved))
                        .await
                        .unwrap_or_else(|error| Err(error.to_string()))
                }
                Err(error) => Err(format!("can't read the saved logins: {error}")),
            };
            checked.unwrap_or_else(|error| {
                eprintln!("prompting-time-server: the daily login check: {error}");
                Vec::new()
            })
        });
    }

    /// Checks the saved logins, with `failing` those whose status command failed, and DMs Matt
    /// what he hasn't heard about one ending, ended or failing. A DM that fails to post is tried
    /// again at the next check.
    async fn check_logins(&self, failing: &[SavedLogin]) {
        let (Some(session), Ok(core)) = (&self.session, self.host.handler().core()) else {
            return;
        };
        let notices = match logins::check(&core, SystemTime::now(), failing).await {
            Ok(notices) => notices,
            Err(error) => {
                eprintln!("prompting-time-server: {error}");
                return;
            }
        };
        for (notice, saves) in notices {
            let text = render::login_notice(&notice);
            let told = match self
                .api
                .post_message(&session.channel, None, &text, None)
                .await
            {
                Ok(_) => logins::told(&core, &notice, saves).await,
                Err(error) => Err(format!("Slack: can't tell Matt about a login: {error}")),
            };
            if let Err(error) = told {
                eprintln!("prompting-time-server: {error}");
            }
        }
    }

    /// DMs Matt about each secret that turned stale or failing since he was last told of it. A DM
    /// that fails to post is tried again at the next change of the secrets.
    async fn check_secrets(&self) {
        let (Some(session), Ok(core)) = (&self.session, self.host.handler().core()) else {
            return;
        };
        let notices = match secrets::notices(&core, prompting_time_api::unix_now()).await {
            Ok(notices) => notices,
            Err(error) => return eprintln!("prompting-time-server: {error}"),
        };
        for notice in notices {
            let text = render::secret_notice(&notice);
            let told = match (self.api)
                .post_message(&session.channel, None, &text, None)
                .await
            {
                Ok(_) => secrets::told(&core, &notice).await,
                Err(error) => Err(format!("Slack: can't tell Matt about a secret: {error}")),
            };
            if let Err(error) = told {
                eprintln!("prompting-time-server: {error}");
            }
        }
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

    /// A button tap answers its question or approval, or opens the form that asks its
    /// questions, unless it's already answered or expired.
    async fn tap(&self, payload: &Value) -> Result<(), String> {
        if !self.is_matts(payload) {
            return Ok(());
        }
        let action = &payload["actions"][0];
        let value = action["value"].as_str().unwrap_or_default();
        if let Ok(answer) = serde_json::from_str::<ProposalAnswer>(value) {
            self.call::<()>(Request::AnswerEnvironmentProposal(answer.proposal))
                .await?;
            return self.answered(payload).await;
        }
        if let Ok(open) = serde_json::from_str::<form::Open>(value) {
            let Some((_, questions)) = self.pending(&open.form).await? else {
                return Ok(());
            };
            let (Some(mut view), Some(trigger)) =
                (form::view(&questions), payload["trigger_id"].as_str())
            else {
                return Ok(());
            };
            let opened = form::Opened {
                approval: open.form,
                message_ts: payload["container"]["message_ts"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            };
            view["private_metadata"] = serde_json::to_string(&opened)
                .expect("a form's request encodes as JSON")
                .into();
            return self.api.open_view(trigger, &view).await;
        }
        let Ok(answer) = serde_json::from_str::<Answer>(value) else {
            return Ok(());
        };
        if self.pending(&answer.approval).await?.is_none() {
            return Ok(());
        }
        self.call::<()>(Request::RespondToApproval(RespondToApprovalRequest {
            approval_id: answer.approval,
            response: answer.response,
        }))
        .await?;
        self.answered(payload).await
    }

    /// A submitted form answers its request's questions, unless it's already answered or expired,
    /// and says the answers on the message whose button opened it, in place of its buttons.
    async fn submitted(&self, payload: &Value) -> Result<(), String> {
        let view = &payload["view"];
        let metadata = view["private_metadata"].as_str().unwrap_or_default();
        if !self.is_matts(payload) {
            return Ok(());
        }
        let Ok(opened) = serde_json::from_str::<form::Opened>(metadata) else {
            return Ok(());
        };
        let Some((detail, questions)) = self.pending(&opened.approval).await? else {
            return Ok(());
        };
        let answers = form::answers(view, &questions)?;
        let given: Vec<&str> = (questions.iter())
            .map(|question| answers[&question.id][0].as_str())
            .collect();
        let given = given.join("; ");
        self.call::<()>(Request::RespondToApproval(RespondToApprovalRequest {
            approval_id: opened.approval,
            response: ApprovalResponse::Answers(answers),
        }))
        .await?;
        let (posted, _) = render::approval(&detail, &questions);
        let answered = render::answered(&posted, &given);
        self.api
            .update_message(&self.session().channel, &opened.message_ts, &answered)
            .await
    }

    /// Whether Matt tapped or submitted `payload`.
    fn is_matts(&self, payload: &Value) -> bool {
        (self.session.as_ref())
            .is_some_and(|session| payload["user"]["id"] == session.matt.as_str())
    }

    /// Says on the message whose button `payload` tapped which it was, in place of its buttons.
    async fn answered(&self, payload: &Value) -> Result<(), String> {
        let (Some(channel), Some(ts)) = (
            payload["container"]["channel_id"].as_str(),
            payload["container"]["message_ts"].as_str(),
        ) else {
            return Ok(());
        };
        let posted = payload["message"]["text"].as_str().unwrap_or_default();
        let choice = payload["actions"][0]["text"]["text"]
            .as_str()
            .unwrap_or_default();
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
                    approval: task.newest_pending_approval_id,
                    finished_run: task.current_run_id.filter(|_| finished),
                    proposal: task.environment_proposal.map(|proposal| proposal.sha256),
                    ..Shown::default()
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
            self.refresh(thread.conversation_id, false).await;
        }
    }

    /// Refreshes the thread whose status line has waited longest, now that it may change.
    async fn refresh_due(&mut self) {
        if let Some(conversation_id) = self.waiting.pop_front() {
            self.refresh(conversation_id, true).await;
        }
    }

    async fn refresh(&mut self, conversation_id: ConversationId, turn: bool) {
        if let Err(error) = self.show(conversation_id, turn).await {
            eprintln!("prompting-time-server: Slack: can't update a task's thread: {error}");
        }
    }

    /// Brings the task's thread up to date: the status line is edited in place, which notifies no
    /// one, at most once every `STATUS_EVERY` across the DM, and only on the thread's `turn` while
    /// others wait; a new question or approval, and the result, are new replies, which notify Matt.
    async fn show(&mut self, conversation_id: ConversationId, turn: bool) -> Result<(), String> {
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
        let step = match task.run_status {
            Some(RunStatus::Running) => self.step(&task).await?,
            _ => None,
        };
        let line = render::status_line(&task, step.as_deref());
        if let Some(status_ts) = &thread.status_ts
            && shown.line.as_ref() != Some(&line)
        {
            let now = Instant::now();
            let free = self
                .edited
                .is_none_or(|edited| edited + STATUS_EVERY <= now);
            if free && (turn || self.waiting.is_empty()) {
                self.edited = Some(now);
                self.api.update_message(&channel, status_ts, &line).await?;
                self.shown.entry(conversation_id).or_default().line = Some(line);
            } else if !self.waiting.contains(&conversation_id) {
                self.waiting.push_back(conversation_id);
            }
        }
        if let Some(approval) = &task.newest_pending_approval_id
            && shown.approval.as_ref() != Some(approval)
        {
            self.post_approval(&channel, &thread.thread_ts, approval)
                .await?;
            self.shown.entry(conversation_id).or_default().approval = Some(approval.clone());
        }
        if let Some(proposal) = &task.environment_proposal
            && shown.proposal.as_ref() != Some(&proposal.sha256)
        {
            let (text, blocks) = render::proposal(proposal);
            self.api
                .post_message(&channel, Some(&thread.thread_ts), &text, Some(blocks))
                .await?;
            self.shown.entry(conversation_id).or_default().proposal = Some(proposal.sha256.clone());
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
        let Some((detail, questions)) = self.pending(approval_id).await? else {
            return Ok(());
        };
        let (text, blocks) = render::approval(&detail, &questions);
        self.api
            .post_message(channel, Some(thread_ts), &text, Some(blocks))
            .await
            .map(drop)
    }

    /// The question or approval `approval_id` and its questions, unless it's already answered or
    /// expired.
    async fn pending(
        &self,
        approval_id: &str,
    ) -> Result<Option<(ApprovalDetailSnapshot, Vec<ApprovalQuestionPreview>)>, String> {
        let detail: ApprovalDetailSnapshot = self
            .call(Request::LoadApprovalDetail(LoadApprovalDetailRequest {
                approval_id: approval_id.to_owned(),
            }))
            .await?;
        if detail.status != ApprovalStatus::Pending || detail.response_pending {
            return Ok(None);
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
        Ok(Some((detail, questions)))
    }

    /// The title of the newest step of the task's turn, as the app's timeline shows it.
    async fn step(&self, task: &ConversationSummary) -> Result<Option<String>, String> {
        let page: TimelinePage = self
            .call(Request::LoadTimeline(LoadTimelineRequest {
                conversation_id: task.id.clone(),
                cursor: None,
                limit: STEP_ITEMS,
            }))
            .await?;
        let steps = (page.items.into_iter()).filter(|item| {
            item.kind == TimelineItemKind::Tool
                && Some(&item.run_id) == task.current_run_id.as_ref()
        });
        let newest = steps.max_by_key(|item| item.sequence.parse::<u64>().unwrap_or(0));
        Ok(newest.map(|item| item.content))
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

/// A sign-in's thread.
struct Thread {
    api: Api,
    channel: String,
    ts: String,
}

impl Thread {
    async fn post(&self, text: &str) -> Result<(), String> {
        self.api
            .post_message(&self.channel, Some(&self.ts), text, None)
            .await
            .map(drop)
    }
}

/// One sign-in, in its thread: posts the login's link, passes Matt's reply on, saves the login,
/// and says how it ended. The login's temporary home goes however it ends, a timeout included.
///
/// Closing the bot ends it unless it's saving: a replacement's successor starts from a snapshot
/// taken next and knows nothing of it, so Matt starts it again there. A save under way finishes
/// first, so closing waits for W&B's answer, up to the sign-in's limit.
async fn run_sign_in(
    thread: Thread,
    cli: Cli,
    logins: Arc<Logins>,
    core: Arc<PromptingTime>,
    mut replies: mpsc::UnboundedReceiver<String>,
    mut open: watch::Receiver<bool>,
) {
    let signed_in = timeout(logins.timeout, async {
        let mut login = Login::start(cli, &logins)?;
        let credential = tokio::select! {
            credential = async {
                let prompt = login.prompt().await?;
                thread.post(&render::sign_in_prompt(cli, &prompt)).await?;
                if cli.reads_reply() {
                    let reply = replies.recv().await.ok_or("the bot stopped")?;
                    login.answer(&render::pasted(&reply)).await?;
                }
                login.credential().await
            } => credential?,
            _ = open.wait_for(|open| !*open) => return Ok(None),
        };
        drop(login);
        logins.save(&core, cli, &credential).await.map(Some)
    })
    .await;
    // A reply from here on hears that the sign-in ended.
    drop(replies);
    let text = match signed_in {
        Ok(Ok(Some(unrecorded))) => render::signed_in(cli, unrecorded.as_deref()),
        Ok(Ok(None)) => render::sign_in_restarting(cli),
        Ok(Err(error)) => render::sign_in_failed(cli, &error),
        Err(_) => render::sign_in_timed_out(cli, logins.timeout),
    };
    if let Err(error) = thread.post(&text).await {
        eprintln!("prompting-time-server: Slack: can't say how a sign-in ended: {error}");
    }
}

fn sign_in_ended(cli: Cli) -> String {
    format!(
        "that sign-in has ended; send \"sign in to {}\" to start another",
        cli.name()
    )
}

/// Whether `text` is `word` alone, in any case, perhaps with a question mark, an exclamation mark
/// or a full stop, as "sign in to" takes them.
fn is_word(text: &str, word: &str) -> bool {
    text.trim()
        .trim_end_matches(['?', '!', '.'])
        .eq_ignore_ascii_case(word)
}

/// Whether `id` looks like a Slack member ID: `U` or `W`, then capital letters and digits.
fn is_member_id(id: &str) -> bool {
    id.strip_prefix(['U', 'W']).is_some_and(|rest| {
        (8..=20).contains(&rest.len())
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    })
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}
