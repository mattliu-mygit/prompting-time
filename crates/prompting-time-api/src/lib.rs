use std::collections::BTreeMap;
use std::path::PathBuf;

use prompting_time_core::app::{
    AppError, ApprovalDetail as CoreApprovalDetail, ConversationOverview,
    ConversationRequest as CoreConversationRequest, ConversationWorkspace,
    InspectorSnapshot as CoreInspectorSnapshot, RestoredWorktree as CoreRestoredWorktree,
    SubmitRequest as CoreSubmitRequest, TimelineSnapshot as CoreTimelineSnapshot,
};
use prompting_time_core::domain::{
    ApprovalId, ApprovalRequestDetails as CoreApprovalRequestDetails,
    ApprovalStatus as CoreApprovalStatus, ConversationId, FileChangeKind as CoreFileChangeKind,
    MessageRole as CoreMessageRole, RemoteRepo as CoreRemoteRepo,
    RequestedFileSystemAccess as CoreFileSystemAccess,
    RequestedFileSystemPath as CoreFileSystemPath, RequestedSpecialPath as CoreSpecialPath,
    RollupStatus as CoreRollupStatus, RunId, RunStatus as CoreRunStatus, TimelineEventId,
    TimelineEventKind as CoreTimelineEventKind,
};
use prompting_time_core::execution::{
    ExecutionError, ExecutionSettings as CoreExecutionSettings,
    ExecutionSettingsChange as CoreExecutionSettingsChange, ProviderEntry as CoreProviderEntry,
    SettingChange as CoreSettingChange,
};
use prompting_time_core::handoff::HandoffError;
use prompting_time_core::plugins::{
    AccessQuestion as CoreAccessQuestion, ActionOutput as CoreActionOutput,
    ActionRequest as CoreActionRequest, Need as CoreNeed, PageFileError, PluginError,
    PluginLog as CorePluginLog, PluginProcess as CorePluginProcess,
    PluginSnapshot as CorePluginSnapshot, PluginSource as CorePluginSource,
};
use prompting_time_core::providers::{
    ApprovalResponse as CoreApprovalResponse, ProviderId as CoreProviderId,
};
use prompting_time_core::router::{
    ProviderCapability as CoreProviderCapability, ProviderEvaluation as CoreProviderEvaluation,
    ProviderRank as CoreProviderRank, ProviderUnavailability as CoreProviderUnavailability,
    RoutingBlocker as CoreRoutingBlocker, RoutingCriterion as CoreRoutingCriterion, RoutingError,
    RoutingProfile as CoreRoutingProfile, RoutingReason as CoreRoutingReason,
    TaskKind as CoreTaskKind,
};
use prompting_time_core::runtime::RuntimeError;
use prompting_time_core::store::{
    ArchivedConversation as CoreArchivedConversation, EventDetail as CoreEventDetail, Page,
    StoreError, TimelinePresentation as CoreTimelinePresentation, TimelineRecord,
};
use prompting_time_core::workspace::{
    CleanupEligibility as CoreCleanupEligibility, WorkspaceBlocker as CoreWorkspaceBlocker,
    WorkspaceChangeKind as CoreWorkspaceChangeKind, WorkspaceError,
    WorkspaceMode as CoreWorkspaceMode, WorkspaceSnapshot as CoreWorkspaceSnapshot,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

mod backups;
mod conversions;
mod dto;
mod environments;
mod frames;
mod handler;
mod host;
mod moving;
pub mod plugin_pages;
mod plugin_upload;
mod secrets;
pub mod transfer;

pub use backups::{
    BACKUP_FORMAT_VERSION, BackupChunk, BackupContents, BackupManifest, BackupSummary, BackupTask,
    BackupTaskSummary, CopyState, ExportBackupRequest, LoadBackupRequest, OnChanged,
    ReadBackupChunkRequest, RestoreBackupRequest, RestoreOutcome, RestoreResult, RestoredTask,
    keep_out_of_backups, sync_with_cloud, without_known_secrets,
};
pub use dto::*;
pub use environments::{
    EnvironmentFileCopy, EnvironmentImages, EnvironmentKeyChange, EnvironmentMacSecret,
    EnvironmentSyncOutcome, EnvironmentSyncReport, EnvironmentSyncResult, SyncEnvironmentsRequest,
    managed_here, sync_environment_files,
};
pub use frames::{
    CLOSE_UPDATE, ClientFrame, ServerFrame, UPDATE_CLOUD, update_message, update_reason,
};
pub use handler::{
    Handler, ProviderDiagnostic, StartupDiagnostic, StateError, parse_conversation_id,
};
pub use host::{AppInvalidation, Host, HostEvent, HostOptions, WriteHold};
pub use moving::{
    ExportHandoffRequest, HANDOFF_FORMAT_VERSION, HandoffManifest, HandoffPart, HandoffRequest,
    HandoffStatus, MissingParts, MoveConversationRequest, MoveDirection, WriteHandoffPartRequest,
    cancel_move, move_conversation, reconcile_moves,
};
pub use plugin_upload::{
    ABANDONED_AFTER, InstallPluginUploadRequest, PluginUploadParts, UploadPluginRequest,
    WritePluginUploadPartRequest, remove_abandoned_uploads, upload_plugin,
};
pub use secrets::{
    ClaimSecretRefreshRequest, CompleteSecretRefreshRequest, DeleteSecretRequest,
    SaveSecretSourceRequest, SecretClaim, SecretNameRequest, SecretRefreshOutcome, SecretRow,
    SecretSource, SecretStatus, SecretText, SecretsView, SetSecretValueRequest, first_line,
    is_secret_name, unix_now,
};

/// The version of what the Mac app and the cloud instance send each other. A server refuses a
/// client on another version (`ClientFrame::Hello`), so a change that a peer on an earlier or later
/// build of the same version still reads keeps it:
/// - a field added, which reads as None, or as its `#[serde(default)]`, where it's missing; readers
///   ignore unknown fields, so an earlier build drops it, which a field of a request must survive;
/// - a request added, with its response, or a variant added to an enum in a request, which a
///   server that predates it answers with "unsupported-request" and `UPDATE_CLOUD`.
///
/// Anything else bumps it: a field removed, renamed, retyped or made required; a variant added to
/// an enum the server sends, such as a status or a kind of change; a new frame; or a request that
/// means something else. `wire.ts` snapshots these types so that such a change isn't missed.
pub const PROTOCOL_VERSION: u32 = 3;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(tag = "command", content = "request", rename_all = "snake_case")]
pub enum Request {
    Bootstrap,
    ListConversations(ListConversationsRequest),
    ListChildConversations(ListChildConversationsRequest),
    LoadConversation(LoadConversationRequest),
    LoadConversationPath(LoadConversationRequest),
    LoadTimeline(LoadTimelineRequest),
    LoadDiagnostics(LoadTimelineRequest),
    LoadEventDetail(LoadEventDetailRequest),
    LoadApprovals(LoadApprovalsRequest),
    LoadApprovalDetail(LoadApprovalDetailRequest),
    LoadApprovalQuestions(LoadApprovalQuestionsRequest),
    CreateConversation(CreateConversationRequest),
    SubmitMessage(SubmitMessageRequest),
    SetThinkingPreference(SetThinkingPreferenceRequest),
    SetContextBudget(SetContextBudgetRequest),
    SetModelChoice(SetModelChoiceRequest),
    SetRoutingProfile(SetRoutingProfileRequest),
    ListModelChoices(ListModelChoicesRequest),
    SteerRun(SteerRunRequest),
    RespondToApproval(RespondToApprovalRequest),
    InterruptRun(InterruptRunRequest),
    ArchiveConversation(ArchiveConversationRequest),
    ListArchivedConversations(ListConversationsRequest),
    RestoreConversation(RestoreConversationRequest),
    RebuildWorktree(RebuildWorktreeRequest),
    InspectWorkspace(InspectWorkspaceRequest),
    InspectProject(InspectProjectRequest),
    ListRunAudits(ListRunAuditsRequest),
    LoadRunAudit(LoadRunAuditRequest),
    InstallPlugin(InstallPluginRequest),
    ListPlugins,
    PluginRequest(PluginActionRequest),
    SavePluginSettings(SavePluginSettingsRequest),
    StopPlugin(PluginNameRequest),
    StartPlugin(PluginNameRequest),
    ReadPluginLog(PluginNameRequest),
    PluginPageFile(PluginPageFileRequest),
    ReadPluginFile(OpenPluginFileRequest),
    LoadExecutionSettings,
    SaveExecutionSettings(SaveExecutionSettingsRequest),
    InstallExecutionProvider(InstallExecutionProviderRequest),
    CheckExecutionProvider(ExecutionProviderRequest),
    SetExecutionProviderKey(SetExecutionProviderKeyRequest),
    /// The cloud's side of "Sync with cloud": a new export of its finished tasks.
    ExportBackup(ExportBackupRequest),
    ReadBackupChunk(ReadBackupChunkRequest),
    ListBackups,
    LoadBackup(LoadBackupRequest),
    RestoreBackup(RestoreBackupRequest),
    /// The source of a move: marks the chat moving and builds its bundle.
    ExportHandoff(ExportHandoffRequest),
    /// The destination of a move: records its manifest and lists the parts it lacks.
    ReceiveHandoff(Box<HandoffManifest>),
    ReadHandoffPart(HandoffPart),
    WriteHandoffPart(WriteHandoffPartRequest),
    /// The destination of a move: makes the chat its own, the move's commit point.
    AcceptHandoff(HandoffRequest),
    /// The source of a move: marks its copy moved.
    FinishHandoff(HandoffRequest),
    /// Either end of a move: calls it off, refused once the chat moved.
    AbortHandoff(HandoffRequest),
    HandoffStatus(HandoffRequest),
    /// The cloud instance: Matt's answer to an environment file proposed for a repo.
    AnswerEnvironmentProposal(AnswerEnvironmentProposalRequest),
    /// The cloud instance: the Mac's environment files, each written where eevee reads it.
    SyncEnvironments(SyncEnvironmentsRequest),
    /// The cloud instance: records an archive the Mac uploads and lists the parts it lacks.
    ReceivePluginUpload(transfer::FileManifest),
    WritePluginUploadPart(Box<WritePluginUploadPartRequest>),
    /// The cloud instance: joins an uploaded archive and installs it as an archive install.
    InstallPluginUpload(InstallPluginUploadRequest),
    /// Takes back one of a plugin's needs the user allowed.
    RemovePluginAccess(PluginAccessRequest),
    /// Gives a plugin one of the needs its manifest declares, from Settings → the plugin → Access.
    AllowPluginAccess(PluginAccessRequest),
    /// The cloud instance: its secrets, the instance's own, and Forge's others.
    ListSecrets,
    /// The cloud instance: adds a secret, or changes its source and schedule.
    SaveSecretSource(SaveSecretSourceRequest),
    /// The cloud instance: saves a pasted value to Forge.
    SetSecretValue(SetSecretValueRequest),
    /// The cloud instance: runs a cloud refresher now, or makes a Mac's source due.
    RefreshSecret(SecretNameRequest),
    DeleteSecret(DeleteSecretRequest),
    /// The cloud instance: a Mac's claim on a due refresh of a source it approved.
    ClaimSecretRefresh(ClaimSecretRefreshRequest),
    /// The cloud instance: the value a Mac's claimed refresh made, saved to Forge, or why not.
    CompleteSecretRefresh(CompleteSecretRefreshRequest),
}

