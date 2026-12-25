use std::borrow::Cow;

use super::*;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CommandError {
    pub code: Cow<'static, str>,
    pub message: String,
    pub action: Option<String>,
}

/// The Prompting Time that owns a task: this Mac's, or the cloud's. The Mac app's shell sends each
/// call to the instance it names.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Instance {
    #[default]
    Local,
    Cloud,
}

/// Whether the Mac app's list includes the cloud instance's tasks: it answered, it didn't, or no
/// cloud instance is set up.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CloudStatus {
    Connected,
    Unreachable,
    #[default]
    Off,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum ProviderId {
    Codex,
    Claude,
    Devin,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInstallation {
    pub id: ProviderId,
    pub installed: bool,
    pub available: bool,
    pub version: Option<String>,
    pub diagnostic: Option<String>,
    pub capabilities: Vec<ProviderCapability>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapSnapshot {
    pub providers: Vec<ProviderInstallation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_diagnostic: Option<CommandError>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ListConversationsRequest {
    pub cursor: Option<String>,
    pub limit: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ListChildConversationsRequest {
    pub parent_id: String,
    pub cursor: Option<String>,
    pub limit: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LoadConversationRequest {
    pub conversation_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ThinkingPreference {
    Auto,
    ProviderDefault,
    Manual { level: String },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingDecision {
    pub preference: ThinkingPreference,
    pub requested_effort: Option<String>,
    pub reason: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingConfiguration {
    pub model: String,
    pub supported_efforts: Vec<String>,
    pub configured_effort: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SetThinkingPreferenceRequest {
    pub conversation_id: String,
    pub preference: ThinkingPreference,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ContextBudget {
    ProviderDefault,
    Tokens { tokens: u32 },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SetContextBudgetRequest {
    pub conversation_id: String,
    pub preference: ContextBudget,
}

/// Sets the model the conversation runs on `provider` from its next turn there, a running turn
/// keeping its own; null takes the provider back to the model its CLI is configured with.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SetModelChoiceRequest {
    pub conversation_id: String,
    pub provider: ProviderId,
    pub model: Option<String>,
}

/// Sets how Auto picks the provider for the conversation's next turns.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SetRoutingProfileRequest {
    pub conversation_id: String,
    pub routing_profile: RoutingProfile,
}

/// Asks for the models and efforts `provider` offers: the kept list, or with `refresh` one read
/// from its CLI now, as the picker asks once a list it got is stale.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ListModelChoicesRequest {
    pub provider: ProviderId,
    pub refresh: bool,
}

/// The models and efforts an AI offers, as eevee-chat lists them: Ditto's `AgentChoices`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentChoices {
    pub ai: ProviderId,
    /// When the list was read from the CLI, in RFC 3339, UTC.
    pub fetched_at: String,
    /// Whether it is over an hour old, so a newer list is being read; the picker asks again with
    /// a refresh to wait for it.
    pub stale: bool,
    pub families: Vec<AgentModelFamily>,
}

/// A family of models, such as Devin's `Claude Opus 5.5`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentModelFamily {
    pub id: String,
    pub label: String,
    pub options: Vec<AgentChoiceOption>,
}

/// A model the user may choose, as the CLI's `--model` takes it, at one effort, fast or not.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentChoiceOption {
    pub model: String,
    pub effort: Option<String>,
    pub fast: bool,
    pub label: String,
    /// Its context window in tokens, when the CLI lists it.
    #[specta(type = Option<f64>)]
    pub window: Option<u64>,
}

/// How many tokens a conversation's context holds, where it compacts, and the tokens its turns
/// used: eevee-chat's `ContextTokens`, which is Ditto's, field for field. Its counts, here and in
/// [`Tokens`], are `u64`s typed as `u32` for TypeScript, whose `number` holds them, since an
/// `f64`'s type there is nullable.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
pub struct ContextTokens {
    /// Tokens the context holds now; 0 right after the agent compacted it, or when it said its
    /// turn's usage but not yet the context's size.
    #[specta(type = u32)]
    pub used: u64,
    /// The model's context window, when the agent has said it.
    #[specta(type = Option<u32>)]
    pub window: Option<u64>,
    /// The size at which the agent compacts the context: the context budget the last turn ran
    /// with; null for the provider's default.
    #[specta(type = Option<u32>)]
    pub compacts_at: Option<u64>,
    /// The tokens of the last turn that said its usage; null until a turn has.
    pub last_turn: Option<Tokens>,
    /// The tokens of every turn of the session that said its usage, added up.
    pub turns_total: Tokens,
}

/// Tokens a turn, or the turns, used; 0 for a count the CLI doesn't say.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, Type)]
pub struct Tokens {
    /// Input tokens not read from the cache.
    #[specta(type = u32)]
    pub input: u64,
    /// Input tokens read from the cache.
    #[specta(type = u32)]
    pub cache_read: u64,
    /// Input tokens written to the cache.
    #[specta(type = u32)]
    pub cache_write: u64,
    #[specta(type = u32)]
    pub output: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSummary {
    /// Set by the Mac app's shell: an instance names its own tasks Local.
    pub instance: Instance,
    /// When it last changed, in milliseconds since 1970, which orders the list.
    pub updated_at: String,
    pub context_budget: ContextBudget,
    pub run_context_budget: Option<ContextBudget>,
    pub thinking_preference: ThinkingPreference,
    pub thinking_decision: Option<ThinkingDecision>,
    pub thinking_configuration: Option<ThinkingConfiguration>,
    /// The model the conversation chose for each provider; a provider with none runs its
    /// configured model.
    #[serde(default)]
    pub model_choices: BTreeMap<ProviderId, String>,
    /// How full the conversation's context is, as its session last reported it, for Ditto's
    /// context ring; null until it reports, and absent from a peer that predates it.
    // Boxed, so a summary stays small enough for `Response` to hold.
    #[serde(default)]
    pub context: Option<Box<ContextTokens>>,
    pub id: String,
    pub parent_id: Option<String>,
    pub title: String,
    pub has_children: bool,
    pub summary: Option<String>,
    pub capabilities: ConversationCapabilities,
    pub routing_profile: RoutingProfile,
    pub workspace_id: Option<String>,
    pub archived: bool,
    pub project_root: Option<String>,
    pub remote: Option<RemoteRepo>,
    pub current_run_id: Option<String>,
    pub provider: Option<ProviderId>,
    pub run_status: Option<RunStatus>,
    pub rollup_status: Option<RollupStatus>,
    /// The newest pending approval or question here or in a descendant. Needs you versions a
    /// waiting chat on it, so a new request brings back a chat the user hid.
    pub newest_pending_approval_id: Option<String>,
    /// When the backup this chat was restored from was made, in milliseconds since 1970: the
    /// chat says "Restored from cloud, <date>". None for a chat that wasn't restored.
    pub restored_from: Option<String>,
    /// Whether the chat is moving to the other instance, read-only meanwhile, or moved there.
    pub handoff: Option<ConversationHandoff>,
    /// Whether the cloud task's agent waits while its repo's dependencies are prepared, which
    /// takes minutes.
    #[serde(default)]
    pub preparing_dependencies: bool,
    /// The environment file proposed for the cloud task's repo, which has none: the task's agent
    /// waits until Matt approves it, and nothing runs from it before.
    #[serde(default)]
    pub environment_proposal: Option<EnvironmentProposal>,
}

/// An environment file proposed for a repo, as eevee would read it, and the hash of its text,
/// which an answer names.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentProposal {
    pub repository: String,
    pub text: String,
    pub sha256: String,
    /// The image the file names, which must hold `claude`, `codex` and `git`.
    #[serde(default)]
    pub image: Option<String>,
}

/// Matt's answer to an environment file proposed for `repository`: `approve` writes the file,
/// whose text hashes to `sha256`, where eevee reads it, and starts the tasks waiting on it;
/// otherwise nothing is written and they fail.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AnswerEnvironmentProposalRequest {
    pub repository: String,
    pub sha256: String,
    pub approve: bool,
}

/// The repo a cloud task works on, `owner/name`, and the branch it starts from: null is the
/// repo's default branch.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RemoteRepo {
    pub repository: String,
    pub git_ref: Option<String>,
}

/// A chat moving to the other instance, or one that moved there and stays here as a marker.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ConversationHandoff {
    pub moved: bool,
    pub to: MovePlace,
}

/// The instance a chat moves to.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MovePlace {
    Cloud,
    Mac,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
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

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ConversationPath {
    pub items: Vec<ConversationSummary>,
    pub truncated: bool,
    pub owner_conversation_id: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum RollupStatus {
    NeedsAttention,
    Active,
    Failed,
    Interrupted,
    Completed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ConversationPage {
    pub items: Vec<ConversationSummary>,
    pub next_cursor: Option<String>,
    /// Set by the Mac app's shell on the list of root chats.
    pub cloud: CloudStatus,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LoadTimelineRequest {
    pub conversation_id: String,
    pub cursor: Option<String>,
    pub limit: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum TimelineItemKind {
    Message,
    Tool,
    Progress,
    Diagnostic,
    Lifecycle,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum TimelinePresentation {
    Normal,
    Notice,
    Failure,
    Telemetry,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum MessageRole {
    User,
    Assistant,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TimelineItem {
    pub operation: Option<ToolOperationSummary>,
    pub id: String,
    pub conversation_id: String,
    pub run_id: String,
    pub agent_id: String,
    pub sequence: String,
    pub kind: TimelineItemKind,
    pub presentation: TimelinePresentation,
    pub role: Option<MessageRole>,
    pub content: String,
    pub content_bytes: String,
    pub truncated: bool,
    pub provider: ProviderId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CompactionActivity {
    pub run_id: String,
    pub agent_id: String,
    pub provider: ProviderId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TimelinePage {
    pub active_compaction: Option<CompactionActivity>,
    pub items: Vec<TimelineItem>,
    pub next_cursor: Option<String>,
    pub approvals: Vec<ApprovalSnapshot>,
    pub approvals_truncated: bool,
    pub approvals_next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsPage {
    pub items: Vec<TimelineItem>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LoadEventDetailRequest {
    pub event_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EventDetailSnapshot {
    pub operation: Option<ToolOperationDetailSnapshot>,
    pub id: String,
    pub content: String,
    pub content_bytes: String,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ToolOperationStatus {
    Running,
    Succeeded,
    Failed,
    Interrupted,
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ToolOperationSummary {
    pub status: ToolOperationStatus,
    pub has_details: bool,
    pub detail_revision: String,
    pub duration_ms: Option<String>,
    pub exit_code: Option<i32>,
    pub truncated: bool,
    pub conflicted: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ToolOperationDetailSnapshot {
    pub title: String,
    pub status: ToolOperationStatus,
    pub input: Option<String>,
    pub output: Option<String>,
    pub error: Option<String>,
    pub context: Option<String>,
    pub duration_ms: Option<String>,
    pub exit_code: Option<i32>,
    pub truncated: bool,
    pub conflicted: bool,
    pub detail_revision: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum RoutingProfile {
    BestFit,
    UsageBalance,
}

/// Reads an older build's `"balanced"`, which routed as Best fit does, as `BestFit`: a cloud
/// instance on such a build still sends it. Written out rather than `#[serde(alias)]`, which
/// specta would split into a type to read and one to write throughout `types.ts` and `wire.ts`.
impl<'de> Deserialize<'de> for RoutingProfile {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match &*Cow::<str>::deserialize(deserializer)? {
            "bestFit" | "balanced" => Ok(Self::BestFit),
            "usageBalance" => Ok(Self::UsageBalance),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["bestFit", "usageBalance"],
            )),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum ConversationWorkspaceRequest {
    Projectless,
    Isolated {
        path: String,
    },
    Direct {
        path: String,
    },
    /// A repo on GitHub, `owner/name`, for the cloud instance, and the branch to start from, or
    /// none for its default branch.
    Remote {
        repository: String,
        git_ref: Option<String>,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CreateConversationRequest {
    pub title: String,
    pub objective: String,
    pub constraints: Vec<String>,
    pub workspace: ConversationWorkspaceRequest,
    pub routing_profile: RoutingProfile,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InspectProjectRequest {
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPathSnapshot {
    pub is_git: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SubmitMessageRequest {
    #[specta(optional)]
    pub context_budget: Option<ContextBudget>,
    #[specta(optional)]
    pub thinking: Option<ThinkingPreference>,
    pub conversation_id: String,
    pub text: String,
    pub provider_override: Option<ProviderId>,
    pub command_id: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum RunStatus {
    Queued,
    Running,
    Waiting,
    Completed,
    Interrupted,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionSnapshot {
    pub thinking_decision: ThinkingDecision,
    pub run_id: String,
    pub status: RunStatus,
    pub provider: ProviderId,
    pub duplicate: bool,
    pub routing_explanation: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SteerRunRequest {
    pub conversation_id: String,
    pub run_id: String,
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum ApprovalResponse {
    Approved,
    Denied,
    Answer(String),
    Answers(BTreeMap<String, Vec<String>>),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RespondToApprovalRequest {
    pub approval_id: String,
    pub response: ApprovalResponse,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Denied,
    Answered,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UserInputOption {
    pub label: String,
    pub description: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UserInputQuestion {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Option<Vec<UserInputOption>>,
    pub is_other: bool,
    pub is_secret: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UserInputRequest {
    pub questions: Vec<UserInputQuestion>,
    pub auto_resolution_ms: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum FileSystemAccess {
    Read,
    Write,
    Deny,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum FileSystemPath {
    Path { path: String },
    GlobPattern { pattern: String },
    Special { value: SpecialPath },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum SpecialPath {
    Root,
    Minimal,
    ProjectRoots {
        subpath: Option<String>,
    },
    Tmpdir,
    SlashTmp,
    Unknown {
        path: String,
        subpath: Option<String>,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PermissionEntry {
    pub access: FileSystemAccess,
    pub path: FileSystemPath,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PermissionProfile {
    pub entries: Option<Vec<PermissionEntry>>,
    pub glob_scan_max_depth: Option<String>,
    pub read: Option<Vec<String>>,
    pub write: Option<Vec<String>>,
    pub network_enabled: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum ApprovalDetails {
    CommandExecution {
        command: Option<String>,
        cwd: Option<String>,
    },
    NetworkAccess {
        host: String,
        protocol: String,
        command: Option<String>,
        cwd: Option<String>,
    },
    FileChange {
        changes: Vec<FileChange>,
        grant_root: Option<String>,
        reason: Option<String>,
    },
    PermissionProfile {
        cwd: String,
        profile: PermissionProfile,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    pub path: String,
    pub change: FileChangeKind,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum FileChangeKind {
    Add,
    Delete,
    Update { move_path: Option<String> },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalSnapshot {
    pub id: String,
    pub run_id: String,
    pub agent_id: String,
    pub provider: ProviderId,
    pub operation: String,
    pub scope: String,
    pub status: ApprovalStatus,
    pub response_pending: bool,
    pub agent_path: Vec<String>,
    pub agent_path_truncated: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalListKind {
    Pending,
    History,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LoadApprovalsRequest {
    pub conversation_id: String,
    pub cursor: Option<String>,
    pub limit: u32,
    pub kind: ApprovalListKind,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalPage {
    pub items: Vec<ApprovalSnapshot>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LoadApprovalDetailRequest {
    pub approval_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LoadApprovalQuestionsRequest {
    pub approval_id: String,
    pub cursor: Option<String>,
    pub limit: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalDetailSnapshot {
    pub id: String,
    pub status: ApprovalStatus,
    pub response_pending: bool,
    pub agent_path: Vec<String>,
    pub agent_path_truncated: bool,
    pub operation: String,
    pub scope: String,
    pub input: Option<UserInputRequest>,
    pub details: Option<ApprovalDetails>,
    pub question_count: u32,
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalQuestionPreview {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Option<Vec<UserInputOption>>,
    pub is_other: bool,
    pub is_secret: bool,
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalQuestionPage {
    pub items: Vec<ApprovalQuestionPreview>,
    pub total_count: u32,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InterruptRunRequest {
    pub conversation_id: String,
    pub run_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveConversationRequest {
    pub conversation_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RestoreConversationRequest {
    pub conversation_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RebuildWorktreeRequest {
    pub conversation_id: String,
}

/// What restoring an archived chat did.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RestoredConversation {
    pub worktree: RestoredWorktree,
}

/// What happened to a restored chat's worktree.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RestoredWorktree {
    /// Its worktree, if it has one, was still there.
    Kept,
    /// Prompting Time removed it while the chat was archived and rebuilt it at its base commit.
    Rebuilt,
    /// Prompting Time removed it while the chat was archived and could not rebuild it, so the chat
    /// is read-only.
    NotRebuilt { reason: String },
}

/// An archived chat as the sidebar's Archived list shows it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedConversation {
    /// Set by the Mac app's shell, as on ConversationSummary.
    pub instance: Instance,
    pub id: String,
    pub title: String,
    pub project_root: Option<String>,
    pub remote: Option<RemoteRepo>,
    /// Whether Prompting Time removed its worktree after it sat archived past the TTL.
    pub worktree_removed: bool,
    /// Why the archived-worktree sweep kept its worktree, such as "untracked files", or null.
    pub worktree_kept_reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedConversationPage {
    pub items: Vec<ArchivedConversation>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InspectWorkspaceRequest {
    pub conversation_id: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceMode {
    Projectless,
    Direct,
    Isolated,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceChangeKind {
    Present,
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    Untracked,
    Conflicted,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceChange {
    pub kind: WorkspaceChangeKind,
    pub relative_path: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSnapshot {
    pub mode: WorkspaceMode,
    pub changes: Vec<WorkspaceChange>,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum CleanupBlocker {
    NotOwned,
    MissingWorktree,
    ModifiedTrackedFiles,
    UntrackedFiles,
    UniqueCommits,
    ActiveProcess,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CleanupSnapshot {
    pub eligible: bool,
    pub blocker: Option<CleanupBlocker>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RoutingSnapshot {
    pub provider: ProviderId,
    pub profile: RoutingProfile,
    pub reason: RoutingReason,
    pub task_kind: TaskKind,
    pub override_provider: Option<ProviderId>,
    pub eligible_providers: Vec<ProviderId>,
    pub required_capabilities: Vec<ProviderCapability>,
    pub evaluations: Vec<ProviderEvaluation>,
    pub rationale: Vec<RoutingCriterion>,
    pub explanation: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProviderEvaluation {
    pub provider: ProviderId,
    pub eligible: bool,
    pub blockers: Vec<RoutingBlocker>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum RoutingBlocker {
    Unavailable(ProviderUnavailability),
    MissingCapability(ProviderCapability),
    NotReported,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ProviderUnavailability {
    NotInstalled,
    UnsupportedVersion,
    Unauthenticated,
    Unhealthy,
    QuotaBlocked,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRank {
    pub provider: ProviderId,
    pub recent_root_runs: String,
    pub stable_order: u8,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum RoutingCriterion {
    ManualOverride {
        provider: ProviderId,
    },
    EligibleProviders {
        providers: Vec<ProviderId>,
    },
    RequiredCapabilities {
        capabilities: Vec<ProviderCapability>,
    },
    Continuity {
        provider: ProviderId,
    },
    RankedCandidates {
        candidates: Vec<ProviderRank>,
    },
    SafeFallback {
        from: ProviderId,
        to: ProviderId,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum RoutingReason {
    ManualOverride,
    ConfiguredDefault,
    RequiredCapabilities,
    Continuity,
    OnlyEligibleProvider,
    LeastUsed,
    DeterministicTieBreak,
    SafeFallback,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum TaskKind {
    Implementation,
    Review,
    Research,
    General,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ProviderCapability {
    Streaming,
    Steering,
    DeferredApproval,
    Interruption,
    Resume,
    ChildAgents,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CurrentRunSnapshot {
    pub id: String,
    pub provider: ProviderId,
    pub status: RunStatus,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InspectorSnapshot {
    pub workspace: WorkspaceSnapshot,
    pub execution_path: String,
    pub owned_worktree: bool,
    pub cleanup: CleanupSnapshot,
    pub current_run: Option<CurrentRunSnapshot>,
    pub routing: Option<RoutingSnapshot>,
    pub handoff: Option<String>,
    pub active_descendant_count: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ListRunAuditsRequest {
    pub conversation_id: String,
    pub cursor: Option<String>,
    pub limit: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LoadRunAuditRequest {
    pub conversation_id: String,
    pub run_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RunAuditSummarySnapshot {
    pub id: String,
    pub provider: ProviderId,
    pub status: RunStatus,
    pub reason: Option<RoutingReason>,
    pub routing_truncated: bool,
    pub has_handoff: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RunAuditPage {
    pub items: Vec<RunAuditSummarySnapshot>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RunAuditDetailSnapshot {
    pub thinking_decision: ThinkingDecision,
    pub thinking_configuration: Option<ThinkingConfiguration>,
    pub id: String,
    pub provider: ProviderId,
    pub status: RunStatus,
    pub routing: Option<RoutingSnapshot>,
    pub reason: Option<RoutingReason>,
    pub routing_truncated: bool,
    pub handoff: Option<String>,
    pub handoff_truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum AppEvent {
    ConversationChanged {
        sequence: String,
        instance: Instance,
        conversation_id: String,
    },
    RunChanged {
        sequence: String,
        instance: Instance,
        // Original execution owner, which can differ from the displayed child conversation.
        conversation_id: String,
        run_id: String,
    },
    ReloadRequired {
        sequence: String,
    },
    PluginChanged {
        sequence: String,
        instance: Instance,
        plugin: String,
        /// Paths relative to the plugin's state folder of the files that changed there, such as
        /// "runs/<run>/drafts.json". Empty when Prompting Time changed the plugin itself: installed
        /// it, checked its prerequisites, or its start command started or ended. Null when more
        /// files changed than one event lists.
        files: Option<Vec<String>>,
    },
    /// The cloud's secrets changed: a row, a status, or a refresh due.
    SecretsChanged {
        sequence: String,
    },
}

/// Where a plugin comes from. A release or archive must match its SHA-256 (64 hexadecimal
/// digits); a folder runs in place, for developing a plugin. Paths are absolute.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PluginSource {
    Release { url: String, sha256: String },
    Archive { path: String, sha256: String },
    Folder { path: String },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InstallPluginRequest {
    pub source: PluginSource,
    /// The user's answer about the plugin's needs: the needs it allows, any others refused. Null
    /// before the user is asked, which answers a plugin that declares a need the user hasn't
    /// answered with the question (`PluginInstall::Asks`), installing nothing.
    pub access: Option<Vec<PluginNeed>>,
}

/// A capability a plugin's manifest asks for (its `needs`), which the user allows or refuses.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PluginNeed {
    /// On the cloud instance, measure and remove files under /data and /tmp through Prompting
    /// Time's storage helper, except its secrets, database, and sockets.
    MachineStorage,
    /// On the cloud instance, the user's Forge key as `WANDB_API_KEY` in each of its commands.
    ForgeKey,
}

/// What an install asks the user before it installs.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginAccessQuestion {
    pub name: String,
    pub title: String,
    pub version: String,
    /// The version installed now, which the install replaces; null for a new plugin.
    pub replaces: Option<String>,
    /// The needs to ask about: all a new plugin declares, or what an update adds.
    pub asks: Vec<PluginNeed>,
    /// Whether the plugin runs as a user of its own on this instance, the cloud one, so allowing a
    /// need gives it something; false on the Mac, where it runs as the user.
    pub own_user: bool,
}

/// How an install ended: installed, or asking the user about the plugin's needs first.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PluginInstall {
    Installed { plugin: Box<PluginSnapshot> },
    Asks { question: PluginAccessQuestion },
}

/// One of a plugin's needs the user allowed.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginGrant {
    pub need: PluginNeed,
    /// When the user allowed it, in milliseconds since 1970.
    pub granted_at: String,
    /// When the plugin last used it, in milliseconds since 1970, to the minute: for
    /// machine_storage, the storage helper's last allowed request; null before its first, and for
    /// forge_key, whose uses Prompting Time doesn't see.
    pub last_used: Option<String>,
}

/// What the storage helper holds for a plugin (`hold`), until Prompting Time deletes each entry 7
/// days after it was held.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginHeld {
    pub count: u32,
    /// The bytes they use, as a decimal number.
    pub bytes: String,
}

/// One of a plugin's needs, to allow or take back.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginAccessRequest {
    pub plugin: String,
    pub need: PluginNeed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginSnapshot {
    pub name: String,
    pub title: String,
    pub version: String,
    pub description: String,
    pub source: PluginSource,
    pub folder: String,
    pub state_folder: String,
    /// The settings' JSON Schema, as JSON text.
    pub settings_schema: String,
    /// Where the window loads the plugin's page, in a frame sandboxed to scripts only, such as
    /// "pt-plugin://wooper/index.html?pt=<token>". The token, which only this URL carries, keeps
    /// another plugin's page from loading the page in its own frame.
    pub page_url: String,
    /// The origins whose URLs the page may ask Prompting Time to open in the user's browser, such
    /// as "https://github.com": the manifest's `page.open_urls`.
    pub open_urls: Vec<String>,
    pub actions: Vec<PluginAction>,
    pub prerequisites: Vec<PluginPrerequisite>,
    /// Why the settings that decide which programs are needed could not be read; the plugin
    /// does not start until they can be.
    pub settings_error: Option<String>,
    /// What the manifest asks for (`needs`).
    #[serde(default)]
    pub needs: Vec<PluginNeed>,
    /// What the user allowed of those, for where the plugin now comes from.
    #[serde(default)]
    pub grants: Vec<PluginGrant>,
    /// Whether the plugin runs as a user of its own, as on the cloud instance, so its grants matter.
    #[serde(default)]
    pub own_user: bool,
    /// What the storage helper holds for the plugin, which Prompting Time deletes 7 days after each
    /// was held; null when nothing is held.
    #[serde(default)]
    pub held: Option<PluginHeld>,
    pub process: PluginProcess,
    /// The manifest's `status` key: null unless the status action prints status format 2.
    pub status: Option<PluginStatusConfig>,
}

/// The vocabulary of a plugin's status format 2, which its status action fills in.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginStatusConfig {
    pub format: u32,
    /// The groups items go in; the window orders, folds, and puts them under Needs you by these.
    pub groups: Vec<PluginStatusGroup>,
    /// The actions an item's row may offer, run with `--item <id>` after their own arguments.
    pub item_actions: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginStatusGroup {
    pub id: String,
    pub title: String,
    /// Whether the group's items wait on the user, which lists them under Needs you.
    pub needs_you: bool,
    /// Where the group lists among the plugin's groups, lowest first.
    pub order: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginAction {
    pub name: String,
    pub title: String,
    pub description: String,
    /// The user confirms what the action will do before it runs for real.
    pub confirm: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginPrerequisite {
    pub command: String,
    pub purpose: String,
    pub needed: bool,
    /// Where the program was found, or null when it is missing.
    pub path: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum PluginProcess {
    /// Prompting Time started it and stops it when Prompting Time quits.
    Started {
        pid: u32,
    },
    /// Another copy holds the run lock, such as one started from a terminal.
    RunningElsewhere {
        pid: u32,
    },
    NotRunning {
        exit: Option<PluginExit>,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginExit {
    pub code: Option<i32>,
    pub output: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginActionRequest {
    pub plugin: String,
    pub action: String,
    pub args: Vec<String>,
    /// For an action that needs confirmation: null runs it with --print, which changes nothing and
    /// returns the preview and fingerprint to confirm; the confirmed fingerprint then runs it for
    /// real.
    pub confirmed_fingerprint: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginActionResult {
    pub exit_code: Option<i32>,
    /// The start of what the action printed, at most PLUGIN_ACTION_OUTPUT_LIMIT bytes.
    pub stdout: String,
    /// Whether the action printed more than PLUGIN_ACTION_OUTPUT_LIMIT bytes, so stdout is cut off.
    pub stdout_truncated: bool,
    pub stderr: String,
    pub fingerprint: Option<String>,
    /// What a --print run will do, for the confirmation: the text of the file it saved in the
    /// plugin's state folder, whose SHA-256 is the fingerprint.
    pub preview: Option<String>,
}

/// A file a plugin's page asks to open: its absolute path, such as an image in the plugin's state
/// folder.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OpenPluginFileRequest {
    pub plugin: String,
    pub path: String,
}

/// A file of a plugin's page, by its decoded URL path in the page's folder, such as
/// "/assets/index.js".
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginPageFileRequest {
    pub plugin: String,
    pub path: String,
}

/// A plugin file's bytes and its type by its extension, which the Mac app reads from the cloud
/// instance: a page file to serve, or a file the page asks to open. `name` is the last part of the
/// path a file to open resolves to, with every symlink followed, which the Mac names its copy;
/// empty for a page file, which the Mac serves rather than copies, and from a server that predates
/// it, whose files the Mac then refuses to open.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
pub struct PluginFile {
    #[serde(with = "base64_bytes")]
    #[specta(type = String)]
    pub bytes: Vec<u8>,
    pub content_type: String,
    #[serde(default)]
    pub name: String,
}

/// Bytes as base64 text on the socket, a third larger than the bytes rather than the three or four
/// times a JSON array of numbers takes.
pub(crate) mod base64_bytes {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        STANDARD
            .decode(String::deserialize(deserializer)?)
            .map_err(serde::de::Error::custom)
    }
}

/// Names the plugin to stop, start, or read the log of.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginNameRequest {
    pub plugin: String,
}

/// The end of what a plugin's start command printed since Prompting Time last started it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginLog {
    /// The log file, which each start empties.
    pub path: String,
    /// The end of the file, from its first whole line; empty before the first start.
    pub text: String,
    /// Whether the file holds more than `text`.
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SavePluginSettingsRequest {
    pub plugin: String,
    /// The settings to change, as JSON object text.
    pub values: String,
}

/// What the menu bar extra shows, as the window's sidebar shows it: the chats that matter at a
/// glance, each background agent's status in the same words, with its row's buttons, and how many
/// items need you.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpdateMenuBarRequest {
    /// False removes the icon from the menu bar: the user turned it off, or there is no chat and no
    /// background agent to show.
    pub visible: bool,
    /// The chats waiting on you, those that run, and the few most recent others, each in list order.
    pub chats: Vec<MenuBarChat>,
    pub agents: Vec<MenuBarAgent>,
    /// The items of status format 2 under Needs you.
    pub needs_you: u32,
}

/// One root chat in the menu bar extra, from either instance.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Type)]
#[serde(rename_all = "camelCase")]
pub struct MenuBarChat {
    /// The chat's ID, which choosing it carries back to the window.
    pub id: String,
    pub title: String,
    /// The status words of its sidebar row, such as "waiting for you" or "working".
    pub state: String,
    pub section: MenuBarSection,
    /// Whether it runs on the cloud instance, which "(cloud)" after its title marks.
    pub cloud: bool,
    /// Whether it runs on the cloud instance while the cloud doesn't answer, which "(cloud,
    /// offline)" marks instead, where the sidebar grays its row. Choosing it still opens it, as
    /// clicking that row does, so the menu doesn't disable it: AppKit sends no click for a disabled
    /// item.
    pub offline: bool,
}

/// Where a chat shows in the menu bar extra, in the menu's order.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Type)]
#[serde(rename_all = "camelCase")]
pub enum MenuBarSection {
    /// It waits on an approval, a question, or a proposed environment file.
    NeedsYou,
    /// It runs, waits for its turn, or prepares its repo.
    Running,
    /// One of the most recent others.
    Recent,
}

/// One background agent in the menu bar extra.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Type)]
#[serde(rename_all = "camelCase")]
pub struct MenuBarAgent {
    /// The plugin's name, which the agent's commands carry back to the window.
    pub plugin: String,
    pub title: String,
    /// The status words of the agent's sidebar row, such as "Running · next poll 3:45 PM" or
    /// "Can't review · Docker isn't running".
    pub status: String,
    /// Whether the agent fails, is blocked, or can't start, which a dot on the icon shows.
    pub alert: bool,
    /// The row's buttons in order: Pause, Resume, or Start while it is stopped, then Poll now.
    pub controls: Vec<MenuBarControl>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Type)]
#[serde(rename_all = "camelCase")]
pub struct MenuBarControl {
    pub action: MenuBarAction,
    /// The button's label, such as "Pause" or "Polling…".
    pub label: String,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum MenuBarAction {
    Pause,
    Resume,
    Start,
    Poll,
}

/// A choice in the menu bar extra that the window carries out as the sidebar would. Prompting Time
/// sends it as the `prompting-time://menu-bar` event, and brings the window forward first for one
/// that opens a screen.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum MenuBarCommand {
    /// Pause, Resume, Start, or Poll now.
    Agent {
        plugin: String,
        action: MenuBarAction,
    },
    /// The agent's screen.
    OpenAgent { plugin: String },
    /// The chat, by its ID.
    OpenChat { id: String },
    /// The first item under Needs you.
    OpenNeedsYou,
    /// The Settings screen, from the app menu's Settings… (⌘,).
    OpenSettings,
    /// Light, dark, or macOS's, from the View menu's Appearance.
    Appearance { choice: Appearance },
}

/// Where the Mac app finds the cloud instance, as config.json's `cloud` says: the tag of the
/// CoreWeave sandbox it runs in, or its WebSocket's URL.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum CloudLocation {
    Tag { tag: String },
    Url { url: String },
}

/// Settings' Cloud: the config file the Mac app reads the cloud instance from, and where it says
/// the instance is, if it names one. A change applies from Prompting Time's next start.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CloudSetup {
    pub config_path: String,
    pub location: Option<CloudLocation>,
}

/// Whether the window shows light, dark, or what macOS shows: Settings' Appearance and the View
/// menu's choose it, and the window keeps it on this device.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Appearance {
    System,
    Light,
    Dark,
}

/// Where agent work runs: the jobs of Prompting Time and of each plugin that declares an
/// `execution` block in its manifest, and the providers they can run on.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionSettings {
    /// The provider a job runs on when nothing else names one; null runs it locally.
    pub default: Option<String>,
    /// Prompting Time's own jobs first, then each plugin's, each named by its title.
    pub products: Vec<ExecutionProductSettings>,
    /// The installed providers and any the config names that aren't installed, by name.
    pub providers: Vec<ExecutionProvider>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionProductSettings {
    /// The product's table in the config, such as "wooper".
    pub section: String,
    /// What the screen calls the product: Prompting Time, or a plugin's title.
    pub title: String,
    /// The table's own "default": the provider its unset jobs run on before the top-level one.
    pub default: Option<String>,
    pub jobs: Vec<ExecutionJob>,
    /// The text settings the product declares, such as the image a job's environment starts from.
    pub settings: Vec<ExecutionTextSetting>,
    /// For a plugin whose table an earlier product claims too, that product's title: the table's
    /// jobs and settings are listed under it, so this one lists none.
    pub shares_with: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionJob {
    /// The job's key in its product's table, such as "review".
    pub key: String,
    /// What the screen calls it, such as "Reviews".
    pub label: String,
    /// The provider the job's own key names, "local" included; null falls back to the defaults.
    pub provider: Option<String>,
    /// False for a job its product runs only locally for now.
    pub editable: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionTextSetting {
    pub key: String,
    pub label: String,
    pub value: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionProvider {
    pub name: String,
    /// The manifest's title; the name for a provider that isn't installed.
    pub title: String,
    /// Null for a provider that isn't installed.
    pub version: Option<String>,
    pub needs_key: bool,
    /// False for a provider the config names that isn't installed.
    pub installed: bool,
    /// True for a provider that isn't installed but that the config file sets up by hand, with a
    /// command that is there to run: jobs can run on it, and Check runs through that command.
    pub configured: bool,
    /// True for an installed provider whose config table names a program outside its folder, set
    /// by hand, so jobs, Check, and Set key run that program instead.
    pub runs_other_program: bool,
    /// For the provider whose key the cloud instance keeps itself, whether a key is set; null for a
    /// provider that keeps its own key.
    pub forge_key_set: Option<bool>,
}

/// The changes one save makes, all or none.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SaveExecutionSettingsRequest {
    pub changes: Vec<ExecutionSettingChange>,
}

/// One change; null removes the key, so a job falls back to the defaults.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum ExecutionSettingChange {
    Default {
        provider: Option<String>,
    },
    /// Only a job whose `editable` is true.
    Job {
        section: String,
        job: String,
        provider: Option<String>,
    },
    /// The `default` of a product with an editable job: where its unset jobs run before the
    /// top-level default.
    ProductDefault {
        section: String,
        provider: Option<String>,
    },
    /// A text setting the product declares; a blank value removes it too.
    Setting {
        section: String,
        key: String,
        value: Option<String>,
    },
}

/// Where a provider comes from: a release archive over HTTPS or an archive file on this Mac,
/// each refused unless its SHA-256 (64 hexadecimal digits) matches. Paths are absolute.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProviderSource {
    Release { url: String, sha256: String },
    Archive { path: String, sha256: String },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InstallExecutionProviderRequest {
    pub source: ProviderSource,
}

/// Names the provider to check.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionProviderRequest {
    pub provider: String,
}

/// A provider's API key, which Prompting Time sends once to the provider's `set-key` and never
/// keeps. Its Debug output leaves the key out.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SetExecutionProviderKeyRequest {
    pub provider: String,
    pub key: String,
}

impl std::fmt::Debug for SetExecutionProviderKeyRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SetExecutionProviderKeyRequest")
            .field("provider", &self.provider)
            .field("key", &"•••")
            .finish()
    }
}
