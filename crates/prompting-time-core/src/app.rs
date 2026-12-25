use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use eevee_env::shared::Stores;

use crate::providers::eevee::{EnvironmentProposal, FileCopy, ProposalImages, Repos, Synced};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::ai_config::AiConfig;
use crate::context_budget::{ContextBudget, ContextBudgetError};
use crate::context_usage::ContextTokens;
use crate::domain::{
    AgentStatus, Approval, ApprovalId, ApprovalStatus, Conversation, ConversationId, MessageRole,
    ModelChoices, ProviderRun, RemoteRepo, RollupStatus, RunId, Workspace, WorkspaceId,
    valid_model_name,
};
use crate::handoff::{
    ChildAgentOutcome, ChildAgentStatus, DurableDecision, HandoffBuilder, HandoffCapsule,
    HandoffError, HandoffInput, HandoffMessage, UnresolvedFailure,
};
use crate::providers::{
    ApprovalResponse, DispatchCertainty, ProviderAdapter, ProviderErrorCategory, ProviderHealth,
    ProviderId,
};
use crate::router::{
    ProviderRoutingState, ProviderUnavailability, RouteRequest, Router, RoutingCriterion,
    RoutingDecision, RoutingError, RoutingProfile, RoutingReason,
};
#[cfg(test)]
use crate::runtime::DISPATCH_LEASE_STALE_GRACE;
use crate::runtime::{
    FallbackRequest, PreparedRunHandle, RecoveryClaim, RunHandle, RunRequest, RunSupervisor,
    RuntimeError,
};
use crate::store::{
    ApprovalPage, ArchivedConversation, BackupRows, CheckpointedFile, ConversationBinding,
    ConversationMove, ConversationPath, ConversationSettings, EventDetail,
    MAX_CANONICAL_MESSAGE_BYTES, MoveRefusal, MoveSource, NewSubmission, Page, Place,
    ProviderEventRecord, RestoredOrigin, SidebarDetails, Store, StoreChange, StoreError,
    TimelineRecord, backup_session, validate_conversation_settings,
};
use crate::thinking::{ThinkingConfiguration, ThinkingDecision, ThinkingError, ThinkingPreference};
use crate::workspace::{
    CleanupEligibility, WorkspaceError, WorkspaceManager, WorkspaceRequest, WorkspaceSnapshot,
};

const HANDOFF_BUDGET_CHARS: usize = 32_000;
const OBSERVED_CONTROL_UNAVAILABLE: &str =
    "This provider exposes recorded child activity, not an independently controllable chat.";
const WORKTREE_NOT_REBUILT: &str = "This chat's worktree was removed while it was archived, and Prompting Time could not rebuild it";

/// What happened to a chat's worktree when it was restored.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RestoredWorktree {
    /// Its worktree, if it has one, was still there.
    Kept,
    /// The archived-worktree sweep had removed it, and Prompting Time rebuilt it at its base commit.
    Rebuilt,
    /// The sweep had removed it and rebuilding failed, so the chat is read-only.
    NotRebuilt { reason: String },
}

/// What a rebuild that returned `rebuilt` (`rebuild_removed_worktree`) did, as restore and Try again
/// say it; a failure other than the rebuild's own is passed on.
fn restored(rebuilt: Result<bool, AppError>) -> Result<RestoredWorktree, AppError> {
    match rebuilt {
        Ok(false) => Ok(RestoredWorktree::Kept),
        Ok(true) => Ok(RestoredWorktree::Rebuilt),
        Err(AppError::WorktreeNotRebuilt(error)) => Ok(RestoredWorktree::NotRebuilt {
            reason: error.to_string(),
        }),
        Err(error) => Err(error),
    }
}