impl Request {
    /// Whether the request changes the data folder, which `Host::hold_writes` holds: a
    /// conversation, a plugin's install, upload or start, execution settings, or the backup export.
    fn changes_data(&self) -> bool {
        self.changes_conversations()
            || matches!(
                self,
                Request::InstallPlugin(_)
                    | Request::RemovePluginAccess(_)
                    | Request::AllowPluginAccess(_)
                    | Request::ReceivePluginUpload(_)
                    | Request::WritePluginUploadPart(_)
                    | Request::InstallPluginUpload(_)
                    | Request::StartPlugin(_)
                    | Request::SaveExecutionSettings(_)
                    | Request::SetExecutionProviderKey(_)
                    | Request::ExportBackup(_)
                    | Request::ReceiveHandoff(_)
                    | Request::WriteHandoffPart(_)
                    | Request::AnswerEnvironmentProposal(_)
                    | Request::SyncEnvironments(_)
            )
            || self.is_secrets() && !matches!(self, Request::ListSecrets)
    }

    /// Whether the request is about the cloud's secrets (`secrets.rs`).
    fn is_secrets(&self) -> bool {
        matches!(
            self,
            Request::ListSecrets
                | Request::SaveSecretSource(_)
                | Request::SetSecretValue(_)
                | Request::RefreshSecret(_)
                | Request::DeleteSecret(_)
                | Request::ClaimSecretRefresh(_)
                | Request::CompleteSecretRefresh(_)
        )
    }

