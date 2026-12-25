use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::process::Output;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::context_budget::ContextBudget;
pub use crate::domain::{
    ApprovalRequestDetails, FileChangeApprovalDetail, FileChangeKind, RequestedFileSystemAccess,
    RequestedFileSystemEntry, RequestedFileSystemPath, RequestedFileSystemPermissions,
    RequestedNetworkPermissions, RequestedPermissionProfile, RequestedSpecialPath, UserInputOption,
    UserInputQuestion, UserInputRequest,
};
use crate::domain::{ConversationId, MutationState, RemoteRepo};
use crate::spawn::TokioSpawn;
use crate::thinking::{ThinkingConfiguration, ThinkingDecision};

mod command;
pub mod eevee;

pub use command::{child_path, provider_command, withheld, withhold_from_providers};

#[derive(
    Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum ProviderId {
    Codex,
    Claude,
    Devin,
}

impl ProviderId {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude",
            Self::Devin => "Devin",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProviderCapability {
    Streaming,
    Steering,
    DeferredApproval,
    Interruption,
    Resume,
    ChildAgents,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ProviderCapabilities(Vec<ProviderCapability>);

impl ProviderCapabilities {
    pub fn supports(&self, capability: ProviderCapability) -> bool {
        self.0.contains(&capability)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = ProviderCapability> + '_ {
        self.0.iter().copied()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<const N: usize> From<[ProviderCapability; N]> for ProviderCapabilities {
    fn from(capabilities: [ProviderCapability; N]) -> Self {
        Self::from_iter(capabilities)
    }
}

impl FromIterator<ProviderCapability> for ProviderCapabilities {
    fn from_iter<T: IntoIterator<Item = ProviderCapability>>(capabilities: T) -> Self {
        let mut capabilities = capabilities.into_iter().collect::<Vec<_>>();
        capabilities.sort_unstable();
        capabilities.dedup();
        Self(capabilities)
    }
}

impl<'de> Deserialize<'de> for ProviderCapabilities {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(Vec::<ProviderCapability>::deserialize(deserializer)?
            .into_iter()
            .collect())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "status")]
pub enum ProviderHealth {
    Healthy { version: String },
    Unavailable { category: String },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartSession {
    #[serde(default = "ContextBudget::provider_default")]
    pub context_budget: ContextBudget,
    pub conversation_id: ConversationId,
    pub working_directory: PathBuf,
    /// A cloud task's repo, which its sandbox starts on; None on the Mac.
    #[serde(default)]
    pub remote: Option<RemoteRepo>,
    /// The model the session runs, as the CLI's `--model` takes it: the conversation's choice
    /// for this provider. None runs the adapter's configured model. A running turn keeps the
    /// model it started with, since not every CLI changes a live session's model.
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeSession {
    #[serde(default = "ContextBudget::provider_default")]
    pub context_budget: ContextBudget,
    pub conversation_id: ConversationId,
    pub working_directory: PathBuf,
    /// A cloud task's repo, which its sandbox starts on; None on the Mac.
    #[serde(default)]
    pub remote: Option<RemoteRepo>,
    /// The model the session runs, as `StartSession::model` says. The runtime resumes the chat's
    /// session before each turn, so a new choice reaches the next turn: an adapter holding the
    /// session idle on another model opens it again with this one.
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSession {
    pub provider: ProviderId,
    pub native_id: String,
    /// Provider-native identity shared by related sessions, when exposed by the provider.
    pub native_group_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnRequest {
    #[serde(default = "ContextBudget::provider_default")]
    pub context_budget: ContextBudget,
    pub prompt: String,
    #[serde(default = "ThinkingDecision::provider_default")]
    pub thinking: ThinkingDecision,
}

impl TurnRequest {
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            context_budget: ContextBudget::provider_default(),
            thinking: ThinkingDecision::provider_default(),
        }
    }

    pub fn with_thinking(mut self, thinking: ThinkingDecision) -> Self {
        self.thinking = thinking;
        self
    }

    pub fn with_context_budget(mut self, context_budget: ContextBudget) -> Self {
        self.context_budget = context_budget;
        self
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum ApprovalResponse {
    Approved,
    Denied,
    Answer(String),
    Answers(BTreeMap<String, Vec<String>>),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NativeSubAgentActivityKind {
    Started,
    Interacted,
    Interrupted,
    Completed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeChildStatus {
    pub native_thread_id: String,
    pub status: NativeAgentStatus,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum NativeAgentStatus {
    PendingInit,
    Running,
    Interrupted,
    Completed,
    Errored,
    Shutdown,
    NotFound,
    Unrecognized(String),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum NativeChildEvent {
    Started,
    Completed,
    Interrupted,
    Failed,
    ApprovalRequested {
        request_id: String,
        operation: String,
        scope: String,
        details: Option<ApprovalRequestDetails>,
    },
    UserInputRequested {
        request_id: String,
        questions: Vec<UserInputQuestion>,
        auto_resolution_ms: Option<u64>,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeChildTurn {
    pub native_thread_id: String,
    pub native_turn_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ProviderEvent {
    Compaction {
        observation: crate::context_compaction::CompactionObservation,
    },
    /// Mutation evidence without sufficient ownership metadata for a display row.
    MutationEvidence {
        mutation: MutationState,
    },
    NativeChildIdentity {
        #[serde(rename = "parentNativeThreadId")]
        parent_native_thread_id: String,
        #[serde(rename = "nativeThreadId")]
        native_thread_id: String,
    },
    NativeChild {
        owner: NativeChildTurn,
        event: NativeChildEvent,
    },
    TurnStarted {
        native_turn_id: String,
    },
    AssistantMessage {
        content: String,
    },
    AssistantMessageDelta {
        native_item_id: String,
        content: String,
    },
    Progress {
        content: String,
    },
    ToolActivity {
        description: String,
        mutation: MutationState,
    },
    NativeItemActivity {
        native_item_id: String,
        native_turn_id: Option<String>,
        native_agent_id: Option<String>,
        operation: Option<crate::tool_operation::ToolOperation>,
        description: String,
        mutation: MutationState,
    },
    ChildAgentActivity {
        native_item_id: String,
        parent_native_thread_id: String,
        child_native_thread_ids: Vec<String>,
        child_statuses: Vec<NativeChildStatus>,
        operation: String,
        status: String,
    },
    SubAgentActivity {
        native_item_id: String,
        agent_thread_id: String,
        agent_path: String,
        activity: NativeSubAgentActivityKind,
    },
    ApprovalRequested {
        request_id: String,
        operation: String,
        scope: String,
        details: Option<ApprovalRequestDetails>,
    },
    UserInputRequested {
        request_id: String,
        questions: Vec<UserInputQuestion>,
        auto_resolution_ms: Option<u64>,
    },
    /// How full the session's context is, or the tokens the turn has used so far; the runtime
    /// keeps it as the conversation's context (`crate::context_usage`).
    ContextUsage {
        report: crate::context_usage::ContextReport,
    },
    /// A forward-compatible notification retained without its potentially sensitive payload.
    Unrecognized {
        method: String,
    },
    TurnCompleted,
    Interrupted,
}

impl ProviderEvent {
    pub fn control_request_id(&self) -> Option<&str> {
        match self {
            Self::ApprovalRequested { request_id, .. }
            | Self::UserInputRequested { request_id, .. }
            | Self::NativeChild {
                event:
                    NativeChildEvent::ApprovalRequested { request_id, .. }
                    | NativeChildEvent::UserInputRequested { request_id, .. },
                ..
            } => Some(request_id),
            _ => None,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::TurnCompleted | Self::Interrupted)
    }
}

#[async_trait]
pub trait ProviderTurnOwner: Send {
    async fn shutdown(self: Box<Self>) -> Result<(), ProviderError>;
}

/// An event stream coupled to the resource that owns its provider turn.
///
/// `shutdown` must stop and await every process/request owned by the turn. Dropping an owner
/// without calling `shutdown` must still initiate termination, so timeout and unwind paths cannot
/// orphan provider processes.
pub struct ProviderTurn {
    events: mpsc::Receiver<Result<ProviderEvent, ProviderError>>,
    owner: Option<Box<dyn ProviderTurnOwner>>,
    thinking: Option<ThinkingConfiguration>,
}

impl ProviderTurn {
    pub fn new(
        events: mpsc::Receiver<Result<ProviderEvent, ProviderError>>,
        owner: impl ProviderTurnOwner + 'static,
    ) -> Self {
        Self {
            events,
            owner: Some(Box::new(owner)),
            thinking: None,
        }
    }

    pub fn with_thinking(mut self, thinking: ThinkingConfiguration) -> Self {
        self.thinking = Some(thinking);
        self
    }

    pub fn thinking(&self) -> Option<&ThinkingConfiguration> {
        self.thinking.as_ref()
    }

    pub async fn recv(&mut self) -> Option<Result<ProviderEvent, ProviderError>> {
        self.events.recv().await.map(|event| {
            event.and_then(|mut event| {
                if let ProviderEvent::NativeItemActivity {
                    native_item_id,
                    native_turn_id,
                    native_agent_id,
                    operation,
                    description,
                    ..
                } = &mut event
                {
                    if [
                        Some(native_item_id.as_str()),
                        native_turn_id.as_deref(),
                        native_agent_id.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|id| id.is_empty() || id.len() > 256)
                    {
                        return Err(ProviderError::Protocol {
                            category: "tool-identity-bounds".into(),
                        });
                    }
                    if let Some(value) = operation.take() {
                        let bounded = value.bounded();
                        *description = bounded.title.clone();
                        *operation = Some(bounded);
                    }
                }
                Ok(event)
            })
        })
    }

    pub async fn shutdown(&mut self) -> Result<(), ProviderError> {
        match self.owner.take() {
            Some(owner) => owner.shutdown().await,
            None => Ok(()),
        }
    }
}

impl fmt::Debug for ProviderTurn {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProviderTurn")
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DispatchCertainty {
    NotDispatched,
    MayHaveDispatched,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProviderErrorCategory {
    NotInstalled,
    TimedOut,
    InspectionFailed,
    Rejected,
    UnsupportedThinking,
    UnsupportedContextBudget,
    Protocol,
    Transport,
    MalformedJson,
    OversizedFrame,
    ProcessExited,
    StreamClosed,
    ContractViolation,
}

/// A provider session boundary owned by the run supervisor.
///
/// Adapter futures must be cancellation-safe: dropping any operation future must release its
/// request resources, and dropping a turn-start future must stop any process/request it owns.
/// Long-lived child processes must also terminate when the adapter/session that owns them drops.
#[async_trait]
pub trait ProviderAdapter: Send + Sync {
    fn id(&self) -> ProviderId;
    fn capabilities(&self) -> ProviderCapabilities;
    async fn health(&self) -> Result<ProviderHealth, ProviderError>;
    async fn start_session(&self, request: StartSession) -> Result<ProviderSession, ProviderError>;
    async fn resume_session(
        &self,
        native_id: &str,
        request: ResumeSession,
    ) -> Result<ProviderSession, ProviderError>;
    async fn start_turn(
        &self,
        session: &ProviderSession,
        request: TurnRequest,
    ) -> Result<ProviderTurn, ProviderError>;
    async fn steer(
        &self,
        session: &ProviderSession,
        active_turn: &str,
        text: &str,
    ) -> Result<(), ProviderError>;
    async fn respond(
        &self,
        session: &ProviderSession,
        request_id: &str,
        response: ApprovalResponse,
    ) -> Result<(), ProviderError>;
    async fn interrupt(
        &self,
        session: &ProviderSession,
        active_turn: &str,
    ) -> Result<(), ProviderError>;

    /// Lets go of the session `native_id`, when this adapter holds one open, and waits until it
    /// has: a chat moving away takes its session's files whole, and one moving back opens them
    /// anew. On the cloud instance the stop saves the session's archive.
    async fn release_session(&self, _native_id: &str) {}

    /// Lets go of what the sessions of `conversation`, just archived, hold, and waits until it
    /// has. On the cloud instance a task on a repo's sessions stop, saving them, and its
    /// dependency store is released.
    async fn release_conversation(&self, _conversation: ConversationId) {}

    /// Gracefully stops and awaits resources owned by this adapter.
    ///
    /// Implementations must retain ownership if this future is cancelled so a subsequent forced
    /// shutdown can still terminate and await the resource.
    async fn shutdown(&self) -> Result<(), ProviderError> {
        Ok(())
    }

    /// Synchronously requests termination of every task or process owned by this adapter.
    fn force_shutdown(&self) {}
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInstallation {
    pub id: ProviderId,
    pub installed: bool,
    pub version: Option<String>,
    pub diagnostic: Option<String>,
}

#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum ProviderError {
    #[error("{binary} is not installed")]
    NotInstalled { binary: String, diagnostic: String },
    #[error("{binary} did not return a version within five seconds")]
    TimedOut { binary: String, diagnostic: String },
    #[error("{binary} could not be inspected")]
    InspectionFailed { binary: String, diagnostic: String },
    #[error("provider protocol failed ({category})")]
    Protocol { category: String },
    #[error("provider transport failed ({category})")]
    Transport { category: String },
    #[error("provider emitted malformed JSON")]
    MalformedJson,
    #[error("provider frame exceeded the {limit} byte limit")]
    OversizedFrame { limit: usize },
    #[error("provider process exited before the stream completed")]
    ProcessExited,
    #[error("provider stream closed before completion")]
    StreamClosed,
    #[error("provider rejected the turn before dispatch ({category:?})")]
    NotDispatched { category: ProviderErrorCategory },
}

/// A statically allowlisted diagnostic; arbitrary provider text cannot construct one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProviderErrorCode {
    code: &'static str,
    content: &'static str,
}

impl ProviderErrorCode {
    pub fn as_str(self) -> &'static str {
        self.code
    }

    pub(crate) fn content(self) -> &'static str {
        self.content
    }
}

/// Each code of [`SANDBOX_CODES`] for the CLIs named, as `cli` and `Title`.
macro_rules! sandbox_codes {
    ($($cli:literal $title:literal),+) => {[$(
        (
            concat!($cli, "-sandbox-no-provider"),
            concat!($title, "'s sandbox can't start: the cloud instance has no CoreWeave provider installed."),
        ),
        (
            concat!($cli, "-sandbox-no-forge-key"),
            concat!($title, "'s sandbox can't start: the cloud instance has no Forge key (PT_FORGE_KEY)."),
        ),
        (
            concat!($cli, "-sandbox-no-image"),
            concat!($title, "'s sandbox can't start: the cloud instance doesn't know its image (PT_IMAGE)."),
        ),
        (
            concat!($cli, "-sandbox-provider-failed"),
            concat!($title, "'s sandbox can't start: CoreWeave's provider didn't start. Check the cloud instance's Forge key."),
        ),
        (
            concat!($cli, "-sandbox-refused"),
            concat!("CoreWeave refused or lost ", $title, "'s sandbox. Try again."),
        ),
        (
            concat!($cli, "-sandbox-no-stores"),
            concat!($title, "'s sandbox can't start on the repo: the cloud instance's eevee config names no provider for dependency stores ([stores] build)."),
        ),
        (
            concat!($cli, "-sandbox-no-environment"),
            concat!($title, "'s sandbox can't start: the repo has no environment file on the cloud instance."),
        ),
        (
            concat!($cli, "-sandbox-repo-unreadable"),
            concat!($title, "'s sandbox can't start: the cloud instance couldn't read the repo or its branch from GitHub. Check its GitHub sign-in and the branch's name."),
        ),
        (
            concat!($cli, "-sandbox-no-lockfile"),
            concat!($title, "'s sandbox can't start: the repo has no environment file, and its default branch has no lockfile Prompting Time could propose one from. Add the file to the cloud instance's eevee config."),
        ),
        (
            concat!($cli, "-sandbox-environment-cancelled"),
            concat!($title, "'s sandbox didn't start: the environment file proposed for the repo was cancelled, so nothing was written and nothing ran."),
        ),
        (
            concat!($cli, "-sandbox-build-failed"),
            concat!($title, "'s sandbox can't start: building the repo's first dependency store failed. Check the setup in the repo's environment file; the cloud instance's store sync tries again later."),
        ),
        (
            concat!($cli, "-sandbox-build-held-off"),
            concat!($title, "'s sandbox can't start: building the repo's first dependency store failed less than 6 hours ago from the same environment file, so the cloud instance waits 6 hours before building it again. Fix the setup in the repo's environment file to build at once, or run prompting-time-server eevee-env store build --force owner/name on the instance."),
        ),
        (
            concat!($cli, "-sandbox-no-index"),
            concat!($title, "'s sandbox can't start on the repo: the cloud instance can't read its index of dependency stores, so it neither finds nor builds a store. Check the instance's disk."),
        ),
        (
            concat!($cli, "-sandbox-top-up-failed"),
            concat!($title, "'s sandbox can't start: installing the dependencies the task's branch changes on top of the repo's store failed. Check the setup in the repo's environment file."),
        ),
        (
            concat!($cli, "-sandbox-no-store"),
            concat!($title, "'s sandbox can't start: no dependency store of the repo fits this task yet. The cloud instance builds stores every 15 minutes; try again after the next one."),
        ),
    )+]};
}

/// Why a cloud instance's Claude or Codex chat couldn't get its sandbox (`eevee::Sandboxes`), as
/// the chat shows it.
const SANDBOX_CODES: [(&str, &str); 30] = sandbox_codes!("claude" "Claude", "codex" "Codex");

impl ProviderError {
    pub fn diagnostic_code(&self) -> Option<ProviderErrorCode> {
        let Self::Protocol { category } = self else {
            return None;
        };
        if let Some(&(code, content)) = SANDBOX_CODES.iter().find(|(code, _)| code == category) {
            return Some(ProviderErrorCode { code, content });
        }
        // The one failure the chat names besides a sandbox's: a Claude turn Claude ended failed.
        const FAILED: &str = "claude-result-failed-or-deferred";
        (category == FAILED).then_some(ProviderErrorCode {
            code: FAILED,
            content: "Provider failed: protocol error (claude-result-failed-or-deferred)",
        })
    }

    pub fn dispatch_certainty(&self) -> DispatchCertainty {
        match self {
            Self::NotDispatched { .. } => DispatchCertainty::NotDispatched,
            _ => DispatchCertainty::MayHaveDispatched,
        }
    }

    pub fn category(&self) -> ProviderErrorCategory {
        match self {
            Self::NotInstalled { .. } => ProviderErrorCategory::NotInstalled,
            Self::TimedOut { .. } => ProviderErrorCategory::TimedOut,
            Self::InspectionFailed { .. } => ProviderErrorCategory::InspectionFailed,
            Self::Protocol { .. } => ProviderErrorCategory::Protocol,
            Self::Transport { .. } => ProviderErrorCategory::Transport,
            Self::MalformedJson => ProviderErrorCategory::MalformedJson,
            Self::OversizedFrame { .. } => ProviderErrorCategory::OversizedFrame,
            Self::ProcessExited => ProviderErrorCategory::ProcessExited,
            Self::StreamClosed => ProviderErrorCategory::StreamClosed,
            Self::NotDispatched { category } => *category,
        }
    }

    pub fn into_installation(self, id: ProviderId) -> ProviderInstallation {
        let diagnostic = match self {
            Self::NotInstalled { diagnostic, .. }
            | Self::TimedOut { diagnostic, .. }
            | Self::InspectionFailed { diagnostic, .. } => diagnostic,
            other => other.to_string(),
        };

        ProviderInstallation {
            id,
            installed: false,
            version: None,
            diagnostic: Some(diagnostic),
        }
    }
}

pub async fn discover_provider(
    binary: &str,
    id: ProviderId,
) -> Result<ProviderInstallation, ProviderError> {
    discover_provider_within(binary, id, Duration::from_secs(5)).await
}

/// `discover_provider` with the version command's limit, five seconds there, which tests shorten.
async fn discover_provider_within(
    binary: &str,
    id: ProviderId,
    limit: Duration,
) -> Result<ProviderInstallation, ProviderError> {
    let mut command = provider_command(binary);
    command.arg("--version").kill_on_drop(true);

    let output = timeout(limit, command.output_locked())
        .await
        .map_err(|_| ProviderError::TimedOut {
            binary: binary.to_owned(),
            diagnostic: "The version command timed out after five seconds.".to_owned(),
        })?
        .map_err(|error| {
            let diagnostic = sanitize_diagnostic(&error.to_string());

            if error.kind() == std::io::ErrorKind::NotFound {
                ProviderError::NotInstalled {
                    binary: binary.to_owned(),
                    diagnostic,
                }
            } else {
                ProviderError::InspectionFailed {
                    binary: binary.to_owned(),
                    diagnostic,
                }
            }
        })?;

    if !output.status.success() {
        return Err(ProviderError::InspectionFailed {
            binary: binary.to_owned(),
            diagnostic: output_diagnostic(&output),
        });
    }

    let version = first_version_line(&output.stdout).or_else(|| first_version_line(&output.stderr));
    match version {
        Some(version) => Ok(ProviderInstallation {
            id,
            installed: true,
            version: Some(version),
            diagnostic: None,
        }),
        None => Err(ProviderError::InspectionFailed {
            binary: binary.to_owned(),
            diagnostic: output_diagnostic(&output),
        }),
    }
}

fn first_version_line(output: &[u8]) -> Option<String> {
    String::from_utf8_lossy(output)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.to_ascii_lowercase().starts_with("warning"))
        .map(version_from_line)
}

fn version_from_line(line: &str) -> String {
    line.split_whitespace()
        .find(|word| word.chars().any(|character| character.is_ascii_digit()))
        .unwrap_or(line)
        .trim_matches(|character: char| !character.is_ascii_alphanumeric() && character != '.')
        .to_owned()
}

fn output_diagnostic(output: &Output) -> String {
    let stderr = sanitize_diagnostic(&String::from_utf8_lossy(&output.stderr));
    if stderr.is_empty() {
        sanitize_diagnostic(&String::from_utf8_lossy(&output.stdout))
    } else {
        stderr
    }
}

fn sanitize_diagnostic(diagnostic: &str) -> String {
    diagnostic
        .chars()
        .filter(|character| !character.is_control() || matches!(character, '\n' | '\t'))
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn operation_ingress_bounds_detail_and_rejects_oversized_identity_before_buffering() {
        use super::*;
        use crate::tool_operation::{MAX_OPERATION_BYTES, ToolOperation, ToolOperationStatus};
        let (sender, events) = mpsc::channel(2);
        let mut operation = ToolOperation::new("界".repeat(5000), ToolOperationStatus::Running);
        operation.output = Some("x".repeat(500_000));
        let mut event = ProviderEvent::NativeItemActivity {
            native_item_id: "item".into(),
            native_turn_id: None,
            native_agent_id: None,
            operation: Some(operation),
            description: "legacy".into(),
            mutation: MutationState::NoneObserved,
        };
        sender.send(Ok(event.clone())).await.unwrap();
        if let ProviderEvent::NativeItemActivity { native_item_id, .. } = &mut event {
            *native_item_id = "x".repeat(257);
        }
        sender.send(Ok(event)).await.unwrap();
        let mut turn = ProviderTurn {
            events,
            owner: None,
            thinking: None,
        };
        let Some(Ok(ProviderEvent::NativeItemActivity {
            operation: Some(operation),
            description,
            ..
        })) = turn.recv().await
        else {
            panic!("operation");
        };
        assert!(operation.display_bytes() <= MAX_OPERATION_BYTES);
        assert!(operation.truncated);
        assert!(description.len() <= 1024);
        assert!(turn.recv().await.unwrap().is_err());
    }

    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[tokio::test]
    async fn missing_binary_is_reported_without_panicking() {
        let result = discover_provider("definitely-not-installed", ProviderId::Codex).await;
        assert!(matches!(result, Err(ProviderError::NotInstalled { .. })));
    }

    #[tokio::test]
    async fn timed_out_provider_is_terminated() {
        let directory = std::env::temp_dir().join(format!(
            "prompting-time-provider-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time should be after the Unix epoch")
                .as_nanos()
        ));
        let marker = directory.join("still-running");
        let binary = directory.join("hanging-provider");
        fs::create_dir_all(&directory).expect("test directory should be created");
        fs::write(
            &binary,
            format!("#!/bin/sh\nsleep 1\ntouch '{}'\n", marker.display()),
        )
        .expect("test provider should be written");
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))
            .expect("test provider should be executable");

        let result = discover_provider_within(
            binary.to_str().expect("test path should be UTF-8"),
            ProviderId::Codex,
            Duration::from_millis(300),
        )
        .await;

        assert!(matches!(result, Err(ProviderError::TimedOut { .. })));
        // A provider left running would touch the marker a second after it started.
        tokio::time::sleep(Duration::from_secs(2)).await;
        let process_continued = marker.exists();
        fs::remove_dir_all(directory).expect("test directory should be removed");
        assert!(!process_continued, "timed-out provider process continued");
    }
}