/// Where a chat that moves here works.
#[derive(Clone, Debug)]
pub enum Arrival {
    /// A chat with no repo: in a scratch folder.
    Scratch,
    /// A cloud task on a repo: in a sandbox, the scratch folder only the instance's.
    Remote(RemoteRepo),
    /// A Mac task on a repo: in a worktree of `clone`, Matt's clone, from `base_commit`.
    Worktree { clone: PathBuf, base_commit: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConversationWorkspace {
    Projectless,
    Isolated(PathBuf),
    Direct(PathBuf),
    /// A repo on GitHub, which only the cloud instance takes (`in_the_cloud`).
    Remote(RemoteRepo),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConversationRequest {
    pub title: String,
    pub objective: String,
    pub constraints: Vec<String>,
    pub workspace: ConversationWorkspace,
    pub routing_profile: RoutingProfile,
}

impl ConversationRequest {
    pub fn projectless(title: impl Into<String>) -> Self {
        let title = title.into();
        Self {
            objective: title.clone(),
            title,
            constraints: Vec::new(),
            workspace: ConversationWorkspace::Projectless,
            routing_profile: RoutingProfile::BestFit,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubmitRequest {
    pub context_budget: Option<ContextBudget>,
    pub thinking: Option<ThinkingPreference>,
    pub command_id: String,
    pub conversation_id: ConversationId,
    pub content: String,
    pub provider_override: Option<ProviderId>,
}

pub struct Submission {
    pub thinking_decision: ThinkingDecision,
    pub handle: RunHandle,
    pub decision: RoutingDecision,
    pub duplicate: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConversationOverview {
    pub context_budget: ContextBudget,
    pub run_context_budget: Option<ContextBudget>,
    pub thinking_preference: ThinkingPreference,
    pub model_choices: ModelChoices,
    /// How full the conversation's context is, as its session last reported it; None until it
    /// reports.
    pub context: Option<ContextTokens>,
    pub thinking_decision: Option<ThinkingDecision>,
    pub thinking_configuration: Option<ThinkingConfiguration>,
    pub conversation: Conversation,
    pub has_children: bool,
    pub summary: Option<String>,
    pub capabilities: ConversationCapabilities,
    pub routing_profile: RoutingProfile,
    pub project_root: Option<PathBuf>,
    pub remote: Option<RemoteRepo>,
    pub run: Option<RunOverview>,
    pub rollup_status: Option<RollupStatus>,
    /// The newest pending approval or question here or in a descendant, which changes when another
    /// request arrives while the conversation already waits.
    pub newest_pending_approval_id: Option<ApprovalId>,
    /// When the backup this chat was restored from was made, in milliseconds; None for a chat
    /// that wasn't restored.
    pub restored_from: Option<i64>,
    /// Whether the chat is moving to the other instance, or moved there.
    pub handoff: Option<ConversationMove>,
    /// Whether the cloud task's session waits while its repo's dependencies are prepared.
    pub preparing_dependencies: bool,
    /// The environment file proposed for the cloud task's repo, which its session waits on Matt
    /// to approve.
    pub environment_proposal: Option<EnvironmentProposal>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConversationCapabilities {
    pub can_send: bool,
    pub can_interrupt: bool,
    pub can_archive: bool,
    pub can_route: bool,
    /// Whether the chat is read-only only because its worktree couldn't be rebuilt, which
    /// rebuild_worktree tries again.
    pub can_rebuild_worktree: bool,
    pub unavailable_reason: Option<String>,
}

impl From<ConversationBinding> for ConversationCapabilities {
    fn from(binding: ConversationBinding) -> Self {
        let managed = matches!(binding, ConversationBinding::Managed);
        Self {
            can_send: managed,
            can_interrupt: managed,
            can_archive: managed,
            can_route: managed,
            can_rebuild_worktree: false,
            unavailable_reason: (!managed).then(|| OBSERVED_CONTROL_UNAVAILABLE.to_owned()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RunOverview {
    pub id: RunId,
    pub provider: ProviderId,
    pub status: crate::domain::RunStatus,
}

impl From<ProviderRun> for RunOverview {
    fn from(run: ProviderRun) -> Self {
        Self {
            id: run.id,
            provider: run.provider,
            status: run.status,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimelineSnapshot {
    pub events: Page<TimelineRecord>,
    pub approvals: ApprovalPage,
    pub active_compaction: Option<crate::context_compaction::CompactionActivity>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApprovalDetail {
    pub id: ApprovalId,
    pub status: crate::domain::ApprovalStatus,
    pub response_pending: bool,
    pub agent_path: Vec<String>,
    pub agent_path_truncated: bool,
    pub operation: String,
    pub scope: String,
    pub input: Option<crate::domain::UserInputRequest>,
    pub details: Option<crate::domain::ApprovalRequestDetails>,
    pub question_count: u32,
    pub truncated: bool,
}

impl From<crate::store::ApprovalDetailRecord> for ApprovalDetail {
    fn from(approval: crate::store::ApprovalDetailRecord) -> Self {
        Self {
            id: approval.id,
            status: approval.status,
            response_pending: approval.response_pending,
            agent_path: approval.agent_path,
            agent_path_truncated: approval.agent_path_truncated,
            operation: approval.operation,
            scope: approval.scope,
            input: approval.input.map(|mut input| {
                for (index, question) in input.questions.iter_mut().enumerate() {
                    question.id = format!("question-{}", index + 1);
                }
                input
            }),
            details: approval.details,
            question_count: approval.question_count,
            truncated: approval.truncated,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InspectorSnapshot {
    pub workspace: WorkspaceSnapshot,
    pub execution_path: PathBuf,
    pub owned_worktree: bool,
    pub cleanup: CleanupEligibility,
    pub run: Option<RunOverview>,
    pub routing: Option<RoutingDecision>,
    pub handoff: Option<String>,
    pub active_descendant_count: usize,
}

/// The folder in the app's data folder where eevee-chat keeps each provider's model list, which
/// it reads again from the CLI once stale.
const MODEL_CHOICES_DIR: &str = "model-choices";

pub struct PromptingTime {
    store: Store,
    router: Router,
    workspace_manager: WorkspaceManager,
    providers: HashMap<ProviderId, Arc<dyn ProviderAdapter>>,
    supervisor: RunSupervisor,
    submissions: Mutex<()>,
    /// How long an archived chat keeps its app-owned worktree.
    archived_worktree_ttl: Duration,
    /// Taken by the archived-worktree sweep for each worktree it removes and by restore, so
    /// restoring a chat never races the removal of its worktree.
    worktree_cleanup: Mutex<()>,
    /// The CLIs whose saved login failed, such as an expired one: new turns aren't routed to them
    /// until it's set right (`set_login_failed`).
    failed_logins: std::sync::Mutex<HashSet<ProviderId>>,
    /// Whether this is the cloud instance (`in_the_cloud`), which takes chats on a repo and
    /// refuses chats on a folder.
    in_the_cloud: bool,
    /// The cloud instance's repos and their dependency stores, which its tasks on a repo start
    /// from; None when eevee's config can't be read.
    cloud_repos: Option<Repos>,
    /// Waited at twice by a setter between its checks and its write, so a test can try to begin
    /// a move there.
    #[cfg(test)]
    setting_checked: Option<Arc<tokio::sync::Barrier>>,
}

impl PromptingTime {
    pub fn new(
        store: Store,
        router: Router,
        workspace_manager: WorkspaceManager,
        providers: Vec<Arc<dyn ProviderAdapter>>,
        max_root_runs: usize,
    ) -> Result<Self, AppError> {
        let supervisor = RunSupervisor::new(store.clone(), providers.clone(), max_root_runs)?;
        let providers = providers
            .into_iter()
            .map(|provider| (provider.id(), provider))
            .collect();
        Ok(Self {
            store,
            router,
            workspace_manager,
            providers,
            supervisor,
            submissions: Mutex::new(()),
            archived_worktree_ttl: AiConfig::default().archived_worktree_ttl(),
            worktree_cleanup: Mutex::new(()),
            failed_logins: std::sync::Mutex::default(),
            in_the_cloud: false,
            cloud_repos: None,
            #[cfg(test)]
            setting_checked: None,
        })
    }

    /// Takes new chats on a repo among `repos`, as the cloud instance does, whose agents run in
    /// sandboxes started from the repo's dependency store, one with no environment file once Matt
    /// approves the one proposed, and refuses chats on a folder, which no sandbox holds. Without
    /// it, as on the Mac, a chat on a repo is refused.
    pub fn in_the_cloud(mut self, repos: Option<Repos>) -> Self {
        self.in_the_cloud = true;
        if let Some(repos) = &repos {
            repos.tell(self.store.clone());
        }
        self.cloud_repos = repos;
        self
    }

    /// The repos the cloud instance's tasks can start on: those with an environment file.
    pub fn cloud_repos(&self) -> Vec<String> {
        (self.cloud_repos.as_ref())
            .map(|repos| repos.stores.repos())
            .unwrap_or_default()
    }

    /// Sets how long an archived chat keeps its app-owned worktree, as config.json says.
    pub fn with_archived_worktree_ttl(mut self, ttl: Duration) -> Self {
        self.archived_worktree_ttl = ttl;
        self
    }

    pub async fn create_conversation(
        &self,
        request: ConversationRequest,
    ) -> Result<Conversation, AppError> {
        self.create_conversation_with_workspace(request)
            .await
            .map(|(conversation, _)| conversation)
    }

    async fn create_conversation_with_workspace(
        &self,
        request: ConversationRequest,
    ) -> Result<(Conversation, Workspace), AppError> {
        let settings = ConversationSettings {
            objective: request.objective,
            constraints: request.constraints,
            routing_profile: request.routing_profile,
        };
        validate_conversation_settings(&settings)?;
        let conversation_id = ConversationId::new();
        let (workspace_request, remote) = match (self.in_the_cloud, request.workspace) {
            (true, ConversationWorkspace::Isolated(_) | ConversationWorkspace::Direct(_)) => {
                return Err(AppError::FolderTasksRefused);
            }
            (false, ConversationWorkspace::Remote(_)) => return Err(AppError::RepoTasksOnCloud),
            (true, ConversationWorkspace::Remote(remote)) => {
                let repos = self.cloud_repos.as_ref().ok_or_else(|| {
                    AppError::InvalidRemote("The cloud instance can't read eevee's config.".into())
                })?;
                check_remote(&repos.stores, &remote)?;
                (WorkspaceRequest::projectless(conversation_id), Some(remote))
            }
            (_, ConversationWorkspace::Projectless) => {
                (WorkspaceRequest::projectless(conversation_id), None)
            }
            (_, ConversationWorkspace::Isolated(path)) => {
                (WorkspaceRequest::isolated_for(conversation_id, path), None)
            }
            (_, ConversationWorkspace::Direct(path)) => {
                (WorkspaceRequest::direct_for(conversation_id, path), None)
            }
        };
        let prepared = self
            .workspace_manager
            .prepare_for_persistence(workspace_request)
            .await?;
        let workspace = Workspace {
            remote,
            ..prepared.workspace(WorkspaceId::new())
        };
        match self
            .store
            .create_configured_conversation(conversation_id, request.title, &workspace, &settings)
            .await
        {
            Ok(conversation) => {
                prepared.commit();
                Ok((conversation, workspace))
            }
            Err(source) => {
                let cleanup_error = prepared.rollback().await.err();
                Err(AppError::ConversationPersistence {
                    source,
                    cleanup_error,
                })
            }
        }
    }

    pub async fn create_conversation_overview(
        &self,
        request: ConversationRequest,
    ) -> Result<ConversationOverview, AppError> {
        let routing_profile = request.routing_profile;
        let (conversation, workspace) = self.create_conversation_with_workspace(request).await?;
        Ok(ConversationOverview {
            thinking_preference: ThinkingPreference::Auto,
            model_choices: ModelChoices::new(),
            context: None,
            context_budget: ContextBudget::default(),
            run_context_budget: None,
            thinking_decision: None,
            thinking_configuration: None,
            conversation,
            has_children: false,
            summary: None,
            capabilities: ConversationBinding::Managed.into(),
            routing_profile,
            project_root: workspace.project_root,
            remote: workspace.remote,
            run: None,
            rollup_status: None,
            newest_pending_approval_id: None,
            restored_from: None,
            handoff: None,
            preparing_dependencies: false,
            environment_proposal: None,
        })
    }

    /// The root chats changed after `since` (all when None) whose latest run has finished:
    /// completed, failed or interrupted, with nothing waiting or running. Oldest change first.
    pub async fn finished_conversations(
        &self,
        since: Option<i64>,
    ) -> Result<Vec<ConversationOverview>, AppError> {
        let mut finished = Vec::new();
        for conversation_id in self.store.backup_candidates(since).await? {
            let overview = self.load_conversation_overview(conversation_id).await?;
            if matches!(
                overview.rollup_status,
                Some(RollupStatus::Completed | RollupStatus::Failed | RollupStatus::Interrupted)
            ) {
                finished.push(overview);
            }
        }
        Ok(finished)
    }

    /// Makes `rows`, a backup's copy of a chat, a new projectless chat here, with new IDs, and
    /// returns its ID. The copy resumes the CLI session `rows` keep once `place` has put the CLI's
    /// saved session where the copy, given its ID and folder, resumes it; `place` isn't asked when
    /// a chat here has that session, as two chats on one session would each continue the other's,
    /// and the copy then continues with the chat's messages as context. A copy that `replaces`
    /// the task's copies here takes the session from them, as they're archived once it's made.
    pub async fn restore_copy(
        &self,
        rows: BackupRows,
        origin: &RestoredOrigin,
        replaces: bool,
        place: impl FnOnce(ConversationId, &std::path::Path) -> bool,
    ) -> Result<ConversationId, AppError> {
        let conversation_id = ConversationId::new();
        let prepared = self
            .workspace_manager
            .prepare_for_persistence(WorkspaceRequest::projectless(conversation_id))
            .await?;
        let workspace = prepared.workspace(WorkspaceId::new());
        let restored = async {
            let resumes = match backup_session(&rows) {
                Some((provider, native)) => {
                    let taken_from = replaces.then_some(origin.source_id.as_str());
                    if self.store.native_session_held(native, taken_from).await? {
                        false
                    } else {
                        // What a replaced copy opened of the session here lets go of it.
                        self.release_session(provider, native).await;
                        place(conversation_id, &workspace.execution_path)
                    }
                }
                None => false,
            };
            (self.store)
                .restore_copy(conversation_id, &workspace, rows, origin, resumes)
                .await
        };
        match restored.await {
            Ok(()) => {
                prepared.commit();
                Ok(conversation_id)
            }
            Err(source) => {
                let cleanup_error = prepared.rollback().await.err();
                Err(AppError::ConversationPersistence {
                    source,
                    cleanup_error,
                })
            }
        }
    }

    /// Lets go of the session of the newest CLI of `conversation_id` while none of its turns is
    /// queued, running or waiting, holding off new ones meanwhile, so what the CLI saved holds the
    /// chat's last turn, as a backup carries it. Returns that CLI and session; None while a turn is
    /// on, or when the chat has none.
    pub async fn release_finished_session(
        &self,
        conversation_id: ConversationId,
    ) -> Result<Option<(ProviderId, String)>, AppError> {
        let _submission = self.submissions.lock().await;
        let Some(provider) = self.store.latest_provider(conversation_id).await? else {
            return Ok(None);
        };
        let session = self
            .store
            .load_provider_session(conversation_id, provider)
            .await?;
        let Some(session) = session else {
            return Ok(None);
        };
        if self.store.turn_on(conversation_id).await? {
            return Ok(None);
        }
        self.release_session(provider, &session.native_id).await;
        Ok(Some((provider, session.native_id)))
    }

    /// The source's first step of the move `handoff_id`: once no turn is being submitted, makes
    /// the chat read-only, moving `to`, and says what moves (`Store::begin_move`).
    pub async fn begin_move(
        &self,
        handoff_id: &str,
        conversation_id: ConversationId,
        to: Place,
    ) -> Result<MoveSource, AppError> {
        let _submission = self.submissions.lock().await;
        Ok(self
            .store
            .begin_move(handoff_id, conversation_id, to)
            .await?)
    }

    /// Lets go of `provider`'s session `native_id` here, so the files of a chat moving away are
    /// whole and one moving back opens them anew (`ProviderAdapter::release_session`).
    pub async fn release_session(&self, provider: ProviderId, native_id: &str) {
        if let Some(adapter) = self.providers.get(&provider) {
            adapter.release_session(native_id).await;
        }
    }

    /// Lets go of what the sessions of `conversation_id`, archived or moved away, hold here: on the
    /// cloud instance a task on a repo's dependency store (`ProviderAdapter::release_conversation`).
    pub async fn release_conversation(&self, conversation_id: ConversationId) {
        for adapter in self.providers.values() {
            adapter.release_conversation(conversation_id).await;
        }
    }

    /// The destination's commit of the move `handoff_id`: `rows`, the moved chat, become the
    /// active chat `conversation_id` with the same IDs, in the folder `arrival` says, which `fill`
    /// fills first: a chat with no repo, or a cloud task on one, in the scratch folder of the
    /// marker its earlier move away left, or a new one; a Mac task on a repo in its worktree of
    /// the repo's clone.
    pub async fn accept_move(
        &self,
        handoff_id: &str,
        conversation_id: ConversationId,
        rows: &BackupRows,
        arrival: Arrival,
        fill: impl FnOnce(&std::path::Path) -> std::io::Result<()>,
    ) -> Result<(), AppError> {
        let unfilled = |error: std::io::Error| StoreError::InvalidData {
            entity: "handoff",
            detail: format!("the chat's folder can't be filled: {error}"),
        };
        let (request, remote) = match arrival {
            Arrival::Scratch => (WorkspaceRequest::projectless(conversation_id), None),
            Arrival::Remote(remote) => {
                let repos = (self.cloud_repos.as_ref()).ok_or(AppError::RepoTasksOnCloud)?;
                check_remote(&repos.stores, &remote)?;
                (WorkspaceRequest::projectless(conversation_id), Some(remote))
            }
            Arrival::Worktree { clone, base_commit } => (
                WorkspaceRequest::moved_for(conversation_id, clone, base_commit),
                None,
            ),
        };
        let marker = self.store.conversation_move(conversation_id).await?;
        let scratch = matches!(request, WorkspaceRequest::Projectless { .. });
        if scratch && marker.is_some_and(|marker| marker.moved) {
            let workspace = self.store.load_workspace(conversation_id).await?;
            // Only a scratch folder is emptied: a marker on a folder of Matt's keeps it.
            if workspace.project_root.is_none() {
                let filled = std::fs::read_dir(&workspace.execution_path).and_then(|entries| {
                    for entry in entries {
                        let entry = entry?;
                        match entry.file_type()?.is_dir() {
                            true => remove_folder(&entry.path())?,
                            false => std::fs::remove_file(entry.path())?,
                        }
                    }
                    fill(&workspace.execution_path)
                });
                filled.map_err(unfilled)?;
                let workspace = Workspace {
                    remote,
                    ..workspace
                };
                self.store
                    .accept_move(handoff_id, conversation_id, &workspace, rows)
                    .await?;
                return Ok(());
            }
        }
        let prepared = self
            .workspace_manager
            .prepare_for_persistence(request)
            .await?;
        let workspace = Workspace {
            remote,
            ..prepared.workspace(WorkspaceId::new())
        };
        let accepted = match fill(&workspace.execution_path) {
            Ok(()) => {
                self.store
                    .accept_move(handoff_id, conversation_id, &workspace, rows)
                    .await
            }
            Err(error) => Err(unfilled(error)),
        };
        match accepted {
            Ok(()) => {
                prepared.commit();
                Ok(())
            }
            Err(source) => {
                let cleanup_error = prepared.rollback().await.err();
                Err(AppError::ConversationPersistence {
                    source,
                    cleanup_error,
                })
            }
        }
    }

    /// The folder this instance keeps its data in.
    pub fn data_dir(&self) -> &std::path::Path {
        self.workspace_manager.app_data_dir()
    }

    pub async fn submit(&self, request: SubmitRequest) -> Result<Submission, AppError> {
        self.require_managed_conversation(request.conversation_id)
            .await?;
        validate_submit(&request)?;
        let _submission = self.submissions.lock().await;
        let request_hash = submission_hash(&request);
        if let Some(existing) = self.store.load_submission(&request.command_id).await? {
            if existing.run.conversation_id != request.conversation_id
                || existing.request_hash != request_hash
            {
                return Err(StoreError::CommandConflict {
                    command_id: request.command_id,
                }
                .into());
            }
            return Ok(Submission {
                thinking_decision: existing.thinking_decision,
                handle: self
                    .supervisor
                    .existing_handle(existing.run, existing.fallback_run),
                decision: existing.routing_decision,
                duplicate: true,
            });
        }
        let context_budget = request
            .context_budget
            .unwrap_or_else(ContextBudget::provider_default);
        let thinking_decision = match request.thinking.clone() {
            Some(preference) => ThinkingDecision::resolve(preference, &request.content)?,
            None => ThinkingDecision::provider_default(),
        };
        let conversation = self
            .store
            .load_conversation(request.conversation_id)
            .await?;
        if conversation.archived {
            return Err(StoreError::ConversationArchived(conversation.id).into());
        }
        self.require_staying(request.conversation_id).await?;
        // Restore rebuilds a removed worktree, and a chat whose rebuild failed is read-only. A send
        // that still arrives tries again, so it gets a clear error rather than an agent that
        // cannot find its folder. The sweep removes only archived chats' worktrees, so the check
        // needs no lock and an ordinary send never waits for a removal.
        if self
            .store
            .load_removed_worktree(request.conversation_id)
            .await?
            .is_some()
        {
            let _cleanup = self.worktree_cleanup.lock().await;
            self.rebuild_removed_worktree(request.conversation_id)
                .await?;
        }
        let settings = self
            .store
            .load_conversation_settings(request.conversation_id)
            .await?;
        let workspace = self.store.load_workspace(request.conversation_id).await?;
        let routing_states = self.routing_states().await;
        let mut route = RouteRequest::builder(&request.content)
            .eligible(routing_states)
            .usage(self.store.provider_usage().await?)
            .profile(settings.routing_profile);
        if let Some(provider) = self.store.latest_provider(request.conversation_id).await? {
            route = route.current_provider(provider);
        }
        if let Some(provider) = request.provider_override {
            route = route.override_provider(provider);
        }
        let decision = self.router.route(route.build())?;
        let native_session = self
            .store
            .load_provider_session(request.conversation_id, decision.provider)
            .await?;
        let switched = self
            .store
            .latest_provider(request.conversation_id)
            .await?
            .is_some_and(|provider| provider != decision.provider);
        let handoff = if native_session.is_none() || switched {
            Some(
                self.build_handoff(
                    request.conversation_id,
                    decision.provider,
                    &request.content,
                    &settings,
                    &workspace,
                    None,
                )
                .await?,
            )
        } else {
            None
        };
        let fallback = if request.provider_override.is_none() {
            decision
                .eligible_providers
                .iter()
                .copied()
                .find(|provider| *provider != decision.provider)
        } else {
            None
        };
        let fallback = match fallback {
            Some(provider) => {
                let session = self
                    .store
                    .load_provider_session(request.conversation_id, provider)
                    .await?;
                let capsule = self
                    .build_handoff(
                        request.conversation_id,
                        provider,
                        &request.content,
                        &settings,
                        &workspace,
                        Some(UnresolvedFailure::ProviderRejectedBeforeDispatch),
                    )
                    .await?;
                Some(FallbackRequest {
                    provider,
                    native_session_id: session.map(|session| session.native_id),
                    turn: crate::providers::TurnRequest::new(&capsule.rendered)
                        .with_context_budget(context_budget)
                        .with_thinking(thinking_decision.clone()),
                    handoff_rendered: Some(capsule.rendered),
                    handoff_hash: Some(capsule.content_hash),
                    routing_decision: Some(Box::new(RoutingDecision {
                        provider,
                        reason: RoutingReason::SafeFallback,
                        override_provider: None,
                        rationale: vec![
                            RoutingCriterion::EligibleProviders {
                                providers: decision.eligible_providers.clone(),
                            },
                            RoutingCriterion::SafeFallback {
                                from: decision.provider,
                                to: provider,
                            },
                        ],
                        explanation: format!(
                            "Selected {provider:?} because the first provider rejected the request before any mutation"
                        ),
                        ..decision.clone()
                    })),
                })
            }
            None => None,
        };
        let prompt = match &handoff {
            Some(capsule) => capsule.rendered.clone(),
            None => request.content.clone(),
        };
        let turn_prompt = prompt.clone();
        let mut run_request = RunRequest::new(
            request.conversation_id,
            workspace.execution_path,
            decision.provider,
            crate::providers::TurnRequest::new(prompt)
                .with_thinking(thinking_decision.clone())
                .with_context_budget(context_budget),
        )
        .on(workspace.remote);
        if let Some(session) = native_session {
            run_request = run_request.resume(session.native_id);
        }
        if let Some(fallback) = fallback {
            run_request = run_request.with_fallback_request(fallback);
        }
        let PreparedRunHandle { handle, duplicate } = self
            .supervisor
            .submit_persisted(
                run_request,
                NewSubmission {
                    context_budget,
                    thinking_decision: thinking_decision.clone(),
                    command_id: request.command_id,
                    request_hash,
                    conversation_id: request.conversation_id,
                    provider: decision.provider,
                    content: request.content,
                    routing_decision: decision.clone(),
                    handoff_rendered: handoff.as_ref().map(|capsule| capsule.rendered.clone()),
                    handoff_hash: handoff.map(|capsule| capsule.content_hash),
                    turn_prompt,
                },
            )
            .await?;
        Ok(Submission {
            thinking_decision,
            handle,
            decision,
            duplicate,
        })
    }

    pub async fn steer_conversation(
        &self,
        conversation_id: ConversationId,
        run_id: RunId,
        text: &str,
    ) -> Result<(), AppError> {
        self.require_conversation_run(conversation_id, run_id)
            .await?;
        self.supervisor
            .steer(run_id, text)
            .await
            .map_err(Into::into)
    }

    async fn require_managed_conversation(
        &self,
        conversation_id: ConversationId,
    ) -> Result<(), AppError> {
        if !matches!(
            self.store.conversation_binding(conversation_id).await?,
            ConversationBinding::Managed
        ) {
            return Err(AppError::UnsupportedConversationControl { conversation_id });
        }
        Ok(())
    }

    /// Refuses a chat that is moving to the other instance, or moved there: it takes no turn and
    /// no change here.
    async fn require_staying(&self, conversation_id: ConversationId) -> Result<(), AppError> {
        match self.store.conversation_move(conversation_id).await? {
            Some(ConversationMove { moved: false, to }) => {
                Err(StoreError::MoveRefused(MoveRefusal::Moving(to)).into())
            }
            Some(ConversationMove { moved: true, to }) => {
                Err(StoreError::MoveRefused(MoveRefusal::Moved(to)).into())
            }
            None => Ok(()),
        }
    }

    async fn require_conversation_run(
        &self,
        conversation_id: ConversationId,
        run_id: RunId,
    ) -> Result<(), AppError> {
        self.require_managed_conversation(conversation_id).await?;
        self.require_staying(conversation_id).await?;
        if self.store.load_run(run_id).await?.conversation_id != conversation_id {
            return Err(AppError::RunConversationMismatch {
                conversation_id,
                run_id,
            });
        }
        Ok(())
    }

    pub async fn respond_to_approval_id(
        &self,
        approval_id: ApprovalId,
        response: ApprovalResponse,
    ) -> Result<(), AppError> {
        let approval = self.store.load_approval_by_id(approval_id).await?;
        if approval.status != ApprovalStatus::Pending {
            return Err(AppError::StaleApproval {
                run_id: approval.run_id,
                request_id: approval_id.to_string(),
            });
        }
        let provider_request_id =
            approval
                .provider_request_id
                .clone()
                .ok_or_else(|| StoreError::InvalidData {
                    entity: "approval",
                    detail: "pending approval is missing its provider request identifier"
                        .to_owned(),
                })?;
        let response = remap_approval_response(&approval, response)?;
        self.supervisor
            .respond(approval.run_id, &provider_request_id, response)
            .await
            .map_err(Into::into)
    }

    pub async fn interrupt_conversation(
        &self,
        conversation_id: ConversationId,
        run_id: RunId,
    ) -> Result<(), AppError> {
        self.require_conversation_run(conversation_id, run_id)
            .await?;
        self.supervisor.interrupt(run_id).await.map_err(Into::into)
    }

    pub async fn set_thinking_preference(
        &self,
        conversation_id: ConversationId,
        preference: ThinkingPreference,
    ) -> Result<(), AppError> {
        self.require_managed_conversation(conversation_id).await?;
        let _submission = self.submissions.lock().await;
        self.require_staying(conversation_id).await?;
        preference.validate()?;
        #[cfg(test)]
        if let Some(checked) = &self.setting_checked {
            checked.wait().await;
            checked.wait().await;
        }
        self.store
            .set_thinking_preference(conversation_id, &preference)
            .await?;
        Ok(())
    }

    pub async fn set_context_budget(
        &self,
        conversation_id: ConversationId,
        preference: ContextBudget,
    ) -> Result<(), AppError> {
        self.require_managed_conversation(conversation_id).await?;
        let _submission = self.submissions.lock().await;
        self.require_staying(conversation_id).await?;
        preference.validate()?;
        #[cfg(test)]
        if let Some(checked) = &self.setting_checked {
            checked.wait().await;
            checked.wait().await;
        }
        self.store
            .set_context_budget(conversation_id, &preference)
            .await?;
        Ok(())
    }

    /// Sets the model the conversation runs on `provider`, as its CLI's `--model` takes it, from
    /// its next turn there (a running turn keeps its model); None takes the provider back to its
    /// configured model. Codex on this Mac runs its shared app-server's model whatever is chosen.
    pub async fn set_model_choice(
        &self,
        conversation_id: ConversationId,
        provider: ProviderId,
        model: Option<String>,
    ) -> Result<(), AppError> {
        self.require_managed_conversation(conversation_id).await?;
        let _submission = self.submissions.lock().await;
        self.require_staying(conversation_id).await?;
        if model
            .as_deref()
            .is_some_and(|model| !valid_model_name(model))
        {
            return Err(AppError::InvalidModelChoice);
        }
        self.store
            .set_model_choice(conversation_id, provider, model.as_deref())
            .await?;
        Ok(())
    }

    /// Sets how Auto picks the provider for the conversation's next turns.
    pub async fn set_routing_profile(
        &self,
        conversation_id: ConversationId,
        profile: RoutingProfile,
    ) -> Result<(), AppError> {
        self.require_managed_conversation(conversation_id).await?;
        let _submission = self.submissions.lock().await;
        self.require_staying(conversation_id).await?;
        self.store
            .set_routing_profile(conversation_id, profile)
            .await?;
        Ok(())
    }

    /// The models and efforts `provider` offers, from eevee-chat's list kept in the data
    /// folder's `model-choices`: the kept list, or with `refresh` one read from the CLI now.
    /// Reading one runs the CLI, so it runs on a blocking thread.
    pub async fn model_choices(
        &self,
        provider: ProviderId,
        refresh: bool,
    ) -> Result<eevee_chat::choices::Choices, AppError> {
        let lists = self
            .workspace_manager
            .app_data_dir()
            .join(MODEL_CHOICES_DIR);
        let ai = match provider {
            ProviderId::Claude => eevee_chat::choices::Ai::Claude,
            ProviderId::Codex => eevee_chat::choices::Ai::Codex,
            ProviderId::Devin => eevee_chat::choices::Ai::Devin,
        };
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&lists)
                .map_err(|error| format!("can't create {}: {error}", lists.display()))?;
            eevee_chat::actions::choices(&lists, ai, refresh).map_err(|error| error.message)
        })
        .await
        .map_err(|_| AppError::ModelChoices("the model list's read stopped".into()))?
        .map_err(AppError::ModelChoices)
    }

    pub async fn archive(&self, conversation_id: ConversationId) -> Result<(), AppError> {
        self.require_managed_conversation(conversation_id).await?;
        self.store.archive_conversation(conversation_id).await?;
        self.release_conversation(conversation_id).await;
        Ok(())
    }

    /// Removes the app-owned worktrees of chats archived longer than the archived-worktree TTL,
    /// with their branches and base references, and returns how many it removed. It keeps a
    /// worktree with changes, commits of its own, or a running process, or one a chat that is not
    /// archived works in, and records why on its workspace. Each run checks the kept ones again,
    /// running `git status` in each before moving anything; if many kept worktrees make that slow,
    /// skip recently checked ones.
    pub async fn remove_expired_worktrees(&self) -> Result<usize, AppError> {
        let mut after = None;
        let mut removed = 0;
        loop {
            // Held while one worktree is checked and removed, so a chat restored meanwhile either
            // waits for the removal to finish or is no longer archived when this reads it.
            let _cleanup = self.worktree_cleanup.lock().await;
            let Some(workspace) = self
                .store
                .next_expired_worktree(self.archived_worktree_ttl, after)
                .await?
            else {
                return Ok(removed);
            };
            after = Some(workspace.id);
            let kept = if self
                .store
                .path_used_by_active_conversation(&workspace.execution_path)
                .await?
            {
                Some("a chat that is not archived works in it".to_owned())
            } else {
                let removal = async {
                    let lease = self.workspace_manager.lease(&workspace).await?;
                    // `git status` in place first, so a worktree that stays never moves: removal
                    // checks again from quarantine, and a quit during it would strand the changes.
                    if let CleanupEligibility::Blocked(blocker) =
                        self.workspace_manager.cleanup_eligibility(&lease).await?
                    {
                        return Err(WorkspaceError::RemovalBlocked { blocker });
                    }
                    self.workspace_manager.remove_owned(&lease).await
                };
                match removal.await {
                    Ok(()) => None,
                    // The folder went, though a step after it failed, such as deleting the
                    // branch, which a concurrent git gc or fetch can lock: the worktree is removed.
                    Err(_) if crate::workspace::path_is_missing(&workspace.execution_path) => None,
                    Err(WorkspaceError::RemovalBlocked { blocker }) => Some(blocker.to_string()),
                    Err(error) => Some(error.to_string()),
                }
            };
            if kept.is_none() {
                removed += 1;
            }
            self.store
                .record_worktree_cleanup(workspace.id, kept.as_deref())
                .await?;
        }
    }

    /// Archived root conversations, most recently archived first.
    pub async fn list_archived_conversations(
        &self,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<Page<ArchivedConversation>, AppError> {
        self.store
            .list_archived_conversations(cursor, limit)
            .await
            .map_err(Into::into)
    }

    /// Puts an archived chat back in the sidebar with its history and its worktree, rebuilding the
    /// worktree if the archived-worktree sweep removed it; the sweep skips the chat from then on.
    /// The chat is restored even when rebuilding fails; it is then read-only.
    pub async fn restore(
        &self,
        conversation_id: ConversationId,
    ) -> Result<RestoredWorktree, AppError> {
        self.require_managed_conversation(conversation_id).await?;
        let _cleanup = self.worktree_cleanup.lock().await;
        let worktree = restored(self.rebuild_removed_worktree(conversation_id).await)?;
        self.store.restore_conversation(conversation_id).await?;
        Ok(worktree)
    }

    /// Tries again to rebuild the worktree of a restored chat that is read-only because its rebuild
    /// failed, as Try again in its composer does, and says what happened.
    pub async fn rebuild_worktree(
        &self,
        conversation_id: ConversationId,
    ) -> Result<RestoredWorktree, AppError> {
        self.require_managed_conversation(conversation_id).await?;
        let _cleanup = self.worktree_cleanup.lock().await;
        restored(self.rebuild_removed_worktree(conversation_id).await)
    }

    /// Recreates the conversation's worktree at its recorded folder, branch, and base commit if the
    /// archived-worktree sweep removed it, and returns whether it did. The caller holds
    /// `worktree_cleanup`.
    async fn rebuild_removed_worktree(
        &self,
        conversation_id: ConversationId,
    ) -> Result<bool, AppError> {
        let workspace = match self.store.load_removed_worktree(conversation_id).await? {
            Some(workspace) => workspace,
            // An app-owned worktree whose folder was deleted by hand before any sweep marked it
            // removed is rebuilt the same way: prepare_rebuild drops git's stale entry for it. It is
            // marked removed first, so a rebuild that fails leaves the chat read-only and the next
            // send tries again, as for one the sweep removed.
            None => match self.store.load_workspace(conversation_id).await {
                Ok(workspace)
                    if workspace.owned_worktree
                        && crate::workspace::path_is_missing(&workspace.execution_path) =>
                {
                    self.store
                        .record_worktree_cleanup(workspace.id, None)
                        .await?;
                    workspace
                }
                _ => return Ok(false),
            },
        };
        let prepared = self
            .workspace_manager
            .prepare_rebuild(&workspace)
            .await
            .map_err(AppError::WorktreeNotRebuilt)?;
        if let Err(error) = self.store.record_worktree_rebuilt(&workspace).await {
            prepared.rollback().await?;
            return Err(error.into());
        }
        prepared.commit();
        Ok(true)
    }

    pub async fn list_conversations(
        &self,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<Page<Conversation>, AppError> {
        self.store
            .list_conversations(cursor, limit)
            .await
            .map_err(Into::into)
    }

    pub async fn list_conversation_overviews(
        &self,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<Page<ConversationOverview>, AppError> {
        let page = self.store.list_active_conversations(cursor, limit).await?;
        Ok(Page {
            items: self.conversation_overviews(page.items).await?,
            next_cursor: page.next_cursor,
        })
    }

    pub async fn list_child_conversation_overviews(
        &self,
        parent_id: ConversationId,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<Page<ConversationOverview>, AppError> {
        let page = self
            .store
            .list_child_conversations(parent_id, cursor, limit)
            .await?;
        Ok(Page {
            items: self.conversation_overviews(page.items).await?,
            next_cursor: page.next_cursor,
        })
    }

    pub async fn load_conversation_path(
        &self,
        conversation_id: ConversationId,
    ) -> Result<ConversationPath<ConversationOverview>, AppError> {
        let path = self.store.load_conversation_path(conversation_id).await?;
        Ok(ConversationPath {
            items: self.conversation_overviews(path.items).await?,
            truncated: path.truncated,
            owner_conversation_id: path.owner_conversation_id,
        })
    }

    async fn conversation_overviews(
        &self,
        conversations: Vec<Conversation>,
    ) -> Result<Vec<ConversationOverview>, AppError> {
        let ids = conversations
            .iter()
            .map(|conversation| conversation.id)
            .collect::<Vec<_>>();
        let details = self.store.load_sidebar_details(&ids).await?;
        Ok(conversations
            .into_iter()
            .zip(details)
            .map(|(conversation, details)| self.overview(conversation, details))
            .collect())
    }

    /// `conversation`'s overview from `details`, with what its cloud task waits on.
    fn overview(
        &self,
        conversation: Conversation,
        details: SidebarDetails,
    ) -> ConversationOverview {
        let overview = overview(conversation, details);
        let Some(repos) = &self.cloud_repos else {
            return overview;
        };
        let id = overview.conversation.id;
        ConversationOverview {
            preparing_dependencies: repos.preparing(id),
            environment_proposal: repos.proposal(id),
            ..overview
        }
    }

    /// Matt's answer to the environment file proposed for `repository`, whose hash is `sha256`:
    /// approved, eevee gets it and the tasks waiting on it start; cancelled, they fail.
    pub async fn answer_environment_proposal(
        &self,
        repository: &str,
        sha256: &str,
        approve: bool,
    ) -> Result<(), AppError> {
        let repos = self.cloud_repos.as_ref().ok_or_else(|| {
            AppError::EnvironmentProposal(
                "Only the cloud instance proposes environment files.".into(),
            )
        })?;
        (repos.answer(repository, sha256, approve).await).map_err(AppError::EnvironmentProposal)
    }

    /// The cloud instance's side of "Sync environment files": what each of the Mac's `files` did
    /// ([`Repos::sync`]), and the images proposed files name, which `images` replaces when given.
    pub async fn sync_environments(
        &self,
        files: &[FileCopy],
        images: Option<ProposalImages>,
    ) -> Result<(Vec<Synced>, ProposalImages), AppError> {
        let repos = (self.cloud_repos.as_ref()).ok_or_else(|| {
            AppError::EnvironmentSync("Only the cloud instance takes environment files.".into())
        })?;
        if let Some(images) = images {
            repos
                .set_images(images)
                .map_err(AppError::EnvironmentSync)?;
        }
        let mut synced = Vec::with_capacity(files.len());
        for file in files {
            synced.push(repos.sync(file).await);
        }
        Ok((synced, repos.images()))
    }

    pub async fn load_conversation_overview(
        &self,
        conversation_id: ConversationId,
    ) -> Result<ConversationOverview, AppError> {
        let conversation = self.store.load_conversation(conversation_id).await?;
        let details = self
            .store
            .load_sidebar_details(&[conversation_id])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| StoreError::InvalidData {
                entity: "conversation overview",
                detail: "requested conversation details were omitted".to_owned(),
            })?;
        Ok(self.overview(conversation, details))
    }

    pub async fn load_timeline_snapshot(
        &self,
        conversation_id: ConversationId,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<TimelineSnapshot, AppError> {
        let events = self
            .store
            .load_recent_timeline(conversation_id, cursor, limit)
            .await?;
        let approvals = self
            .store
            .load_recent_approvals(conversation_id, 30)
            .await?;
        let active_compaction = self.store.load_active_compaction(conversation_id).await?;
        Ok(TimelineSnapshot {
            events,
            approvals,
            active_compaction,
        })
    }

    pub async fn load_diagnostics(
        &self,
        conversation_id: ConversationId,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<Page<TimelineRecord>, AppError> {
        self.store
            .load_diagnostics(conversation_id, cursor, limit)
            .await
            .map_err(Into::into)
    }

    pub async fn load_event_detail(
        &self,
        event_id: crate::domain::TimelineEventId,
    ) -> Result<EventDetail, AppError> {
        self.store
            .load_event_detail(event_id)
            .await
            .map_err(Into::into)
    }

    pub async fn load_approvals(
        &self,
        conversation_id: ConversationId,
        cursor: Option<String>,
        pending: bool,
        limit: u32,
    ) -> Result<ApprovalPage, AppError> {
        self.store
            .load_approvals(conversation_id, cursor, pending, limit)
            .await
            .map_err(Into::into)
    }

    pub async fn load_approval_detail(
        &self,
        approval_id: ApprovalId,
    ) -> Result<ApprovalDetail, AppError> {
        let approval = self.store.load_approval_detail(approval_id).await?;
        Ok(approval.into())
    }

    pub async fn load_approval_questions(
        &self,
        approval_id: ApprovalId,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<crate::store::ApprovalQuestionPage, AppError> {
        self.store
            .load_approval_questions(approval_id, cursor, limit)
            .await
            .map_err(Into::into)
    }

    pub async fn load_run_audits(
        &self,
        conversation_id: ConversationId,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<crate::store::RunAuditPage, AppError> {
        self.store
            .load_run_audits(conversation_id, cursor, limit)
            .await
            .map_err(Into::into)
    }

    pub async fn load_run_audit(
        &self,
        conversation_id: ConversationId,
        run_id: RunId,
    ) -> Result<crate::store::RunAuditDetailRecord, AppError> {
        self.store
            .load_run_audit(conversation_id, run_id)
            .await
            .map_err(Into::into)
    }

    pub async fn inspect_workspace(
        &self,
        conversation_id: ConversationId,
    ) -> Result<WorkspaceSnapshot, AppError> {
        let owner_id = self.workspace_owner(conversation_id).await?;
        let workspace = self.store.load_workspace(owner_id).await?;
        self.workspace_manager
            .snapshot(&workspace)
            .await
            .map_err(Into::into)
    }

    async fn workspace_owner(
        &self,
        conversation_id: ConversationId,
    ) -> Result<ConversationId, AppError> {
        Ok(
            match self.store.conversation_binding(conversation_id).await? {
                ConversationBinding::Managed => conversation_id,
                ConversationBinding::Observed {
                    owner_conversation_id,
                    ..
                } => owner_conversation_id,
            },
        )
    }

    pub async fn is_git_project(&self, path: &std::path::Path) -> Result<bool, AppError> {
        self.workspace_manager
            .is_git_project(path)
            .await
            .map_err(Into::into)
    }

    pub async fn inspect_conversation(
        &self,
        conversation_id: ConversationId,
    ) -> Result<InspectorSnapshot, AppError> {
        let owner_id = self.workspace_owner(conversation_id).await?;
        let workspace = self.store.load_workspace(owner_id).await?;
        let execution_path = workspace.execution_path.clone();
        let owned_worktree = workspace.owned_worktree;
        let snapshot = self.workspace_manager.snapshot(&workspace).await?;
        if owner_id != conversation_id {
            return Ok(InspectorSnapshot {
                workspace: snapshot,
                execution_path,
                owned_worktree: false,
                cleanup: CleanupEligibility::Blocked(crate::workspace::WorkspaceBlocker::NotOwned),
                run: None,
                routing: None,
                handoff: None,
                active_descendant_count: 0,
            });
        }
        let lease = self.workspace_manager.lease(&workspace).await?;
        let cleanup = self.workspace_manager.cleanup_eligibility(&lease).await?;
        let run = self
            .store
            .latest_run_for_conversation(conversation_id)
            .await?;
        let (routing, handoff) = if let Some(run) = &run {
            let routing = match self.store.load_routing_decision(run.id).await {
                Ok(decision) => Some(decision),
                Err(StoreError::NotFound { .. }) => None,
                Err(error) => return Err(error.into()),
            };
            let handoff = self
                .store
                .load_handoff(run.id)
                .await?
                .map(|(rendered, _)| rendered);
            (routing, handoff)
        } else {
            (None, None)
        };
        let details = self
            .store
            .load_sidebar_details(&[conversation_id])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| StoreError::InvalidData {
                entity: "conversation inspector",
                detail: "sidebar details were omitted".to_owned(),
            })?;
        Ok(InspectorSnapshot {
            workspace: snapshot,
            execution_path,
            owned_worktree,
            cleanup,
            run: run.map(Into::into),
            routing,
            handoff,
            active_descendant_count: details.active_descendant_count,
        })
    }

    /// Re-enters turns that are provably undispatched and closes every ambiguous turn bottom-up.
    pub async fn reconcile_startup(&self) -> Result<usize, AppError> {
        self.reconcile_recoverable_runs(false).await
    }

    /// Rechecks claims after startup has given any live owner time to renew after a system stall.
    pub async fn reconcile_abandoned_dispatches(&self) -> Result<usize, AppError> {
        self.reconcile_recoverable_runs(true).await
    }

    async fn reconcile_recoverable_runs(&self, reap_stale_claims: bool) -> Result<usize, AppError> {
        let mut interrupted_runs = 0;

        // Active or waiting work may already have caused provider side effects. The current
        // durable model retains a session ID but not a provider-confirmed active-turn token, so
        // replaying its prompt is never a safe resume even when the adapter can resume sessions.
        let mut ambiguous_cursor = None;
        loop {
            let run_ids = self
                .store
                .load_ambiguous_recovery_run_ids(ambiguous_cursor, 200)
                .await?;
            if run_ids.is_empty() {
                break;
            }
            ambiguous_cursor = run_ids.last().copied();
            for run_id in run_ids {
                interrupted_runs += self
                    .interrupt_stale_recovery(
                        run_id,
                        "Prompting Time restarted while this provider turn was active. Review its output and workspace before retrying.",
                        reap_stale_claims,
                    )
                    .await?;
            }
        }

        let mut cursor = None;
        loop {
            let recoveries = self.store.load_queued_recovery_batch(cursor, 200).await?;
            if recoveries.is_empty() {
                break;
            }
            cursor = recoveries.last().map(|recovery| recovery.run.id);
            for recovery in recoveries {
                let root = (recovery.roots.len() == 1)
                    .then(|| recovery.roots.first().cloned())
                    .flatten();
                let intent = recovery.attempt_intent;
                let adapter = self.providers.get(&recovery.run.provider);
                if recovery.run.dispatch_certainty == Some(DispatchCertainty::MayHaveDispatched) {
                    interrupted_runs += self
                        .interrupt_stale_recovery(
                            recovery.run.id,
                            "This queued turn may have reached its provider before Prompting Time stopped. Review provider output and the workspace before retrying.",
                            reap_stale_claims,
                        )
                        .await?;
                    continue;
                }
                let safe_dispatch = recovery.run.mutation_state
                    == crate::domain::MutationState::NoneObserved
                    && root.as_ref().is_some_and(|root| {
                        root.status == AgentStatus::Queued && root.run_id == recovery.run.id
                    })
                    && intent.is_some()
                    && recovery.run.native_session_id.is_none()
                    && adapter.is_some();
                if !safe_dispatch {
                    interrupted_runs += self
                        .interrupt_stale_recovery(
                            recovery.run.id,
                            "This queued turn lacked enough durable state to restart safely. Review the conversation and retry the message.",
                            reap_stale_claims,
                        )
                        .await?;
                    continue;
                }

                let Some(claim) = self
                    .supervisor
                    .claim_recovery_run(recovery.run.id, reap_stale_claims)
                    .await?
                else {
                    continue;
                };
                let workspace = self
                    .store
                    .load_workspace(recovery.run.conversation_id)
                    .await?;
                let intent = intent.expect("safe recovery has a durable turn intent");
                let request = RunRequest::new(
                    recovery.run.conversation_id,
                    workspace.execution_path,
                    recovery.run.provider,
                    crate::providers::TurnRequest::new(intent.turn_prompt)
                        .with_context_budget(intent.context_budget)
                        .with_thinking(intent.thinking_decision),
                )
                .on(workspace.remote);
                match self
                    .supervisor
                    .recover_persisted(
                        request,
                        recovery.run.clone(),
                        root.expect("safe recovery has a root agent"),
                        &claim,
                    )
                    .await
                {
                    Ok(_) => {}
                    Err(
                        RuntimeError::RunQueueFull { .. } | RuntimeError::CommandQueueFull { .. },
                    ) => {
                        interrupted_runs += self
                            .interrupt_owned_recovery(
                                recovery.run.id,
                                &claim,
                                "Startup recovery capacity was exhausted. Review the conversation and retry the message.",
                            )
                            .await?;
                    }
                    Err(RuntimeError::DispatchAlreadyClaimed(run_id)) => {
                        debug_assert_eq!(run_id, recovery.run.id);
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(interrupted_runs)
    }

    async fn interrupt_stale_recovery(
        &self,
        run_id: RunId,
        diagnostic: &'static str,
        reap_stale_claims: bool,
    ) -> Result<usize, AppError> {
        let Some(claim) = self
            .supervisor
            .claim_recovery_run(run_id, reap_stale_claims)
            .await?
        else {
            return Ok(0);
        };
        self.interrupt_owned_recovery(run_id, &claim, diagnostic)
            .await
    }

    async fn interrupt_owned_recovery(
        &self,
        run_id: RunId,
        claim: &RecoveryClaim,
        diagnostic: &'static str,
    ) -> Result<usize, AppError> {
        let mut interrupted_roots = 0;
        let mut diagnostic_written = false;
        loop {
            let batch = self
                .store
                .load_recovery_agent_batch_for_run(run_id, 200)
                .await?;
            if batch.is_empty() {
                break;
            }
            for recovery in batch {
                if recovery.is_root && !diagnostic_written {
                    self.store
                        .append_owned_run_event(
                            recovery.run_id,
                            recovery.agent_id,
                            claim.owner_id(),
                            ProviderEventRecord::diagnostic(diagnostic),
                        )
                        .await?;
                    diagnostic_written = true;
                }
                self.store
                    .append_owned_run_event(
                        recovery.run_id,
                        recovery.agent_id,
                        claim.owner_id(),
                        ProviderEventRecord::interrupted_with_mutation(recovery.mutation_state),
                    )
                    .await?;
                interrupted_roots += usize::from(recovery.is_root);
            }
        }
        Ok(interrupted_roots)
    }

    /// Lets the turns running or queued here end within `wait`, then interrupts the rest and
    /// gives them `grace` to record it (`RunSupervisor::settle`); answers how many it interrupted.
    pub async fn settle_runs(
        &self,
        wait: std::time::Duration,
        grace: std::time::Duration,
    ) -> usize {
        self.supervisor.settle(wait, grace).await
    }

    pub async fn shutdown(&self) -> Result<(), AppError> {
        let runtime_result = self.supervisor.shutdown().await;
        self.workspace_manager.wait_for_pending_preparations().await;
        runtime_result.map_err(Into::into)
    }

    pub async fn shutdown_with_grace(&self, grace: std::time::Duration) -> Result<(), AppError> {
        let runtime_result = self.supervisor.shutdown_with_grace(grace).await;
        let _ = tokio::time::timeout(
            grace,
            self.workspace_manager.wait_for_pending_preparations(),
        )
        .await;
        runtime_result.map_err(Into::into)
    }

    pub async fn force_shutdown(&self) -> Result<(), AppError> {
        self.supervisor.force_shutdown().await.map_err(Into::into)
    }

    /// The database checkpointed into its file, which stays as it is until the value is dropped
    /// (`Store::checkpoint`).
    pub async fn checkpoint_database(&self) -> Result<CheckpointedFile, AppError> {
        self.store.checkpoint().await.map_err(Into::into)
    }

    /// The store, for what other parts of an instance keep beside its conversations, such as the
    /// Slack bot's threads.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Marks `provider`'s login as failed, or as working again. While it's failed, routing sees
    /// the provider as unauthenticated whatever its own health check says, so a new turn that
    /// asks for it is refused and one that doesn't goes to another provider.
    pub fn set_login_failed(&self, provider: ProviderId, failed: bool) {
        let mut failed_logins = self
            .failed_logins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if failed {
            failed_logins.insert(provider);
        } else {
            failed_logins.remove(&provider);
        }
    }

    pub fn subscribe_changes(&self) -> tokio::sync::broadcast::Receiver<StoreChange> {
        self.store.subscribe_changes()
    }

    async fn routing_states(&self) -> Vec<ProviderRoutingState> {
        let mut providers = self.providers.values().collect::<Vec<_>>();
        providers.sort_by_key(|provider| crate::router::provider_order(provider.id()));
        let mut states = Vec::with_capacity(providers.len());
        let failed_logins = self
            .failed_logins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        for provider in providers {
            if failed_logins.contains(&provider.id()) {
                states.push(ProviderRoutingState::unavailable(
                    provider.id(),
                    provider.capabilities(),
                    ProviderUnavailability::Unauthenticated,
                ));
                continue;
            }
            let state = match provider.health().await {
                Ok(ProviderHealth::Healthy { .. }) => {
                    ProviderRoutingState::available(provider.id(), provider.capabilities())
                }
                Ok(ProviderHealth::Unavailable { category }) => ProviderRoutingState::unavailable(
                    provider.id(),
                    provider.capabilities(),
                    unavailable_category(&category),
                ),
                Err(error) => ProviderRoutingState::unavailable(
                    provider.id(),
                    provider.capabilities(),
                    unavailable_error(error.category()),
                ),
            };
            states.push(state);
        }
        states
    }

    async fn build_handoff(
        &self,
        conversation_id: ConversationId,
        provider: ProviderId,
        current_request: &str,
        settings: &ConversationSettings,
        workspace: &Workspace,
        unresolved_failure: Option<UnresolvedFailure>,
    ) -> Result<HandoffCapsule, AppError> {
        let boundary = self
            .store
            .provider_context_boundary(conversation_id, provider)
            .await?;
        let messages = self
            .store
            .load_messages_after(conversation_id, boundary, HANDOFF_BUDGET_CHARS)
            .await?
            .into_iter()
            .map(|message| match message.role {
                MessageRole::User => HandoffMessage::user(message.content),
                MessageRole::Assistant => HandoffMessage::assistant(message.content),
            })
            .collect();
        let decisions = self
            .store
            .load_routing_decisions(conversation_id)
            .await?
            .into_iter()
            .map(|decision| DurableDecision {
                provider: decision.provider,
                reason: decision.reason,
                task_kind: decision.task_kind,
            })
            .collect();
        let child_agent_outcomes = self
            .store
            .load_child_agent_outcomes(conversation_id)
            .await?
            .into_iter()
            .map(|outcome| ChildAgentOutcome {
                provider: outcome.provider,
                provider_native_id: outcome.provider_native_id,
                summary: outcome.summary,
                status: match outcome.status {
                    AgentStatus::Queued => ChildAgentStatus::Pending,
                    AgentStatus::Running => ChildAgentStatus::Running,
                    AgentStatus::Waiting => ChildAgentStatus::Waiting,
                    AgentStatus::Interrupted => ChildAgentStatus::Interrupted,
                    AgentStatus::Completed => ChildAgentStatus::Completed,
                    AgentStatus::Failed => ChildAgentStatus::Errored,
                },
            })
            .collect();
        let workspace_state = Some(self.workspace_manager.snapshot(workspace).await?);
        HandoffBuilder::new(HANDOFF_BUDGET_CHARS)
            .build(HandoffInput {
                objective: settings.objective.clone(),
                current_request: current_request.to_owned(),
                constraints: settings.constraints.clone(),
                decisions,
                child_agent_outcomes,
                workspace_state,
                messages,
                unresolved_failure,
            })
            .map_err(Into::into)
    }
}

fn overview(conversation: Conversation, details: SidebarDetails) -> ConversationOverview {
    debug_assert_eq!(conversation.id, details.conversation_id);
    ConversationOverview {
        thinking_preference: details.thinking_preference,
        model_choices: details.model_choices,
        context: details.context,
        context_budget: details.context_budget,
        run_context_budget: details.run_context_budget,
        thinking_decision: details.thinking_decision,
        thinking_configuration: details.thinking_configuration,
        conversation,
        has_children: details.has_children,
        summary: details.summary,
        capabilities: if let Some(handoff) = details.handoff {
            ConversationCapabilities {
                can_send: false,
                can_interrupt: false,
                can_archive: handoff.moved,
                can_route: false,
                can_rebuild_worktree: false,
                unavailable_reason: Some(move_note(handoff)),
            }
        } else if details.worktree_removed {
            ConversationCapabilities {
                can_send: false,
                can_interrupt: false,
                can_route: false,
                can_rebuild_worktree: matches!(details.binding, ConversationBinding::Managed),
                unavailable_reason: Some(format!("{WORKTREE_NOT_REBUILT}.")),
                ..details.binding.into()
            }
        } else {
            details.binding.into()
        },
        routing_profile: details.routing_profile,
        project_root: details.project_root,
        remote: details.remote,
        run: details.run.map(Into::into),
        rollup_status: details.rollup_status,
        newest_pending_approval_id: details.newest_pending_approval_id,
        restored_from: details.restored_from,
        handoff: details.handoff,
        preparing_dependencies: false,
        environment_proposal: None,
    }
}

/// Removes the folder `path` and all it holds, letting its owner write each folder in it first, so
/// read-only ones, as Go's module cache keeps, go too.
fn remove_folder(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::symlink_metadata(path)?.permissions().mode();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode | 0o700))?;
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove_folder(&entry.path())?;
        }
    }
    std::fs::remove_dir_all(path)
}

/// What a chat that is moving, or moved, says in place of its composer.
pub fn move_note(handoff: ConversationMove) -> String {
    let place = match handoff.to {
        Place::Cloud => "the cloud",
        Place::Mac => "the Mac",
    };
    match handoff.moved {
        false => format!("Moving to {place}. It takes messages again once the move ends."),
        true => format!("Moved to {place}. Continue it there."),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error(transparent)]
    Thinking(#[from] ThinkingError),
    #[error(transparent)]
    ContextBudget(#[from] ContextBudgetError),
    #[error(
        "This provider exposes recorded child activity, not an independently controllable chat."
    )]
    UnsupportedConversationControl { conversation_id: ConversationId },
    #[error("run {run_id} does not belong to conversation {conversation_id}")]
    RunConversationMismatch {
        conversation_id: ConversationId,
        run_id: RunId,
    },
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Routing(#[from] RoutingError),
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
    #[error(transparent)]
    Handoff(#[from] HandoffError),
    #[error("conversation persistence failed after workspace preparation")]
    ConversationPersistence {
        #[source]
        source: StoreError,
        cleanup_error: Option<WorkspaceError>,
    },
    #[error("command id and message content must not be empty")]
    EmptySubmission,
    #[error("message exceeds the {limit}-byte limit")]
    MessageTooLarge { limit: usize },
    #[error("approval request {request_id} for run {run_id} is no longer pending")]
    StaleApproval { run_id: RunId, request_id: String },
    #[error("approval response contains an unknown question identifier")]
    InvalidApprovalQuestion,
    #[error("{WORKTREE_NOT_REBUILT}: {0}.")]
    WorktreeNotRebuilt(#[source] WorkspaceError),
    #[error("The cloud instance can't work in a folder on this Mac.")]
    FolderTasksRefused,
    #[error("Tasks on a repo run on the cloud instance.")]
    RepoTasksOnCloud,
    #[error("{0}")]
    InvalidRemote(String),
    #[error("{0}")]
    EnvironmentProposal(String),
    #[error("{0}")]
    EnvironmentSync(String),
    #[error(
        "A model is a name of at most 128 bytes, without spaces, as the CLI's --model takes it."
    )]
    InvalidModelChoice,
    /// Why a provider's model list couldn't be read, such as its CLI not being installed.
    #[error("{0}")]
    ModelChoices(String),
}

/// Refuses `remote` unless its repo is `owner/name`, as `stores` name environment files, and its
/// branch is a name git takes. A repo with no environment file gets one proposed as its task's
/// session starts.
fn check_remote(stores: &Stores, remote: &RemoteRepo) -> Result<(), AppError> {
    stores
        .environment_path(&remote.repository)
        .map_err(AppError::InvalidRemote)?;
    if let Some(branch) = &remote.git_ref
        && !branch_name(branch)
    {
        return Err(AppError::InvalidRemote(format!(
            "{branch:?} isn't a branch name"
        )));
    }
    Ok(())
}

/// Whether `name` is a branch name git takes (`git check-ref-format --branch`'s rules), as far as
/// the sandbox's commands need: never an option, a range, or a pattern.
fn branch_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && !["..", "//", "@{", "/."]
            .iter()
            .any(|part| name.contains(part))
        && name != "@"
        && name
            .chars()
            .all(|c| !c.is_ascii_control() && !" ~^:?*[\\".contains(c))
}

fn remap_approval_response(
    approval: &Approval,
    response: ApprovalResponse,
) -> Result<ApprovalResponse, AppError> {
    let ApprovalResponse::Answers(answers) = response else {
        return Ok(response);
    };
    let questions = approval
        .input
        .as_ref()
        .ok_or(AppError::InvalidApprovalQuestion)?;
    let mut native_answers = BTreeMap::new();
    for (canonical_id, answer) in answers {
        let ordinal = canonical_id
            .strip_prefix("question-")
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|ordinal| *ordinal > 0)
            .ok_or(AppError::InvalidApprovalQuestion)?;
        let native_id = questions
            .questions
            .get(ordinal - 1)
            .map(|question| question.id.clone())
            .ok_or(AppError::InvalidApprovalQuestion)?;
        native_answers.insert(native_id, answer);
    }
    Ok(ApprovalResponse::Answers(native_answers))
}

fn validate_submit(request: &SubmitRequest) -> Result<(), AppError> {
    if let Some(budget) = request.context_budget {
        budget.validate()?;
    }
    if request.command_id.trim().is_empty() || request.content.trim().is_empty() {
        return Err(AppError::EmptySubmission);
    }
    if request.content.len() > MAX_CANONICAL_MESSAGE_BYTES {
        return Err(AppError::MessageTooLarge {
            limit: MAX_CANONICAL_MESSAGE_BYTES,
        });
    }
    Ok(())
}

fn submission_hash(request: &SubmitRequest) -> String {
    let mut digest = Sha256::new();
    digest.update(request.conversation_id.to_string());
    digest.update([0]);
    digest.update(request.content.as_bytes());
    digest.update([0]);
    digest.update(match request.provider_override {
        Some(ProviderId::Codex) => b"codex".as_slice(),
        Some(ProviderId::Claude) => b"claude".as_slice(),
        Some(ProviderId::Devin) => b"devin".as_slice(),
        None => b"auto".as_slice(),
    });
    digest.update(b"\0thinking-v1\0");
    digest.update(
        serde_json::to_vec(&request.thinking).expect("thinking preference is serializable"),
    );
    digest.update(b"\0context-budget-v1\0");
    digest.update(
        serde_json::to_vec(&request.context_budget).expect("context budget is serializable"),
    );
    format!("{:x}", digest.finalize())
}

fn unavailable_category(category: &str) -> ProviderUnavailability {
    let category = category.to_ascii_lowercase();
    if category.contains("not-installed") || category.contains("not installed") {
        ProviderUnavailability::NotInstalled
    } else if category.contains("unsupported-version") || category.contains("unsupported version") {
        ProviderUnavailability::UnsupportedVersion
    } else if category.contains("unauthenticated")
        || category.contains("not-authenticated")
        || category.contains("not authenticated")
        || category.contains("login-required")
    {
        ProviderUnavailability::Unauthenticated
    } else if category.contains("quota") || category.contains("rate-limit") {
        ProviderUnavailability::QuotaBlocked
    } else {
        ProviderUnavailability::Unhealthy
    }
}

fn unavailable_error(category: ProviderErrorCategory) -> ProviderUnavailability {
    match category {
        ProviderErrorCategory::NotInstalled => ProviderUnavailability::NotInstalled,
        ProviderErrorCategory::TimedOut
        | ProviderErrorCategory::InspectionFailed
        | ProviderErrorCategory::Rejected
        | ProviderErrorCategory::UnsupportedThinking
        | ProviderErrorCategory::UnsupportedContextBudget
        | ProviderErrorCategory::Protocol
        | ProviderErrorCategory::Transport
        | ProviderErrorCategory::MalformedJson
        | ProviderErrorCategory::OversizedFrame
        | ProviderErrorCategory::ProcessExited
        | ProviderErrorCategory::StreamClosed
        | ProviderErrorCategory::ContractViolation => ProviderUnavailability::Unhealthy,
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use tempfile::tempdir;
    use tokio::sync::{Barrier, Semaphore, mpsc};

    use crate::domain::{AgentId, RunStatus};
    use crate::providers::{
        ProviderCapabilities, ProviderCapability, ProviderEvent, ProviderSession, ProviderTurn,
        ProviderTurnOwner, ResumeSession, StartSession, TurnRequest,
    };
    use crate::runtime::MAX_CONCURRENT_ROOT_RUNS;
    use crate::store::{MAX_OBJECTIVE_BYTES, NewSubmission, PreparedSubmission};

    use super::*;
    use eevee_os::spawn::Spawn;

    #[test]
    fn a_cloud_tasks_branch_is_a_name_git_takes_and_never_an_option_or_a_range() {
        for good in ["main", "fix-login", "release/2.x", "matt's-branch"] {
            assert!(branch_name(good), "{good}");
        }
        for bad in [
            "",
            "-b",
            "--upload-pack=x",
            "a..b",
            "a b",
            "a~1",
            "a^",
            "x.lock",
            "/a",
            "a/",
            "@",
            "a@{1}",
        ] {
            assert!(!branch_name(bad), "{bad}");
        }
    }

    #[test]
    fn new_projectless_conversation_defaults_to_best_fit() {
        assert_eq!(
            ConversationRequest::projectless("Scratch").routing_profile,
            RoutingProfile::BestFit
        );
    }

    #[tokio::test]
    async fn no_move_begins_between_a_settings_check_and_its_write() {
        let temporary = tempdir().unwrap();
        let mut app = PromptingTime::new(
            Store::open_in_memory().await.unwrap(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let checked = Arc::new(Barrier::new(2));
        app.setting_checked = Some(checked.clone());
        let conversation = app
            .create_conversation(ConversationRequest::projectless("settings"))
            .await
            .unwrap();
        // Where a move would begin: the setter has checked the chat stays, and hasn't written.
        let begin_move = || async {
            checked.wait().await;
            assert!(
                app.submissions.try_lock().is_err(),
                "a move could begin between the check and the write"
            );
            checked.wait().await;
        };
        let (set, ()) = tokio::join!(
            app.set_thinking_preference(conversation.id, ThinkingPreference::Auto),
            begin_move()
        );
        set.unwrap();
        let budget = ContextBudget::Tokens { tokens: 500_000 };
        let (set, ()) = tokio::join!(
            app.set_context_budget(conversation.id, budget),
            begin_move()
        );
        set.unwrap();
        app.setting_checked = None;
        app.begin_move(
            &uuid::Uuid::new_v4().to_string(),
            conversation.id,
            Place::Cloud,
        )
        .await
        .unwrap();
        for refused in [
            app.set_thinking_preference(conversation.id, ThinkingPreference::Auto)
                .await,
            app.set_context_budget(conversation.id, budget).await,
        ] {
            assert!(matches!(
                refused,
                Err(AppError::Store(StoreError::MoveRefused(
                    MoveRefusal::Moving(Place::Cloud)
                )))
            ));
        }
    }

    #[tokio::test]
    async fn restore_waits_for_a_worktree_removal_in_progress() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("archived"))
            .await
            .unwrap();
        app.archive(conversation.id).await.unwrap();

        // What the sweep holds while it removes one worktree.
        let removal = app.worktree_cleanup.lock().await;
        let restore = app.restore(conversation.id);
        tokio::pin!(restore);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut restore)
                .await
                .is_err(),
            "restore ran during a removal"
        );
        assert!(
            store
                .load_conversation(conversation.id)
                .await
                .unwrap()
                .archived
        );
        drop(removal);
        restore.await.unwrap();
        assert!(
            !store
                .load_conversation(conversation.id)
                .await
                .unwrap()
                .archived
        );
    }

    #[tokio::test]
    async fn context_budget_accepted_intent_survives_busy_save_and_retry() {
        use crate::context_budget::ContextBudget;
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let (adapter, gate) = RecoveryAdapter::blocked();
        let adapter = Arc::new(adapter);
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("context budget"))
            .await
            .unwrap();
        let budget = ContextBudget::Tokens { tokens: 400_000 };
        let request = SubmitRequest {
            context_budget: Some(budget),
            command_id: "context-budget-command".into(),
            conversation_id: conversation.id,
            content: "hello".into(),
            provider_override: Some(ProviderId::Codex),
            thinking: None,
        };
        let first = app.submit(request.clone()).await.unwrap();
        app.set_context_budget(conversation.id, ContextBudget::Tokens { tokens: 500_000 })
            .await
            .unwrap();
        let overview = app
            .load_conversation_overview(conversation.id)
            .await
            .unwrap();
        assert_eq!(overview.context_budget.requested_tokens(), Some(500_000));
        assert_eq!(overview.run_context_budget, Some(budget));
        assert_eq!(
            store
                .load_run_context_budget(first.handle.run_id())
                .await
                .unwrap(),
            budget
        );
        let retry = app.submit(request.clone()).await.unwrap();
        assert!(retry.duplicate);
        assert_eq!(retry.handle.run_id(), first.handle.run_id());
        assert!(matches!(
            app.submit(SubmitRequest {
                context_budget: Some(ContextBudget::default()),
                ..request
            })
            .await,
            Err(AppError::Store(StoreError::CommandConflict { .. }))
        ));
        gate.add_permits(1);
        first.handle.wait().await.unwrap();
        assert_eq!(*adapter.context_budgets.lock().unwrap(), vec![budget; 2]);
        let next_budget = ContextBudget::Tokens { tokens: 500_000 };
        let next = app
            .submit(SubmitRequest {
                context_budget: Some(next_budget),
                command_id: "context-budget-resume".into(),
                conversation_id: conversation.id,
                content: "continue".into(),
                provider_override: Some(ProviderId::Codex),
                thinking: None,
            })
            .await
            .unwrap();
        next.handle.wait().await.unwrap();
        assert_eq!(
            *adapter.context_budgets.lock().unwrap(),
            vec![budget, budget, next_budget, next_budget]
        );
        assert_eq!(adapter.starts.load(Ordering::SeqCst), 1);
        assert_eq!(adapter.resumes.load(Ordering::SeqCst), 1);
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn context_budget_legacy_send_retains_provider_default() {
        use crate::context_budget::ContextBudget;
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![Arc::new(RecoveryAdapter::new())],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("legacy budget"))
            .await
            .unwrap();
        assert!(matches!(
            app.set_context_budget(conversation.id, ContextBudget::Tokens { tokens: 250_000 })
                .await,
            Err(AppError::ContextBudget(_))
        ));
        app.set_context_budget(conversation.id, ContextBudget::Tokens { tokens: 500_000 })
            .await
            .unwrap();
        let submission = app
            .submit(SubmitRequest {
                context_budget: None,
                command_id: "legacy-budget-command".into(),
                conversation_id: conversation.id,
                content: "hello".into(),
                provider_override: Some(ProviderId::Codex),
                thinking: None,
            })
            .await
            .unwrap();
        let outcome = submission.handle.wait().await.unwrap();
        assert_eq!(
            store
                .load_run_context_budget(outcome.primary_run_id)
                .await
                .unwrap(),
            ContextBudget::ProviderDefault
        );
        app.archive(conversation.id).await.unwrap();
        assert!(
            app.set_context_budget(conversation.id, ContextBudget::default())
                .await
                .is_err()
        );
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn thinking_accepted_request_survives_preference_changes_and_conflicts_on_changed_intent()
    {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let (adapter, gate) = RecoveryAdapter::blocked();
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![Arc::new(adapter)],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("thinking"))
            .await
            .unwrap();
        let high = ThinkingPreference::Manual {
            level: "high".into(),
        };
        let request = SubmitRequest {
            context_budget: None,
            command_id: "thinking-command".into(),
            conversation_id: conversation.id,
            content: "hi".into(),
            provider_override: Some(ProviderId::Codex),
            thinking: Some(high.clone()),
        };
        let first = app.submit(request.clone()).await.unwrap();
        assert_eq!(
            first.thinking_decision.requested_effort.as_deref(),
            Some("high")
        );
        let low = ThinkingPreference::Manual {
            level: "low".into(),
        };
        app.set_thinking_preference(conversation.id, low.clone())
            .await
            .unwrap();
        let overview = app
            .load_conversation_overview(conversation.id)
            .await
            .unwrap();
        assert_eq!(overview.thinking_preference, low.clone());
        assert_eq!(
            overview.thinking_decision,
            Some(first.thinking_decision.clone())
        );
        let retry = app.submit(request.clone()).await.unwrap();
        assert!(retry.duplicate);
        assert_eq!(retry.thinking_decision, first.thinking_decision);
        assert!(matches!(
            app.submit(SubmitRequest {
                thinking: Some(low),
                ..request.clone()
            })
            .await,
            Err(AppError::Store(StoreError::CommandConflict { .. }))
        ));
        gate.add_permits(1);
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn thinking_invalid_configuration_shuts_down_the_accepted_turn_without_replay() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let adapter = Arc::new(RecoveryAdapter {
            invalid_configuration: true,
            ..RecoveryAdapter::new()
        });
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("invalid configuration"))
            .await
            .unwrap();
        let request = SubmitRequest {
            context_budget: None,
            command_id: "invalid-config".into(),
            conversation_id: conversation.id,
            content: "hi".into(),
            provider_override: None,
            thinking: Some(ThinkingPreference::Auto),
        };
        let accepted = app.submit(request.clone()).await.unwrap();
        let outcome = accepted.handle.wait().await.unwrap();
        assert_eq!(outcome.status, RunStatus::Failed);
        assert_eq!(outcome.fallback_run_id, None);
        assert_eq!(adapter.shutdowns.load(Ordering::SeqCst), 1);
        assert_eq!(
            store
                .load_run(outcome.primary_run_id)
                .await
                .unwrap()
                .dispatch_certainty,
            Some(DispatchCertainty::MayHaveDispatched)
        );
        assert_eq!(
            store
                .load_run_thinking(outcome.primary_run_id)
                .await
                .unwrap()
                .1,
            None
        );
        let retry = app.submit(request).await.unwrap();
        assert!(retry.duplicate);
        assert_eq!(retry.handle.run_id(), outcome.primary_run_id);
        assert_eq!(adapter.turns.load(Ordering::SeqCst), 1);
        assert_eq!(app.reconcile_startup().await.unwrap(), 0);
        let _ = app.shutdown().await;
    }

    #[tokio::test]
    async fn thinking_legacy_submit_ignores_saved_manual_choice_and_deduplicates() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let adapter = Arc::new(RecoveryAdapter::new());
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("legacy"))
            .await
            .unwrap();
        app.set_thinking_preference(
            conversation.id,
            ThinkingPreference::Manual {
                level: "high".into(),
            },
        )
        .await
        .unwrap();
        let request = SubmitRequest {
            context_budget: None,
            command_id: "old-command".into(),
            conversation_id: conversation.id,
            content: "hello".into(),
            provider_override: None,
            thinking: None,
        };
        let mut historical = recovery_submission(conversation.id);
        historical.command_id = request.command_id.clone();
        historical.request_hash = submission_hash(&request);
        let PreparedSubmission::Created { run, .. } =
            store.prepare_submission(historical).await.unwrap()
        else {
            panic!("new history")
        };
        let duplicate = app.submit(request).await.unwrap();
        assert!(duplicate.duplicate);
        assert_eq!(duplicate.handle.run_id(), run.id);
        assert_eq!(
            duplicate.thinking_decision,
            ThinkingDecision::provider_default()
        );
        assert_eq!(adapter.health_checks.load(Ordering::SeqCst), 0);
        app.shutdown().await.unwrap();
    }

    #[test]
    fn every_field_of_a_request_changes_its_hash() {
        let request = SubmitRequest {
            context_budget: None,
            command_id: "invented".into(),
            conversation_id: uuid::Uuid::nil().into(),
            content: "hello".into(),
            provider_override: None,
            thinking: None,
        };
        let hashes = [
            submission_hash(&request),
            submission_hash(&SubmitRequest {
                conversation_id: ConversationId::new(),
                ..request.clone()
            }),
            submission_hash(&SubmitRequest {
                content: "hello again".into(),
                ..request.clone()
            }),
            submission_hash(&SubmitRequest {
                provider_override: Some(ProviderId::Claude),
                ..request.clone()
            }),
            submission_hash(&SubmitRequest {
                thinking: Some(ThinkingPreference::ProviderDefault),
                ..request.clone()
            }),
            submission_hash(&SubmitRequest {
                context_budget: Some(ContextBudget::ProviderDefault),
                ..request.clone()
            }),
        ];
        let distinct: std::collections::BTreeSet<_> = hashes.iter().collect();
        assert_eq!(distinct.len(), hashes.len(), "{hashes:?}");
        // The command's id names the request, and is not part of it.
        assert_eq!(
            submission_hash(&SubmitRequest {
                command_id: "another".into(),
                ..request.clone()
            }),
            hashes[0]
        );
    }

    struct RecoveryAdapter {
        id: ProviderId,
        context_budgets: std::sync::Mutex<Vec<ContextBudget>>,
        invalid_configuration: bool,
        shutdowns: Arc<AtomicUsize>,
        thinking: std::sync::Mutex<Vec<ThinkingDecision>>,
        health_checks: AtomicUsize,
        controls: AtomicUsize,
        starts: AtomicUsize,
        resumes: AtomicUsize,
        turns: AtomicUsize,
        start_gate: Option<Arc<Semaphore>>,
    }

    impl RecoveryAdapter {
        fn new() -> Self {
            Self {
                id: ProviderId::Codex,
                invalid_configuration: false,
                context_budgets: std::sync::Mutex::new(Vec::new()),
                shutdowns: Arc::new(AtomicUsize::new(0)),
                thinking: std::sync::Mutex::new(Vec::new()),
                health_checks: AtomicUsize::new(0),
                controls: AtomicUsize::new(0),
                starts: AtomicUsize::new(0),
                resumes: AtomicUsize::new(0),
                turns: AtomicUsize::new(0),
                start_gate: None,
            }
        }

        fn blocked() -> (Self, Arc<Semaphore>) {
            let gate = Arc::new(Semaphore::new(0));
            (
                Self {
                    id: ProviderId::Codex,
                    invalid_configuration: false,
                    context_budgets: std::sync::Mutex::new(Vec::new()),
                    shutdowns: Arc::new(AtomicUsize::new(0)),
                    thinking: std::sync::Mutex::new(Vec::new()),
                    health_checks: AtomicUsize::new(0),
                    controls: AtomicUsize::new(0),
                    starts: AtomicUsize::new(0),
                    resumes: AtomicUsize::new(0),
                    turns: AtomicUsize::new(0),
                    start_gate: Some(Arc::clone(&gate)),
                },
                gate,
            )
        }
    }

    struct RecoveryTurnOwner(Arc<AtomicUsize>);

    #[async_trait]
    impl ProviderTurnOwner for RecoveryTurnOwner {
        async fn shutdown(self: Box<Self>) -> Result<(), crate::providers::ProviderError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[async_trait]
    impl ProviderAdapter for RecoveryAdapter {
        fn id(&self) -> ProviderId {
            self.id
        }

        fn capabilities(&self) -> ProviderCapabilities {
            [ProviderCapability::Streaming, ProviderCapability::Resume].into()
        }

        async fn health(&self) -> Result<ProviderHealth, crate::providers::ProviderError> {
            self.health_checks.fetch_add(1, Ordering::SeqCst);
            Ok(ProviderHealth::Healthy {
                version: "recovery-fixture".to_owned(),
            })
        }

        async fn start_session(
            &self,
            request: StartSession,
        ) -> Result<ProviderSession, crate::providers::ProviderError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            self.context_budgets
                .lock()
                .unwrap()
                .push(request.context_budget);
            if let Some(gate) = &self.start_gate {
                gate.acquire().await.unwrap().forget();
            }
            Ok(ProviderSession {
                provider: self.id,
                native_id: format!("session-{}", request.conversation_id),
                native_group_id: None,
            })
        }

        async fn resume_session(
            &self,
            native_id: &str,
            request: ResumeSession,
        ) -> Result<ProviderSession, crate::providers::ProviderError> {
            self.resumes.fetch_add(1, Ordering::SeqCst);
            self.context_budgets
                .lock()
                .unwrap()
                .push(request.context_budget);
            Ok(ProviderSession {
                provider: self.id,
                native_id: native_id.to_owned(),
                native_group_id: None,
            })
        }

        async fn start_turn(
            &self,
            _session: &ProviderSession,
            request: TurnRequest,
        ) -> Result<ProviderTurn, crate::providers::ProviderError> {
            self.thinking.lock().unwrap().push(request.thinking.clone());
            self.context_budgets
                .lock()
                .unwrap()
                .push(request.context_budget);
            self.turns.fetch_add(1, Ordering::SeqCst);
            let (sender, receiver) = mpsc::channel(4);
            sender
                .send(Ok(ProviderEvent::TurnStarted {
                    native_turn_id: "recovered-turn".to_owned(),
                }))
                .await
                .unwrap();
            sender.send(Ok(ProviderEvent::TurnCompleted)).await.unwrap();
            Ok(
                ProviderTurn::new(receiver, RecoveryTurnOwner(self.shutdowns.clone()))
                    .with_thinking(ThinkingConfiguration {
                        model: if self.invalid_configuration {
                            String::new()
                        } else {
                            "recovery-fixture".into()
                        },
                        supported_efforts: vec!["low".into(), "medium".into(), "high".into()],
                        configured_effort: request.thinking.requested_effort,
                    }),
            )
        }

        async fn steer(
            &self,
            _session: &ProviderSession,
            _active_turn: &str,
            _text: &str,
        ) -> Result<(), crate::providers::ProviderError> {
            self.controls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        async fn respond(
            &self,
            _session: &ProviderSession,
            _request_id: &str,
            _response: ApprovalResponse,
        ) -> Result<(), crate::providers::ProviderError> {
            Ok(())
        }

        async fn interrupt(
            &self,
            _session: &ProviderSession,
            _active_turn: &str,
        ) -> Result<(), crate::providers::ProviderError> {
            self.controls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn unified_conversation_controls_reject_observed_and_wrong_owner_before_dispatch() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let adapter = Arc::new(RecoveryAdapter::new());
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("owner"))
            .await
            .unwrap();
        let other = app
            .create_conversation(ConversationRequest::projectless("other"))
            .await
            .unwrap();
        let (run, root) = store
            .create_run(conversation.id, ProviderId::Codex)
            .await
            .unwrap();
        store
            .bind_native_session(run.id, "root-native")
            .await
            .unwrap();
        store
            .append_run_event(run.id, root.id, ProviderEventRecord::started())
            .await
            .unwrap();
        store
            .append_run_event(
                run.id,
                root.id,
                ProviderEventRecord::child_agent(
                    "spawn",
                    "root-native",
                    vec!["child-native".into()],
                    vec![],
                    "spawn",
                    "running",
                ),
            )
            .await
            .unwrap();
        let child = store
            .list_child_conversations(conversation.id, None, 1)
            .await
            .unwrap()
            .items
            .remove(0);
        app.set_thinking_preference(
            conversation.id,
            ThinkingPreference::Manual {
                level: "high".into(),
            },
        )
        .await
        .unwrap();
        let child_overview = app.load_conversation_overview(child.id).await.unwrap();
        assert_eq!(child_overview.thinking_preference, ThinkingPreference::Auto);
        assert_eq!(child_overview.thinking_decision, None);
        assert_eq!(child_overview.thinking_configuration, None);
        assert_eq!(child_overview.run_context_budget, None);
        let before_run = store.load_run(run.id).await.unwrap();
        let before_workspace = store.load_workspace(conversation.id).await.unwrap();
        let before_timeline = store
            .load_timeline(conversation.id, None, 100)
            .await
            .unwrap();
        let error = app
            .submit(SubmitRequest {
                context_budget: None,
                thinking: None,
                command_id: "child-submit".into(),
                conversation_id: child.id,
                content: "send to child".into(),
                provider_override: Some(ProviderId::Codex),
            })
            .await
            .err()
            .unwrap();
        assert!(
            matches!(error, AppError::UnsupportedConversationControl { conversation_id } if conversation_id == child.id)
        );
        for result in [
            app.archive(child.id).await,
            app.set_thinking_preference(child.id, ThinkingPreference::Auto)
                .await,
            app.set_context_budget(child.id, ContextBudget::default())
                .await,
            app.steer_conversation(child.id, run.id, "steer child")
                .await,
            app.interrupt_conversation(child.id, run.id).await,
        ] {
            assert!(matches!(
                result,
                Err(AppError::UnsupportedConversationControl { .. })
            ));
        }
        for result in [
            app.steer_conversation(other.id, run.id, "wrong owner")
                .await,
            app.interrupt_conversation(other.id, run.id).await,
        ] {
            assert!(matches!(
                result,
                Err(AppError::RunConversationMismatch { .. })
            ));
        }
        assert_eq!(adapter.health_checks.load(Ordering::SeqCst), 0);
        assert_eq!(adapter.starts.load(Ordering::SeqCst), 0);
        assert_eq!(adapter.resumes.load(Ordering::SeqCst), 0);
        assert_eq!(adapter.turns.load(Ordering::SeqCst), 0);
        assert_eq!(adapter.controls.load(Ordering::SeqCst), 0);
        assert!(
            store
                .load_submission("child-submit")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .latest_run_for_conversation(child.id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .load_provider_session(child.id, ProviderId::Codex)
                .await
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            store.load_workspace(child.id).await,
            Err(StoreError::NotFound { .. })
        ));
        assert_eq!(store.load_run(run.id).await.unwrap(), before_run);
        assert_eq!(
            store.load_workspace(conversation.id).await.unwrap(),
            before_workspace
        );
        assert_eq!(
            store
                .load_timeline(conversation.id, None, 100)
                .await
                .unwrap(),
            before_timeline
        );
        assert!(!store.load_conversation(child.id).await.unwrap().archived);
        let inspector = app.inspect_conversation(child.id).await.unwrap();
        assert_eq!(inspector.execution_path, before_workspace.execution_path);
        assert!(!inspector.owned_worktree);
        assert_eq!(
            inspector.cleanup,
            CleanupEligibility::Blocked(crate::workspace::WorkspaceBlocker::NotOwned)
        );
        assert!(
            inspector.run.is_none() && inspector.routing.is_none() && inspector.handoff.is_none()
        );
        assert_eq!(
            app.inspect_workspace(child.id).await.unwrap(),
            app.inspect_workspace(conversation.id).await.unwrap()
        );
        assert!(
            app.load_run_audits(child.id, None, 20)
                .await
                .unwrap()
                .items
                .is_empty()
        );
        assert!(app.load_run_audit(child.id, run.id).await.is_err());
    }

    fn recovery_submission(conversation_id: ConversationId) -> NewSubmission {
        let decision = Router::default()
            .route(
                RouteRequest::builder("recover this turn")
                    .eligible([ProviderRoutingState::available(
                        ProviderId::Codex,
                        [ProviderCapability::Streaming, ProviderCapability::Resume].into(),
                    )])
                    .override_provider(ProviderId::Codex)
                    .build(),
            )
            .unwrap();
        NewSubmission {
            context_budget: crate::context_budget::ContextBudget::provider_default(),
            thinking_decision: ThinkingDecision::provider_default(),
            command_id: format!("recover-{conversation_id}"),
            request_hash: "recovery-hash".to_owned(),
            conversation_id,
            provider: ProviderId::Codex,
            content: "recover this turn".to_owned(),
            routing_decision: decision,
            handoff_rendered: None,
            handoff_hash: None,
            turn_prompt: "recover this turn".to_owned(),
        }
    }

    async fn wait_for_run_status(store: &Store, run_id: RunId, status: RunStatus) {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if store.load_run(run_id).await.unwrap().status == status {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    async fn wait_for_provider_calls(calls: &AtomicUsize, expected: usize) {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while calls.load(Ordering::SeqCst) < expected {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[test]
    fn provider_health_categories_preserve_actionable_unavailability() {
        assert_eq!(
            unavailable_category("login-required"),
            ProviderUnavailability::Unauthenticated
        );
        assert_eq!(
            unavailable_category("Codex is not authenticated"),
            ProviderUnavailability::Unauthenticated
        );
        assert_eq!(
            unavailable_category("quota-exhausted"),
            ProviderUnavailability::QuotaBlocked
        );
        assert_eq!(
            unavailable_error(ProviderErrorCategory::NotInstalled),
            ProviderUnavailability::NotInstalled
        );
    }

    #[test]
    fn canonical_question_ordinals_are_remapped_to_native_keys_only_at_dispatch() {
        let mut approval = Approval::new(
            RunId::new(),
            AgentId::new(),
            ProviderId::Codex,
            "provider-secret-question-request",
            "questions",
            "user",
        );
        approval.input = Some(crate::domain::UserInputRequest {
            questions: vec![crate::domain::UserInputQuestion {
                id: "provider-secret-question-key".to_owned(),
                header: "Choice".to_owned(),
                question: "Choose".to_owned(),
                options: None,
                is_other: false,
                is_secret: false,
            }],
            auto_resolution_ms: None,
        });

        let detail: ApprovalDetail = crate::store::ApprovalDetailRecord {
            id: approval.id,
            status: approval.status,
            response_pending: false,
            agent_path: vec!["Root".to_owned()],
            agent_path_truncated: false,
            operation: approval.operation.clone(),
            scope: approval.scope.clone(),
            input: approval.input.clone(),
            details: approval.details.clone(),
            question_count: approval
                .input
                .as_ref()
                .map_or(0, |input| input.questions.len() as u32),
            truncated: false,
        }
        .into();
        assert_eq!(
            detail.input.unwrap().questions[0].id,
            "question-1".to_owned()
        );

        let response = remap_approval_response(
            &approval,
            ApprovalResponse::Answers(BTreeMap::from([(
                "question-1".to_owned(),
                vec!["yes".to_owned()],
            )])),
        )
        .unwrap();

        assert_eq!(
            response,
            ApprovalResponse::Answers(BTreeMap::from([(
                "provider-secret-question-key".to_owned(),
                vec!["yes".to_owned()],
            )]))
        );
    }

    #[tokio::test]
    async fn oversized_required_context_is_rejected_before_workspace_preparation() {
        let temp = tempdir().unwrap();
        let app_data = temp.path().join("app-data");
        let app = PromptingTime::new(
            Store::open_in_memory().await.unwrap(),
            Router::default(),
            WorkspaceManager::new(&app_data),
            Vec::<Arc<dyn ProviderAdapter>>::new(),
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();

        let error = app
            .create_conversation(ConversationRequest {
                title: "oversized objective".to_owned(),
                objective: "x".repeat(MAX_OBJECTIVE_BYTES + 1),
                constraints: Vec::new(),
                workspace: ConversationWorkspace::Projectless,
                routing_profile: RoutingProfile::Balanced,
            })
            .await
            .unwrap_err();

        assert!(matches!(
            error,
            AppError::Store(StoreError::InvalidData { .. })
        ));
        assert!(!app_data.exists());
    }

    #[tokio::test]
    async fn one_conversation_overview_is_addressable_by_canonical_id() {
        let temporary = tempdir().unwrap();
        let app = PromptingTime::new(
            Store::open_in_memory().await.unwrap(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            Vec::<Arc<dyn ProviderAdapter>>::new(),
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let created = app
            .create_conversation_overview(ConversationRequest {
                title: "Targeted refresh".to_owned(),
                objective: String::new(),
                constraints: Vec::new(),
                workspace: ConversationWorkspace::Projectless,
                routing_profile: RoutingProfile::BestFit,
            })
            .await
            .unwrap();

        let loaded = app
            .load_conversation_overview(created.conversation.id)
            .await
            .unwrap();

        assert_eq!(loaded, created);
        assert_eq!(loaded.routing_profile, RoutingProfile::BestFit);
    }

    #[tokio::test]
    async fn a_failed_login_refuses_turns_for_its_provider_and_routes_the_rest_elsewhere() {
        let temporary = tempdir().unwrap();
        let claude = Arc::new(RecoveryAdapter {
            id: ProviderId::Claude,
            ..RecoveryAdapter::new()
        });
        let codex = Arc::new(RecoveryAdapter::new());
        let app = PromptingTime::new(
            Store::open_in_memory().await.unwrap(),
            Router::with_default_provider(Some(ProviderId::Claude)),
            WorkspaceManager::new(temporary.path()),
            vec![
                Arc::clone(&claude) as Arc<dyn ProviderAdapter>,
                Arc::clone(&codex) as Arc<dyn ProviderAdapter>,
            ],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let submit = |command: &str, provider_override| {
            let app = &app;
            let command = command.to_owned();
            async move {
                let conversation = app
                    .create_conversation(ConversationRequest::projectless(&command))
                    .await
                    .unwrap();
                app.submit(SubmitRequest {
                    context_budget: None,
                    thinking: None,
                    command_id: command,
                    conversation_id: conversation.id,
                    content: "hello".to_owned(),
                    provider_override,
                })
                .await
            }
        };

        app.set_login_failed(ProviderId::Claude, true);
        let Err(refused) = submit("asks-for-claude", Some(ProviderId::Claude)).await else {
            panic!("a turn asking for Claude ran while its login failed");
        };
        assert!(
            matches!(
                &refused,
                AppError::Routing(RoutingError::RequestedProviderUnavailable {
                    provider: ProviderId::Claude,
                    blockers,
                }) if blockers == &[crate::router::RoutingBlocker::Unavailable(ProviderUnavailability::Unauthenticated)]
            ),
            "{refused:?}"
        );
        let elsewhere = submit("asks-for-anyone", None).await.unwrap();
        assert_eq!(elsewhere.decision.provider, ProviderId::Codex);
        assert_eq!(claude.health_checks.load(Ordering::SeqCst), 0);

        app.set_login_failed(ProviderId::Claude, false);
        let back = submit("after-signing-in", None).await.unwrap();
        assert_eq!(back.decision.provider, ProviderId::Claude);
    }

    #[tokio::test]
    async fn startup_recovery_batches_a_deep_large_tree_child_before_parent() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let conversation = store
            .create_conversation(crate::store::NewConversation::projectless(
                "large recovery tree",
            ))
            .await
            .unwrap();
        let (run, root) = store
            .create_run(conversation.id, ProviderId::Codex)
            .await
            .unwrap();
        store
            .bind_native_session(run.id, "root-native")
            .await
            .unwrap();
        store
            .append_run_event(run.id, root.id, ProviderEventRecord::started())
            .await
            .unwrap();

        for batch in 0..4 {
            let start = batch * 55;
            let child_ids = (start..start + 55)
                .map(|index| format!("sibling-{index}"))
                .collect::<Vec<_>>();
            let statuses = child_ids
                .iter()
                .map(|id| crate::providers::NativeChildStatus {
                    native_thread_id: id.clone(),
                    status: crate::providers::NativeAgentStatus::Running,
                })
                .collect();
            store
                .append_run_event(
                    run.id,
                    root.id,
                    ProviderEventRecord::child_agent(
                        format!("spawn-siblings-{batch}"),
                        "root-native",
                        child_ids,
                        statuses,
                        "spawn agents",
                        "running",
                    ),
                )
                .await
                .unwrap();
        }
        let mut parent_native = "sibling-0".to_owned();
        for depth in 0..25 {
            let child_native = format!("deep-{depth}");
            store
                .append_run_event(
                    run.id,
                    root.id,
                    ProviderEventRecord::child_agent(
                        format!("spawn-deep-{depth}"),
                        &parent_native,
                        vec![child_native.clone()],
                        vec![crate::providers::NativeChildStatus {
                            native_thread_id: child_native.clone(),
                            status: crate::providers::NativeAgentStatus::Running,
                        }],
                        "spawn nested agent",
                        "running",
                    ),
                )
                .await
                .unwrap();
            parent_native = child_native;
        }

        let mut agents = Vec::new();
        let mut cursor = None;
        loop {
            let page = store
                .load_agent_page(conversation.id, cursor.take(), 200)
                .await
                .unwrap();
            agents.extend(page.items.into_iter().map(|item| item.agent));
            let Some(next) = page.next_cursor else { break };
            cursor = Some(next);
        }
        assert!(agents.len() > 200);
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            Vec::<Arc<dyn ProviderAdapter>>::new(),
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();

        assert_eq!(app.reconcile_startup().await.unwrap(), 1);
        assert!(
            store
                .load_recovery_agent_batch(200)
                .await
                .unwrap()
                .is_empty()
        );

        let mut interrupted_at = HashMap::new();
        let mut event_cursor = None;
        loop {
            let page = store
                .load_timeline(conversation.id, event_cursor.take(), 200)
                .await
                .unwrap();
            for event in page.items {
                if event.content.ends_with("interrupted") {
                    interrupted_at.insert(event.agent_id, event.sequence);
                }
            }
            let Some(next) = page.next_cursor else { break };
            event_cursor = Some(next);
        }
        assert_eq!(interrupted_at.len(), agents.len());
        for agent in agents {
            if let Some(parent_id) = agent.parent_id {
                assert!(interrupted_at[&agent.id] < interrupted_at[&parent_id]);
            }
        }
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn startup_requeues_a_persisted_queued_root_without_creating_another_run() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let adapter = Arc::new(RecoveryAdapter::new());
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("queued recovery"))
            .await
            .unwrap();
        let thinking = ThinkingDecision::resolve(
            ThinkingPreference::Manual {
                level: "high".into(),
            },
            "recover",
        )
        .unwrap();
        let PreparedSubmission::Created { run, .. } = store
            .prepare_submission(NewSubmission {
                context_budget: ContextBudget::Tokens { tokens: 400_000 },
                thinking_decision: thinking.clone(),
                ..recovery_submission(conversation.id)
            })
            .await
            .unwrap()
        else {
            panic!("fixture must create a queued run");
        };

        app.set_thinking_preference(
            conversation.id,
            ThinkingPreference::Manual {
                level: "low".into(),
            },
        )
        .await
        .unwrap();
        app.set_context_budget(conversation.id, ContextBudget::Tokens { tokens: 200_000 })
            .await
            .unwrap();
        assert_eq!(app.reconcile_startup().await.unwrap(), 0);
        wait_for_run_status(&store, run.id, RunStatus::Completed).await;

        assert_eq!(
            *adapter.context_budgets.lock().unwrap(),
            vec![ContextBudget::Tokens { tokens: 400_000 }; 2]
        );
        assert_eq!(*adapter.thinking.lock().unwrap(), vec![thinking.clone()]);
        let audit = store.load_run_audit(conversation.id, run.id).await.unwrap();
        assert_eq!(audit.thinking_decision, thinking);
        assert_eq!(
            audit
                .thinking_configuration
                .unwrap()
                .configured_effort
                .as_deref(),
            Some("high")
        );

        assert_eq!(adapter.starts.load(Ordering::SeqCst), 1);
        assert_eq!(adapter.resumes.load(Ordering::SeqCst), 0);
        assert_eq!(adapter.turns.load(Ordering::SeqCst), 1);
        assert_eq!(
            store.load_run(run.id).await.unwrap().dispatch_certainty,
            Some(DispatchCertainty::MayHaveDispatched)
        );
        assert_eq!(store.pending_recovery().await.unwrap().len(), 0);
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn crash_after_provider_acceptance_never_dispatches_the_turn_twice() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let (adapter, gate) = RecoveryAdapter::blocked();
        let adapter = Arc::new(adapter);
        let first = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = first
            .create_conversation(ConversationRequest::projectless("crash recovery"))
            .await
            .unwrap();
        let PreparedSubmission::Created { run, .. } = store
            .prepare_submission(recovery_submission(conversation.id))
            .await
            .unwrap()
        else {
            panic!("fixture must create a queued run");
        };

        assert_eq!(first.reconcile_startup().await.unwrap(), 0);
        wait_for_provider_calls(&adapter.starts, 1).await;
        first.supervisor.crash_for_test().await;

        let second = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        assert_eq!(second.reconcile_startup().await.unwrap(), 0);
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(100),
                wait_for_provider_calls(&adapter.starts, 2),
            )
            .await
            .is_err()
        );
        assert_eq!(adapter.starts.load(Ordering::SeqCst), 1);
        assert_eq!(
            store.load_run(run.id).await.unwrap().dispatch_certainty,
            Some(DispatchCertainty::MayHaveDispatched)
        );
        assert_eq!(
            store.load_run(run.id).await.unwrap().status,
            RunStatus::Queued
        );
        store.expire_dispatch_lease_for_test(run.id).await.unwrap();
        assert_eq!(second.reconcile_abandoned_dispatches().await.unwrap(), 1);
        assert_eq!(adapter.starts.load(Ordering::SeqCst), 1);
        assert_eq!(
            store.load_run(run.id).await.unwrap().status,
            RunStatus::Interrupted
        );
        gate.add_permits(1);
        second.shutdown().await.unwrap();
    }

    /// Prompting Time restarting while a Claude turn runs: the turn is interrupted, never sent
    /// again, and the next turn resumes the same Claude session.
    #[tokio::test]
    async fn restart_mid_claude_turn_recovers() {
        use std::os::unix::fs::PermissionsExt;

        use crate::providers::eevee::EeveeAdapter;

        const STAND_IN: &str = include_str!("../tests/fixtures/claude_stand_in.py");
        const BODY: &str = "assistant([{'type':'text','text':'INVENTED-ANSWER'}])\nresult()";
        let temporary = tempdir().unwrap();
        let folder = temporary.path().to_path_buf();
        std::fs::create_dir(folder.join("work")).unwrap();
        let binary = folder.join("claude");
        std::fs::write(&binary, format!("{STAND_IN}\n{BODY}\n")).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(folder.join("hold-prompt"), "").unwrap();
        let adapter = || -> Arc<dyn ProviderAdapter> {
            Arc::new(EeveeAdapter::claude(
                binary.clone(),
                None,
                folder.join("transcripts"),
            ))
        };
        let prompts = || {
            std::fs::read_to_string(folder.join("prompts"))
                .unwrap_or_default()
                .lines()
                .count()
        };
        let store = Store::open_in_memory().await.unwrap();
        let workspace = WorkspaceManager::new(folder.join("work"));
        let first = PromptingTime::new(
            store.clone(),
            Router::default(),
            workspace.clone(),
            vec![adapter()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = first
            .create_conversation(ConversationRequest::projectless("Restart"))
            .await
            .unwrap();
        let request = |content: &str| SubmitRequest {
            context_budget: None,
            thinking: None,
            command_id: uuid::Uuid::now_v7().to_string(),
            conversation_id: conversation.id,
            content: content.to_owned(),
            provider_override: Some(ProviderId::Claude),
        };
        let run_id = first
            .submit(request("Remember"))
            .await
            .unwrap()
            .handle
            .run_id();
        // Claude has the message when Prompting Time stops.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !folder.join("prompt.ready").exists() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let native = store
            .load_provider_session(conversation.id, ProviderId::Claude)
            .await
            .unwrap()
            .unwrap();
        first.supervisor.crash_for_test().await;

        let second = PromptingTime::new(
            store.clone(),
            Router::default(),
            workspace.clone(),
            vec![adapter()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        assert_eq!(second.reconcile_startup().await.unwrap(), 0);
        store.expire_dispatch_lease_for_test(run_id).await.unwrap();
        assert_eq!(second.reconcile_abandoned_dispatches().await.unwrap(), 1);
        let run = store.load_run(run_id).await.unwrap();
        assert_eq!(run.status, RunStatus::Interrupted);
        assert_eq!(
            run.dispatch_certainty,
            Some(DispatchCertainty::MayHaveDispatched)
        );
        assert_eq!(prompts(), 1, "the turn was sent again");
        std::fs::write(folder.join("prompt.release"), "").unwrap();
        drop(first);

        let next = second.submit(request("Recall")).await.unwrap();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(10), next.handle.wait())
                .await
                .unwrap()
                .unwrap()
                .status,
            RunStatus::Completed
        );
        assert_eq!(
            store
                .load_provider_session(conversation.id, ProviderId::Claude)
                .await
                .unwrap()
                .unwrap(),
            native
        );
        let args = std::fs::read_to_string(folder.join("args")).unwrap();
        assert!(
            args.contains(&format!("--resume={}", native.native_id)),
            "{args}"
        );
        assert_eq!(prompts(), 2);
        second.shutdown().await.unwrap();
    }

    /// Prompting Time restarting while a Codex turn runs: the turn is interrupted, never sent
    /// again, and the next turn resumes the same thread on the new app-server.
    #[tokio::test]
    async fn restart_mid_codex_turn_recovers() {
        use std::os::unix::fs::PermissionsExt;

        use crate::providers::eevee::EeveeAdapter;

        const STAND_IN: &str = include_str!("../tests/fixtures/codex_stand_in.py");
        let temporary = tempdir().unwrap();
        let folder = temporary.path().to_path_buf();
        std::fs::create_dir(folder.join("work")).unwrap();
        let binary = folder.join("codex");
        std::fs::write(&binary, STAND_IN).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let adapter = || {
            let binary = binary.clone();
            let transcripts = folder.join("transcripts");
            async move {
                let adapter: Arc<dyn ProviderAdapter> = Arc::new(
                    EeveeAdapter::codex(
                        binary,
                        None,
                        transcripts,
                        std::time::Duration::from_secs(10),
                    )
                    .await
                    .unwrap(),
                );
                adapter
            }
        };
        let sent = |method: &str| {
            std::fs::read_to_string(folder.join("log.jsonl"))
                .unwrap_or_default()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .filter(|message| message["method"] == method)
                .map(|message| message["params"].clone())
                .collect::<Vec<_>>()
        };
        let store = Store::open_in_memory().await.unwrap();
        let workspace = WorkspaceManager::new(folder.join("work"));
        let first = PromptingTime::new(
            store.clone(),
            Router::default(),
            workspace.clone(),
            vec![adapter().await],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = first
            .create_conversation(ConversationRequest::projectless("Restart"))
            .await
            .unwrap();
        let request = |content: &str| SubmitRequest {
            context_budget: None,
            thinking: None,
            command_id: uuid::Uuid::now_v7().to_string(),
            conversation_id: conversation.id,
            content: content.to_owned(),
            provider_override: Some(ProviderId::Codex),
        };
        let run_id = first
            .submit(request("hold Remember"))
            .await
            .unwrap()
            .handle
            .run_id();
        // Codex has the message when Prompting Time stops.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while sent("turn/start").is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let native = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(native) = store
                    .load_provider_session(conversation.id, ProviderId::Codex)
                    .await
                    .unwrap()
                {
                    return native;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        first.supervisor.crash_for_test().await;
        drop(first);

        let second = PromptingTime::new(
            store.clone(),
            Router::default(),
            workspace.clone(),
            vec![adapter().await],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        assert_eq!(second.reconcile_startup().await.unwrap(), 0);
        store.expire_dispatch_lease_for_test(run_id).await.unwrap();
        assert_eq!(second.reconcile_abandoned_dispatches().await.unwrap(), 1);
        let run = store.load_run(run_id).await.unwrap();
        assert_eq!(run.status, RunStatus::Interrupted);
        assert_eq!(
            run.dispatch_certainty,
            Some(DispatchCertainty::MayHaveDispatched)
        );
        assert_eq!(sent("turn/start").len(), 1, "the turn was sent again");

        let next = second.submit(request("Recall")).await.unwrap();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(10), next.handle.wait())
                .await
                .unwrap()
                .unwrap()
                .status,
            RunStatus::Completed
        );
        assert_eq!(
            store
                .load_provider_session(conversation.id, ProviderId::Codex)
                .await
                .unwrap()
                .unwrap(),
            native
        );
        assert_eq!(
            sent("thread/resume")
                .last()
                .map(|resume| resume["threadId"].clone()),
            Some(serde_json::json!(native.native_id))
        );
        let starts = sent("turn/start");
        assert_eq!(starts.len(), 2);
        assert_eq!(starts[1]["threadId"], native.native_id.as_str());
        assert_eq!(starts[1]["input"][0]["text"], "Recall");
        second.shutdown().await.unwrap();
    }

    /// Prompting Time restarting while a Devin turn runs: the turn is interrupted, never sent
    /// again, and the next turn loads the same Devin session.
    #[tokio::test]
    async fn restart_mid_devin_turn_recovers() {
        use std::os::unix::fs::PermissionsExt;

        use crate::providers::eevee::EeveeAdapter;

        const STAND_IN: &str = include_str!("../tests/fixtures/devin_stand_in.py");
        const BODY: &str = "text('INVENTED-ANSWER')\nstop()";
        let temporary = tempdir().unwrap();
        let folder = temporary.path().to_path_buf();
        std::fs::create_dir(folder.join("work")).unwrap();
        let binary = folder.join("devin");
        std::fs::write(&binary, format!("{STAND_IN}\n{BODY}\n")).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(folder.join("hold-prompt"), "").unwrap();
        let adapter = || -> Arc<dyn ProviderAdapter> {
            Arc::new(EeveeAdapter::devin(
                binary.clone(),
                None,
                folder.join("transcripts"),
            ))
        };
        let lines = |name: &str| {
            std::fs::read_to_string(folder.join(name))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let store = Store::open_in_memory().await.unwrap();
        let workspace = WorkspaceManager::new(folder.join("work"));
        let first = PromptingTime::new(
            store.clone(),
            Router::default(),
            workspace.clone(),
            vec![adapter()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = first
            .create_conversation(ConversationRequest::projectless("Restart"))
            .await
            .unwrap();
        let request = |content: &str| SubmitRequest {
            context_budget: None,
            thinking: None,
            command_id: uuid::Uuid::now_v7().to_string(),
            conversation_id: conversation.id,
            content: content.to_owned(),
            provider_override: Some(ProviderId::Devin),
        };
        let run_id = first
            .submit(request("Remember"))
            .await
            .unwrap()
            .handle
            .run_id();
        // Devin has the message when Prompting Time stops.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !folder.join("prompt.ready").exists() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let native = store
            .load_provider_session(conversation.id, ProviderId::Devin)
            .await
            .unwrap()
            .unwrap();
        first.supervisor.crash_for_test().await;

        let second = PromptingTime::new(
            store.clone(),
            Router::default(),
            workspace.clone(),
            vec![adapter()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        assert_eq!(second.reconcile_startup().await.unwrap(), 0);
        store.expire_dispatch_lease_for_test(run_id).await.unwrap();
        assert_eq!(second.reconcile_abandoned_dispatches().await.unwrap(), 1);
        let run = store.load_run(run_id).await.unwrap();
        assert_eq!(run.status, RunStatus::Interrupted);
        assert_eq!(
            run.dispatch_certainty,
            Some(DispatchCertainty::MayHaveDispatched)
        );
        assert_eq!(lines("prompts").len(), 1, "the turn was sent again");
        std::fs::remove_file(folder.join("hold-prompt")).unwrap();
        std::fs::write(folder.join("prompt.release"), "").unwrap();
        drop(first);

        let next = second.submit(request("Recall")).await.unwrap();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(10), next.handle.wait())
                .await
                .unwrap()
                .unwrap()
                .status,
            RunStatus::Completed
        );
        assert_eq!(
            store
                .load_provider_session(conversation.id, ProviderId::Devin)
                .await
                .unwrap()
                .unwrap(),
            native
        );
        assert_eq!(
            lines("loads").last().map(String::as_str),
            Some(format!("\"{}\"", native.native_id).as_str())
        );
        let prompts = lines("prompts");
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[1], "\"Recall\"");
        second.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn stale_dispatch_claim_is_interrupted_without_provider_redispatch() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let adapter = Arc::new(RecoveryAdapter::new());
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("stale claim"))
            .await
            .unwrap();
        let PreparedSubmission::Created { run, .. } = store
            .prepare_submission(recovery_submission(conversation.id))
            .await
            .unwrap()
        else {
            panic!("fixture must create a queued run");
        };
        assert!(
            store
                .claim_provider_dispatch(
                    run.id,
                    "crashed-instance",
                    std::time::Duration::from_secs(15),
                )
                .await
                .unwrap()
        );
        store.expire_dispatch_lease_for_test(run.id).await.unwrap();

        assert_eq!(app.reconcile_startup().await.unwrap(), 0);
        assert_eq!(app.reconcile_abandoned_dispatches().await.unwrap(), 1);
        assert_eq!(adapter.starts.load(Ordering::SeqCst), 0);
        assert_eq!(adapter.resumes.load(Ordering::SeqCst), 0);
        assert_eq!(adapter.turns.load(Ordering::SeqCst), 0);
        assert_eq!(
            store.load_run(run.id).await.unwrap().status,
            RunStatus::Interrupted
        );
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn failed_stale_reconciliation_can_be_reclaimed_by_the_same_app() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let adapter = Arc::new(RecoveryAdapter::new());
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("retry stale recovery"))
            .await
            .unwrap();
        let PreparedSubmission::Created { run, .. } = store
            .prepare_submission(recovery_submission(conversation.id))
            .await
            .unwrap()
        else {
            panic!("fixture must create a queued run");
        };
        assert!(
            store
                .claim_provider_dispatch(
                    run.id,
                    "crashed-instance",
                    std::time::Duration::from_secs(15),
                )
                .await
                .unwrap()
        );
        store.expire_dispatch_lease_for_test(run.id).await.unwrap();
        store.reject_recovery_events_for_test().await.unwrap();

        assert!(app.reconcile_abandoned_dispatches().await.is_err());
        assert_eq!(adapter.starts.load(Ordering::SeqCst), 0);

        store.allow_recovery_events_for_test().await.unwrap();
        store.expire_dispatch_lease_for_test(run.id).await.unwrap();
        assert_eq!(app.reconcile_abandoned_dispatches().await.unwrap(), 1);
        assert_eq!(
            store.load_run(run.id).await.unwrap().status,
            RunStatus::Interrupted
        );
        assert_eq!(adapter.starts.load(Ordering::SeqCst), 0);
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn active_supervisor_renews_its_dispatch_lease() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let (adapter, gate) = RecoveryAdapter::blocked();
        let adapter = Arc::new(adapter);
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("lease renewal"))
            .await
            .unwrap();
        let PreparedSubmission::Created { run, .. } = store
            .prepare_submission(recovery_submission(conversation.id))
            .await
            .unwrap()
        else {
            panic!("fixture must create a queued run");
        };

        assert_eq!(app.reconcile_startup().await.unwrap(), 0);
        wait_for_provider_calls(&adapter.starts, 1).await;
        store.delay_dispatch_lease_for_test(run.id).await.unwrap();
        let observer = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        assert_eq!(observer.reconcile_startup().await.unwrap(), 0);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;

        assert!(
            store
                .has_protected_provider_dispatch_lease(run.id, DISPATCH_LEASE_STALE_GRACE,)
                .await
                .unwrap()
        );
        gate.add_permits(1);
        wait_for_run_status(&store, run.id, RunStatus::Completed).await;
        observer.shutdown().await.unwrap();
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn concurrent_startup_reconciliation_claims_one_provider_dispatch() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let (adapter, gate) = RecoveryAdapter::blocked();
        let adapter = Arc::new(adapter);
        let first = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let second = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = first
            .create_conversation(ConversationRequest::projectless("concurrent recovery"))
            .await
            .unwrap();
        let PreparedSubmission::Created { run, .. } = store
            .prepare_submission(recovery_submission(conversation.id))
            .await
            .unwrap()
        else {
            panic!("fixture must create a queued run");
        };
        let claim_barrier = Arc::new(Barrier::new(2));
        first
            .supervisor
            .synchronize_recovery_claim_for_test(Arc::clone(&claim_barrier));
        second
            .supervisor
            .synchronize_recovery_claim_for_test(claim_barrier);

        let (first_recovery, second_recovery) =
            tokio::join!(first.reconcile_startup(), second.reconcile_startup());
        assert_eq!(first_recovery.unwrap(), 0);
        assert_eq!(second_recovery.unwrap(), 0);
        wait_for_provider_calls(&adapter.starts, 1).await;
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(100),
                wait_for_provider_calls(&adapter.starts, 2),
            )
            .await
            .is_err()
        );
        assert_eq!(adapter.starts.load(Ordering::SeqCst), 1);

        gate.add_permits(1);
        wait_for_run_status(&store, run.id, RunStatus::Completed).await;
        first.shutdown().await.unwrap();
        second.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn dispatch_claim_transaction_failure_makes_zero_provider_calls() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let adapter = Arc::new(RecoveryAdapter::new());
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("claim failure"))
            .await
            .unwrap();
        let PreparedSubmission::Created { .. } = store
            .prepare_submission(recovery_submission(conversation.id))
            .await
            .unwrap()
        else {
            panic!("fixture must create a queued run");
        };
        store.reject_dispatch_claims_for_test().await.unwrap();

        assert!(app.reconcile_startup().await.is_err());
        assert_eq!(adapter.starts.load(Ordering::SeqCst), 0);
        assert_eq!(adapter.resumes.load(Ordering::SeqCst), 0);
        assert_eq!(adapter.turns.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn submission_and_dispatch_claim_roll_back_together_on_transaction_failure() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let adapter = Arc::new(RecoveryAdapter::new());
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("atomic submission claim"))
            .await
            .unwrap();
        let request = SubmitRequest {
            context_budget: None,
            thinking: None,
            command_id: "atomic-claim-command".to_owned(),
            conversation_id: conversation.id,
            content: "run after the transaction succeeds".to_owned(),
            provider_override: Some(ProviderId::Codex),
        };
        store.reject_dispatch_claims_for_test().await.unwrap();

        assert!(app.submit(request.clone()).await.is_err());
        assert!(
            store
                .load_submission(&request.command_id)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(adapter.starts.load(Ordering::SeqCst), 0);

        store.allow_dispatch_claims_for_test().await.unwrap();
        let submitted = app.submit(request).await.unwrap();
        assert!(!submitted.duplicate);
        wait_for_run_status(&store, submitted.handle.run_id(), RunStatus::Completed).await;
        assert_eq!(adapter.starts.load(Ordering::SeqCst), 1);
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn pending_claims_are_renewed_before_root_capacity_is_available() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let (adapter, gate) = RecoveryAdapter::blocked();
        let adapter = Arc::new(adapter);
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let mut runs = Vec::new();
        for index in 0..5 {
            let conversation = app
                .create_conversation(ConversationRequest::projectless(format!(
                    "pending lease {index}"
                )))
                .await
                .unwrap();
            let PreparedSubmission::Created { run, .. } = store
                .prepare_submission(recovery_submission(conversation.id))
                .await
                .unwrap()
            else {
                panic!("fixture must create a queued run");
            };
            runs.push(run.id);
        }

        assert_eq!(app.reconcile_startup().await.unwrap(), 0);
        wait_for_provider_calls(&adapter.starts, 4).await;
        let pending = *runs.last().unwrap();
        store.delay_dispatch_lease_for_test(pending).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(
            store
                .has_protected_provider_dispatch_lease(pending, DISPATCH_LEASE_STALE_GRACE,)
                .await
                .unwrap()
        );

        gate.add_permits(5);
        for run_id in runs {
            wait_for_run_status(&store, run_id, RunStatus::Completed).await;
        }
        assert_eq!(adapter.starts.load(Ordering::SeqCst), 5);
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn interrupted_pending_claim_is_fenced_before_provider_dispatch() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let (adapter, gate) = RecoveryAdapter::blocked();
        let adapter = Arc::new(adapter);
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let mut runs = Vec::new();
        for index in 0..5 {
            let conversation = app
                .create_conversation(ConversationRequest::projectless(format!(
                    "pending fence {index}"
                )))
                .await
                .unwrap();
            let PreparedSubmission::Created { run, root } = store
                .prepare_submission(recovery_submission(conversation.id))
                .await
                .unwrap()
            else {
                panic!("fixture must create a queued run");
            };
            runs.push((run.id, root.id));
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }

        assert_eq!(app.reconcile_startup().await.unwrap(), 0);
        wait_for_provider_calls(&adapter.starts, 4).await;
        let (pending_run, pending_root) = *runs.last().unwrap();
        store
            .append_run_event(
                pending_run,
                pending_root,
                ProviderEventRecord::interrupted(),
            )
            .await
            .unwrap();

        gate.add_permits(4);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(adapter.starts.load(Ordering::SeqCst), 4);
        assert_eq!(
            store.load_run(pending_run).await.unwrap().status,
            RunStatus::Interrupted
        );
        let _ = app.shutdown().await;
    }

    #[tokio::test]
    async fn startup_does_not_replay_a_queued_turn_after_a_session_was_bound() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let adapter = Arc::new(RecoveryAdapter::new());
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("queued session recovery"))
            .await
            .unwrap();
        let PreparedSubmission::Created { run, .. } = store
            .prepare_submission(recovery_submission(conversation.id))
            .await
            .unwrap()
        else {
            panic!("fixture must create a queued run");
        };
        store
            .bind_native_session(run.id, "retained-session")
            .await
            .unwrap();

        assert_eq!(app.reconcile_startup().await.unwrap(), 1);

        assert_eq!(adapter.starts.load(Ordering::SeqCst), 0);
        assert_eq!(adapter.resumes.load(Ordering::SeqCst), 0);
        assert_eq!(adapter.turns.load(Ordering::SeqCst), 0);
        assert_eq!(
            store.load_run(run.id).await.unwrap().status,
            RunStatus::Interrupted
        );
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn startup_does_not_replay_an_ambiguous_running_turn() {
        let temporary = tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let adapter = Arc::new(RecoveryAdapter::new());
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(temporary.path()),
            vec![adapter.clone()],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(ConversationRequest::projectless("ambiguous recovery"))
            .await
            .unwrap();
        let PreparedSubmission::Created { run, root } = store
            .prepare_submission(recovery_submission(conversation.id))
            .await
            .unwrap()
        else {
            panic!("fixture must create a queued run");
        };
        store
            .bind_native_session(run.id, "retained-session")
            .await
            .unwrap();
        store
            .append_run_event(run.id, root.id, ProviderEventRecord::started())
            .await
            .unwrap();

        assert_eq!(app.reconcile_startup().await.unwrap(), 1);
        assert_eq!(
            store.load_run(run.id).await.unwrap().status,
            RunStatus::Interrupted
        );
        assert_eq!(adapter.starts.load(Ordering::SeqCst), 0);
        assert_eq!(adapter.resumes.load(Ordering::SeqCst), 0);
        assert_eq!(adapter.turns.load(Ordering::SeqCst), 0);
        assert!(
            store
                .load_timeline(conversation.id, None, 20)
                .await
                .unwrap()
                .items
                .iter()
                .any(|event| event.content.contains("Review its output and workspace"))
        );
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn aborting_conversation_persistence_rolls_back_owned_isolated_state() {
        let temp = tempdir().unwrap();
        let repository = temp.path().join("repository");
        std::fs::create_dir(&repository).unwrap();
        run_git(&repository, &["init", "--initial-branch=main"]);
        run_git(&repository, &["config", "user.name", "Prompting Time Test"]);
        run_git(
            &repository,
            &["config", "user.email", "prompting-time@example.test"],
        );
        std::fs::write(repository.join("tracked.txt"), "initial\n").unwrap();
        run_git(&repository, &["add", "tracked.txt"]);
        run_git(&repository, &["commit", "-m", "initial"]);
        let store = Store::open_in_memory().await.unwrap();
        let barrier = store.install_conversation_persistence_barrier();
        let app_data = temp.path().join("app-data");
        let app = Arc::new(
            PromptingTime::new(
                store,
                Router::default(),
                WorkspaceManager::new(&app_data),
                Vec::<Arc<dyn ProviderAdapter>>::new(),
                MAX_CONCURRENT_ROOT_RUNS,
            )
            .unwrap(),
        );
        let task_app = Arc::clone(&app);
        let task_repository = repository.clone();
        let create = tokio::spawn(async move {
            task_app
                .create_conversation(ConversationRequest {
                    title: "cancel persistence".to_owned(),
                    objective: "verify exact rollback".to_owned(),
                    constraints: Vec::new(),
                    workspace: ConversationWorkspace::Isolated(task_repository),
                    routing_profile: RoutingProfile::Balanced,
                })
                .await
        });

        barrier.transaction_started.wait().await;
        create.abort();
        assert!(create.await.unwrap_err().is_cancelled());
        app.shutdown().await.unwrap();

        let worktrees = git_output(&repository, &["worktree", "list", "--porcelain"]);
        assert!(!worktrees.contains(&app_data.display().to_string()));
        let refs = git_output(
            &repository,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads/prompting-time",
                "refs/prompting-time",
            ],
        );
        assert!(refs.trim().is_empty());
    }

    fn run_git(directory: &std::path::Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(args)
            .output_locked()
            .unwrap();
        assert!(
            output.status.success(),
            "git command failed: {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn git_output(directory: &std::path::Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(args)
            .output_locked()
            .unwrap();
        assert!(output.status.success(), "git command failed: {args:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}