    /// Whether the request runs a plugin's action, which can write the plugin's state. Actions
    /// aren't held, since one may run for hours; a replacement refuses them once it holds writes.
    fn runs_plugin_action(&self) -> bool {
        matches!(
            self,
            Request::PluginRequest(_) | Request::SavePluginSettings(_)
        )
    }

    /// Whether the request changes a conversation.
    fn changes_conversations(&self) -> bool {
        matches!(
            self,
            Request::CreateConversation(_)
                | Request::SubmitMessage(_)
                | Request::SetThinkingPreference(_)
                | Request::SetContextBudget(_)
                | Request::SetModelChoice(_)
                | Request::SetRoutingProfile(_)
                | Request::SteerRun(_)
                | Request::RespondToApproval(_)
                | Request::InterruptRun(_)
                | Request::ArchiveConversation(_)
                | Request::RestoreConversation(_)
                | Request::RebuildWorktree(_)
                | Request::RestoreBackup(_)
                | Request::ExportHandoff(_)
                | Request::AcceptHandoff(_)
                | Request::FinishHandoff(_)
                | Request::AbortHandoff(_)
        )
    }

    /// Whether the request only helps a running or queued turn end, and can't start one: an
    /// answer to its approval or question, or its interrupt. A replacement lets these run while it
    /// waits for turns to end.
    fn ends_turns(&self) -> bool {
        matches!(
            self,
            Request::RespondToApproval(_) | Request::InterruptRun(_)
        )
    }
}

macro_rules! responses {
    ($($variant:ident($value:ty)),* $(,)?) => {
        #[derive(Clone, Debug, Deserialize, Serialize, Type)]
        #[serde(tag = "response", content = "value", rename_all = "snake_case")]
        pub enum Response {
            $($variant($value)),*
        }

        $(impl TryFrom<Response> for $value {
            type Error = CommandError;

            fn try_from(response: Response) -> Result<Self, CommandError> {
                match response {
                    Response::$variant(value) => Ok(value),
                    _ => Err(CommandError {
                        code: "unexpected-response".into(),
                        message: "Prompting Time got an unexpected response.".to_owned(),
                        action: None,
                    }),
                }
            }
        })*
    };
}

responses! {
    Bootstrap(BootstrapSnapshot),
    ConversationPage(ConversationPage),
    ConversationSummary(ConversationSummary),
    ConversationPath(ConversationPath),
    TimelinePage(TimelinePage),
    DiagnosticsPage(DiagnosticsPage),
    EventDetail(EventDetailSnapshot),
    ApprovalPage(ApprovalPage),
    ApprovalDetail(ApprovalDetailSnapshot),
    ApprovalQuestionPage(ApprovalQuestionPage),
    Submission(SubmissionSnapshot),
    Unit(()),
    ArchivedConversationPage(ArchivedConversationPage),
    RestoredConversation(RestoredConversation),
    RestoredWorktree(RestoredWorktree),
    Inspector(InspectorSnapshot),
    ProjectPath(ProjectPathSnapshot),
    RunAuditPage(RunAuditPage),
    RunAuditDetail(RunAuditDetailSnapshot),
    Plugin(PluginSnapshot),
    PluginAccessQuestion(PluginAccessQuestion),
    Plugins(Vec<PluginSnapshot>),
    PluginActionResult(PluginActionResult),
    PluginLog(PluginLog),
    PluginFile(PluginFile),
    ExecutionSettings(ExecutionSettings),
    ExecutionProvider(ExecutionProvider),
    BackupManifest(BackupManifest),
    BackupChunk(BackupChunk),
    Backups(Vec<BackupSummary>),
    Backup(BackupContents),
    RestoreOutcome(RestoreOutcome),
    HandoffManifest(HandoffManifest),
    MissingParts(MissingParts),
    HandoffStatus(HandoffStatus),
    EnvironmentSync(EnvironmentSyncReport),
    PluginUploadParts(PluginUploadParts),
    Secrets(SecretsView),
    SecretClaim(SecretClaim),
    ModelChoices(AgentChoices),
}

/// An install's response: the plugin, or the question it asks first.
impl TryFrom<Response> for PluginInstall {
    type Error = CommandError;

    fn try_from(response: Response) -> Result<Self, CommandError> {
        match response {
            Response::PluginAccessQuestion(question) => Ok(PluginInstall::Asks { question }),
            response => PluginSnapshot::try_from(response).map(|plugin| PluginInstall::Installed {
                plugin: Box::new(plugin),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::parse_conversation_id;
    use prompting_time_core::runtime::MAX_CONCURRENT_ROOT_RUNS;

    fn application_approval_detail(
        approval: prompting_time_core::domain::Approval,
    ) -> CoreApprovalDetail {
        let question_count = approval
            .input
            .as_ref()
            .map_or(0, |input| input.questions.len() as u32);
        prompting_time_core::store::ApprovalDetailRecord {
            id: approval.id,
            status: approval.status,
            response_pending: false,
            agent_path: vec!["Root".to_owned()],
            agent_path_truncated: false,
            operation: approval.operation,
            scope: approval.scope,
            input: approval.input,
            details: approval.details,
            question_count,
            truncated: false,
        }
        .into()
    }

    #[test]
    fn invalid_identifiers_are_rejected_at_the_boundary() {
        let error = parse_conversation_id("not-a-uuid").unwrap_err();

        assert_eq!(error.code, "invalid-request");
        assert_eq!(error.message, "The chat identifier is invalid.");
        assert_eq!(error.action, None);
    }

    #[test]
    fn unified_conversation_controls_require_the_selected_conversation() {
        assert!(
            serde_json::from_value::<SteerRunRequest>(serde_json::json!({
                "runId": "run", "text": "Continue"
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<InterruptRunRequest>(serde_json::json!({
                "runId": "run"
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<SteerRunRequest>(serde_json::json!({
                "conversationId": "selected", "runId": "run", "text": "Continue"
            }))
            .is_ok()
        );
        assert!(
            serde_json::from_value::<InterruptRunRequest>(serde_json::json!({
                "conversationId": "selected", "runId": "run"
            }))
            .is_ok()
        );
    }

    #[tokio::test]
    async fn unified_conversation_summary_exposes_shared_navigation_and_capabilities() {
        use prompting_time_core::{
            app::PromptingTime, router::Router, store::Store, workspace::WorkspaceManager,
        };
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let app = PromptingTime::new(
            store,
            Router::default(),
            WorkspaceManager::new(directory.path()),
            vec![],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let overview = app
            .create_conversation_overview(CoreConversationRequest::projectless(
                "Shared conversation",
            ))
            .await
            .unwrap();
        let id = overview.conversation.id.to_string();
        let json = serde_json::to_value(ConversationSummary::from(overview)).unwrap();
        assert_eq!(json["id"], id);
        assert_eq!(
            json["contextBudget"],
            serde_json::json!({ "kind": "tokens", "tokens": 300000 })
        );
        assert!(
            json.get("runContextBudget")
                .is_some_and(serde_json::Value::is_null)
        );
        assert_eq!(
            json["thinkingPreference"],
            serde_json::json!({ "kind": "auto" })
        );
        assert!(
            json.get("thinkingDecision")
                .is_some_and(serde_json::Value::is_null)
        );
        assert!(
            json.get("thinkingConfiguration")
                .is_some_and(serde_json::Value::is_null)
        );
        assert!(json.get("parentId").is_some_and(serde_json::Value::is_null));
        assert_eq!(json["hasChildren"], false);
        assert!(json.get("summary").is_some_and(serde_json::Value::is_null));
        assert!(json["capabilities"]["canSend"].is_boolean());
        assert!(json["capabilities"]["canInterrupt"].is_boolean());
        assert!(json["capabilities"]["canArchive"].is_boolean());
        assert!(json["capabilities"]["canRoute"].is_boolean());
        assert!(json.get("agents").is_none());
        assert!(json.get("agentsTruncated").is_none());
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn unified_conversation_child_path_keeps_bounded_ancestry_and_omits_native_identity() {
        use prompting_time_core::{
            app::PromptingTime,
            router::Router,
            store::{ProviderEventRecord, Store},
            workspace::WorkspaceManager,
        };
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let app = PromptingTime::new(
            store.clone(),
            Router::default(),
            WorkspaceManager::new(directory.path()),
            vec![],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let conversation = app
            .create_conversation(CoreConversationRequest::projectless("Canonical root"))
            .await
            .unwrap();
        let (run, root) = store
            .create_run(conversation.id, CoreProviderId::Codex)
            .await
            .unwrap();
        store
            .bind_native_session(run.id, "private-native-root")
            .await
            .unwrap();
        store
            .append_run_event(run.id, root.id, ProviderEventRecord::started())
            .await
            .unwrap();
        let mut parent = conversation.id;
        let mut native_parent = "private-native-root".to_owned();
        for index in 0..66 {
            let native_child = format!("private-native-child-{index}");
            store
                .append_run_event(
                    run.id,
                    root.id,
                    ProviderEventRecord::child_agent(
                        format!("spawn-{index}"),
                        &native_parent,
                        vec![native_child.clone()],
                        vec![],
                        "spawn",
                        "running",
                    ),
                )
                .await
                .unwrap();
            let page = app
                .list_child_conversation_overviews(parent, None, 1)
                .await
                .unwrap();
            assert_eq!(page.items.len(), 1);
            let expected_parent = parent;
            parent = page.items[0].conversation.id;
            let child = serde_json::to_value(ConversationPage::from(page)).unwrap();
            assert_eq!(child["items"][0]["parentId"], expected_parent.to_string());
            assert_eq!(
                child["items"][0]["capabilities"],
                serde_json::json!({
                    "canSend": false, "canInterrupt": false, "canArchive": false, "canRoute": false,
                    "canRebuildWorktree": false,
                    "unavailableReason": "This provider exposes recorded child activity, not an independently controllable chat."
                })
            );
            assert!(!child.to_string().contains("private-native"));
            native_parent = native_child;
        }
        let path = ConversationPath::from(app.load_conversation_path(parent).await.unwrap());
        assert!(path.truncated);
        assert_eq!(path.items.len(), 64);
        assert_eq!(path.owner_conversation_id, conversation.id.to_string());
        assert_eq!(path.items.last().unwrap().id, parent.to_string());
        assert!(path.items[0].parent_id.is_some());
        assert_ne!(path.items[0].id, conversation.id.to_string());
        for pair in path.items.windows(2) {
            assert_eq!(pair[1].parent_id.as_deref(), Some(pair[0].id.as_str()));
            assert!(pair[0].has_children);
        }
        assert!(!path.items.last().unwrap().has_children);
        let json = serde_json::to_value(path).unwrap();
        assert_eq!(json["ownerConversationId"], conversation.id.to_string());
        assert!(
            json["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["title"].as_str().unwrap().len() <= 256)
        );
        assert!(!json.to_string().contains("private-native"));
        app.shutdown().await.unwrap();
    }

    #[test]
    fn unified_conversation_control_errors_are_specific_without_echoing_execution_ids() {
        let conversation_id = ConversationId::new();
        let run_id = RunId::new();
        let unsupported =
            CommandError::from(AppError::UnsupportedConversationControl { conversation_id });
        assert_eq!(unsupported.code, "conversation-control-unavailable");
        assert_eq!(
            unsupported.message,
            "This provider exposes recorded child activity, not an independently controllable chat."
        );
        assert_eq!(unsupported.action, None);
        let mismatch = CommandError::from(AppError::RunConversationMismatch {
            conversation_id,
            run_id,
        });
        assert_eq!(mismatch.code, "invalid-request");
        assert_eq!(
            mismatch.message,
            "The run does not belong to the selected chat."
        );
        for error in [unsupported, mismatch] {
            let json = serde_json::to_string(&error).unwrap();
            assert!(!json.contains(&conversation_id.to_string()));
            assert!(!json.contains(&run_id.to_string()));
        }
    }

    #[test]
    fn internal_paths_are_not_exposed_in_command_errors() {
        let error = CommandError::from(AppError::Store(StoreError::CreateParent {
            path: PathBuf::from("sensitive-storage-fixture"),
            source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "private detail"),
        }));
        let encoded = serde_json::to_string(&error).unwrap();

        assert_eq!(error.code, "storage-error");
        assert!(!encoded.contains("sensitive-storage-fixture"));
        assert!(!encoded.contains("private detail"));
    }

    #[test]
    fn not_found_errors_never_echo_internal_provider_identifiers() {
        let error = CommandError::from(AppError::Store(StoreError::NotFound {
            entity: "approval",
            id: "opaque-provider-request-secret".to_owned(),
        }));
        let encoded = serde_json::to_string(&error).unwrap();

        assert_eq!(error.code, "not-found");
        assert!(!encoded.contains("opaque-provider-request-secret"));
    }

    #[test]
    fn bootstrap_distinguishes_availability_and_exposes_adapter_capabilities() {
        let provider = ProviderInstallation::from(&ProviderDiagnostic {
            id: CoreProviderId::Codex,
            installed: true,
            available: true,
            version: Some("fixture".to_owned()),
            diagnostic: None,
            action: None,
            capabilities: [
                CoreProviderCapability::Streaming,
                CoreProviderCapability::Steering,
            ]
            .into(),
        });

        assert!(provider.available);
        assert_eq!(
            provider.capabilities,
            [ProviderCapability::Streaming, ProviderCapability::Steering]
        );
    }

    #[test]
    fn ordinary_timeline_items_have_no_provider_native_fields() {
        let json = serde_json::to_value(TimelineItem {
            operation: None,
            id: "event-1".to_owned(),
            conversation_id: "conversation-1".to_owned(),
            run_id: "run-1".to_owned(),
            agent_id: "agent-1".to_owned(),
            sequence: "1".to_owned(),
            kind: TimelineItemKind::Progress,
            presentation: TimelinePresentation::Normal,
            role: None,
            content: "Working".to_owned(),
            content_bytes: "7".to_owned(),
            truncated: false,
            provider: ProviderId::Codex,
        })
        .unwrap();
        let encoded = json.to_string().to_ascii_lowercase();

        assert!(!encoded.contains("native"));
        assert!(!encoded.contains("payload"));
    }

    #[tokio::test]
    async fn diagnostic_projection_preserves_requested_conversation_and_canonical_ownership() {
        use prompting_time_core::store::{NewConversation, ProviderEventRecord, Store};
        let store = Store::open_in_memory().await.unwrap();
        let mut owners = Vec::new();
        for title in ["selected", "other"] {
            let conversation = store
                .create_conversation(NewConversation::projectless(title))
                .await
                .unwrap();
            let (run, root) = store
                .create_run(conversation.id, CoreProviderId::Codex)
                .await
                .unwrap();
            store
                .append_run_event(run.id, root.id, ProviderEventRecord::started())
                .await
                .unwrap();
            let event = store
                .append_run_event(
                    run.id,
                    root.id,
                    ProviderEventRecord::unrecognized("notification/example"),
                )
                .await
                .unwrap();
            owners.push((conversation.id, run.id, root.id, event.id));
        }
        let (conversation_id, run_id, agent_id, event_id) = owners[0];
        let request: LoadTimelineRequest = serde_json::from_value(serde_json::json!({
            "conversationId": conversation_id.to_string(), "cursor": null, "limit": 30,
        }))
        .unwrap();
        let parsed_id = parse_conversation_id(&request.conversation_id).unwrap();
        let page: DiagnosticsPage = store
            .load_diagnostics(parsed_id, request.cursor, request.limit)
            .await
            .unwrap()
            .into();
        assert_eq!(page.items.len(), 1);
        let item = &page.items[0];
        assert_eq!(item.conversation_id, conversation_id.to_string());
        assert_eq!(item.run_id, run_id.to_string());
        assert_eq!(item.agent_id, agent_id.to_string());
        assert_eq!(item.id, event_id.to_string());
        assert_eq!(item.presentation, TimelinePresentation::Telemetry);
        let encoded = serde_json::to_value(page).unwrap();
        assert_eq!(encoded["items"][0]["presentation"], "telemetry");
        assert!(encoded.get("approvals").is_none());
        assert!(encoded.get("workspace").is_none());
        assert!(!encoded.to_string().contains("payload"));
        assert!(!encoded.to_string().contains("native"));
    }

    #[test]
    fn approval_boundary_replaces_provider_question_ids_with_canonical_ordinals() {
        let mut approval = prompting_time_core::domain::Approval::new(
            RunId::new(),
            prompting_time_core::domain::AgentId::new(),
            CoreProviderId::Codex,
            "provider-native-request-secret",
            "questions",
            "user",
        );
        approval.input = Some(prompting_time_core::domain::UserInputRequest {
            questions: vec![prompting_time_core::domain::UserInputQuestion {
                id: "provider-native-question-secret".to_owned(),
                header: "Choice".to_owned(),
                question: "Choose".to_owned(),
                options: None,
                is_other: false,
                is_secret: false,
            }],
            auto_resolution_ms: None,
        });

        let detail = ApprovalDetailSnapshot::from_core(application_approval_detail(approval));
        let detail_json = serde_json::to_string(&detail).unwrap();

        assert!(!detail_json.contains("provider-native"));
        assert_eq!(
            detail.input.unwrap().questions[0].id,
            "question-1".to_owned()
        );
    }

    #[test]
    fn reasonless_codex_approval_snapshot_is_actionable_without_native_ids() {
        let snapshot = ApprovalSnapshot::from(prompting_time_core::store::ApprovalSummary {
            id: ApprovalId::new(),
            run_id: RunId::new(),
            agent_id: prompting_time_core::domain::AgentId::new(),
            provider: CoreProviderId::Codex,
            operation: "command execution".to_owned(),
            scope: "command execution".to_owned(),
            status: prompting_time_core::domain::ApprovalStatus::Pending,
            response_pending: false,
            agent_path: vec!["orchestrator".to_owned()],
            agent_path_truncated: false,
        });
        let encoded = serde_json::to_string(&snapshot).unwrap();

        assert_eq!(snapshot.status, ApprovalStatus::Pending);
        assert_eq!(snapshot.scope, "command execution");
        assert!(!encoded.contains("provider-native-item-secret"));
        assert!(!encoded.to_ascii_lowercase().contains("native"));
    }

    #[test]
    fn provider_run_audit_boundary_exposes_only_app_owned_ids_and_bounded_content() {
        let snapshot = RunAuditDetailSnapshot {
            thinking_decision: prompting_time_core::thinking::ThinkingDecision::provider_default()
                .into(),
            thinking_configuration: None,
            id: RunId::new().to_string(),
            provider: ProviderId::Claude,
            status: RunStatus::Completed,
            routing: None,
            reason: Some(RoutingReason::ManualOverride),
            routing_truncated: false,
            handoff: Some("bounded canonical handoff".to_owned()),
            handoff_truncated: false,
        };
        let encoded = serde_json::to_string(&snapshot).unwrap();

        assert!(encoded.contains("bounded canonical handoff"));
        assert!(!encoded.to_ascii_lowercase().contains("native"));
        assert!(!encoded.contains("sessionId"));
        assert!(!encoded.contains("providerRequestId"));
    }

    #[test]
    fn oversized_approval_detail_returns_an_explicit_bounded_truncation() {
        let mut approval = prompting_time_core::domain::Approval::new(
            RunId::new(),
            prompting_time_core::domain::AgentId::new(),
            CoreProviderId::Codex,
            "opaque-request",
            "questions",
            "user",
        );
        approval.input = Some(prompting_time_core::domain::UserInputRequest {
            questions: vec![prompting_time_core::domain::UserInputQuestion {
                id: "opaque-question".to_owned(),
                header: "Large".to_owned(),
                question: "🦀".repeat(100_000),
                options: None,
                is_other: false,
                is_secret: false,
            }],
            auto_resolution_ms: None,
        });

        let detail = ApprovalDetailSnapshot::from_core(application_approval_detail(approval));
        let encoded = serde_json::to_vec(&detail).unwrap();

        assert!(detail.truncated);
        assert!(encoded.len() <= 256 * 1024);
        assert!(detail.input.is_none());
    }

    #[test]
    fn context_budget_requests_round_trip_all_choices_and_legacy_omission() {
        let legacy: SubmitMessageRequest = serde_json::from_value(serde_json::json!({
            "conversationId": "fixture", "text": "hello", "providerOverride": null, "commandId": "command"
        })).unwrap();
        assert!(legacy.context_budget.is_none());
        for preference in [
            serde_json::json!({"kind": "providerDefault"}),
            serde_json::json!({"kind": "tokens", "tokens": 200000}),
            serde_json::json!({"kind": "tokens", "tokens": 300000}),
            serde_json::json!({"kind": "tokens", "tokens": 400000}),
            serde_json::json!({"kind": "tokens", "tokens": 500000}),
        ] {
            let request: SetContextBudgetRequest = serde_json::from_value(serde_json::json!({
                "conversationId": "fixture", "preference": preference
            }))
            .unwrap();
            let core: prompting_time_core::context_budget::ContextBudget =
                request.preference.into();
            assert_eq!(
                serde_json::to_value(ContextBudget::from(core)).unwrap(),
                preference
            );
            let submission: SubmitMessageRequest = serde_json::from_value(serde_json::json!({
                "conversationId": "fixture", "text": "hello", "providerOverride": null,
                "commandId": "command", "contextBudget": preference
            }))
            .unwrap();
            assert_eq!(
                serde_json::to_value(submission.context_budget.unwrap()).unwrap(),
                preference
            );
        }
    }

    #[test]
    fn timeline_page_preserves_unpaged_compaction_owner() {
        let run_id = RunId::new();
        let agent_id = prompting_time_core::domain::AgentId::new();
        let snapshot = CoreTimelineSnapshot {
            events: Page {
                items: vec![],
                next_cursor: None,
            },
            approvals: prompting_time_core::store::ApprovalPage {
                items: vec![],
                truncated: false,
                next_cursor: None,
            },
            active_compaction: Some(
                prompting_time_core::context_compaction::CompactionActivity {
                    run_id,
                    agent_id,
                    provider: CoreProviderId::Claude,
                },
            ),
        };
        let json = serde_json::to_value(TimelinePage::from(snapshot.clone())).unwrap();
        assert_eq!(
            json["activeCompaction"],
            serde_json::json!({
                "runId": run_id.to_string(), "agentId": agent_id.to_string(), "provider": "claude"
            })
        );
        let json = serde_json::to_value(TimelinePage::from(CoreTimelineSnapshot {
            active_compaction: None,
            ..snapshot
        }))
        .unwrap();
        assert!(
            json.get("activeCompaction")
                .is_some_and(serde_json::Value::is_null)
        );
    }

    #[test]
    fn thinking_requests_preserve_manual_levels_and_legacy_omission() {
        let legacy: SubmitMessageRequest = serde_json::from_value(serde_json::json!({
            "conversationId": "fixture", "text": "hello", "providerOverride": null, "commandId": "command"
        })).unwrap();
        assert!(legacy.thinking.is_none());
        for preference in [
            serde_json::json!({"kind": "auto"}),
            serde_json::json!({"kind": "providerDefault"}),
            serde_json::json!({"kind": "manual", "level": "xhigh"}),
        ] {
            let request: SetThinkingPreferenceRequest = serde_json::from_value(serde_json::json!({
                "conversationId": "fixture", "preference": preference
            }))
            .unwrap();
            let core: prompting_time_core::thinking::ThinkingPreference = request.preference.into();
            assert_eq!(
                serde_json::to_value(ThinkingPreference::from(core)).unwrap(),
                preference
            );
        }
        let decision = prompting_time_core::thinking::ThinkingDecision::resolve(
            prompting_time_core::thinking::ThinkingPreference::Manual {
                level: "high".into(),
            },
            "fixture",
        )
        .unwrap();
        let json = serde_json::to_value(ThinkingDecision::from(decision.clone())).unwrap();
        assert_eq!(json["requestedEffort"], "high");
        assert_eq!(json["reason"], decision.reason);
        let configuration = prompting_time_core::thinking::ThinkingConfiguration {
            model: "fixture-model".into(),
            supported_efforts: vec!["high".into()],
            configured_effort: None,
        };
        assert_eq!(
            serde_json::to_value(ThinkingConfiguration::from(configuration)).unwrap(),
            serde_json::json!({
                "model": "fixture-model", "supportedEfforts": ["high"], "configuredEffort": null
            })
        );
    }

    #[test]
    fn unavailable_execution_names_the_variable_at_fault() {
        for variable in ["HOME", "EEVEE_CONFIG", "EEVEE_PROVIDERS_HOME"] {
            let error = CommandError::from(StateError::ExecutionUnavailable { variable });
            assert_eq!(error.code, "execution-unavailable");
            assert_eq!(
                error.message,
                format!(
                    "Prompting Time can't find eevee's config: {variable} isn't an absolute path."
                )
            );
        }
    }

    #[test]
    fn execution_errors_read_as_sentences_and_a_key_request_hides_its_key() {
        let error = CommandError::from(ExecutionError::NoAnswer {
            provider: "Fake Cloud".to_owned(),
            step: "check",
            limit: prompting_time_core::execution::CHECK_LIMIT,
        });
        assert_eq!(error.code, "execution-no-answer");
        assert_eq!(
            error.message,
            "Fake Cloud didn't answer check within 60 seconds."
        );
        let error = CommandError::from(ExecutionError::Failed {
            provider: "Fake Cloud".to_owned(),
            command: "set-key",
            reason: "the key ••• was refused".to_owned(),
        });
        assert_eq!(error.code, "execution-provider-failed");
        assert_eq!(
            error.message,
            "Fake Cloud's set-key failed: the key ••• was refused."
        );
        let error = CommandError::from(ExecutionError::NeedsSignIn {
            provider: "Fake Cloud".to_owned(),
            reason: "run fake login".to_owned(),
        });
        assert_eq!(error.code, "execution-needs-sign-in");
        assert_eq!(error.message, "Fake Cloud needs sign-in: run fake login.");
        assert_eq!(
            error.action.as_deref(),
            Some("Sign in to the provider, then Check again.")
        );

        let request: SetExecutionProviderKeyRequest = serde_json::from_value(serde_json::json!({
            "provider": "fake", "key": "secret-789"
        }))
        .unwrap();
        assert_eq!(request.key, "secret-789");
        assert!(!format!("{request:?}").contains("secret-789"));

        let change: SaveExecutionSettingsRequest = serde_json::from_value(serde_json::json!({
            "changes": [
                { "kind": "default", "provider": null },
                { "kind": "job", "section": "golem", "job": "draft_calls", "provider": "fake" },
                { "kind": "productDefault", "section": "golem", "provider": "local" },
                { "kind": "setting", "section": "golem", "key": "tools_image", "value": "registry.example/t:1" },
            ]
        }))
        .unwrap();
        assert_eq!(
            CoreExecutionSettingsChange::from(change).changes,
            [
                CoreSettingChange::Default(None),
                CoreSettingChange::Job {
                    section: "golem".to_owned(),
                    job: "draft_calls".to_owned(),
                    provider: Some("fake".to_owned()),
                },
                CoreSettingChange::ProductDefault {
                    section: "golem".to_owned(),
                    provider: Some("local".to_owned()),
                },
                CoreSettingChange::Setting {
                    section: "golem".to_owned(),
                    key: "tools_image".to_owned(),
                    value: Some("registry.example/t:1".to_owned()),
                },
            ]
        );
    }

    #[test]
    fn operation_dto_preserves_empty_output_and_excludes_private_identity() {
        use prompting_time_core::tool_operation::{
            ToolOperation, ToolOperationDetail, ToolOperationStatus,
        };
        let mut operation = ToolOperation::new("Run fixture", ToolOperationStatus::Succeeded);
        operation.output = Some(String::new());
        operation.context = Some("invented workspace".into());
        let summary = ToolOperationSummary::from(operation.summary(2));
        let detail = ToolOperationDetailSnapshot::from(ToolOperationDetail {
            operation,
            revision: 2,
        });
        let summary_json = serde_json::to_value(summary).unwrap();
        let detail_json = serde_json::to_value(detail).unwrap();
        assert_eq!(summary_json["hasDetails"], true);
        assert_eq!(summary_json["detailRevision"], "2");
        assert!(summary_json.get("output").is_none());
        assert_eq!(detail_json["output"], "");
        assert!(detail_json["error"].is_null());
        assert_eq!(detail_json["truncated"], false);
        for json in [summary_json, detail_json] {
            let encoded = json.to_string();
            assert!(!encoded.contains("native"));
            assert!(!encoded.contains("session"));
        }
    }

    #[test]
    fn a_request_names_its_command_and_carries_its_fields() {
        let request = Request::LoadTimeline(LoadTimelineRequest {
            conversation_id: "conversation".to_owned(),
            cursor: None,
            limit: 30,
        });
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "command": "load_timeline",
                "request": { "conversationId": "conversation", "cursor": null, "limit": 30 }
            })
        );
        assert_eq!(serde_json::from_value::<Request>(json).unwrap(), request);
    }
}
