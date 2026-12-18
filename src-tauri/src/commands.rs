use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use prompting_time_core::app::{
    AppError, ApprovalDetail as CoreApprovalDetail, ConversationOverview,
    ConversationRequest as CoreConversationRequest, ConversationWorkspace,
    InspectorSnapshot as CoreInspectorSnapshot, RestoredWorktree as CoreRestoredWorktree,
    SubmitRequest as CoreSubmitRequest, TimelineSnapshot as CoreTimelineSnapshot,
};
use prompting_time_core::domain::{
    ApprovalId, ApprovalRequestDetails as CoreApprovalRequestDetails,
    ApprovalStatus as CoreApprovalStatus, ConversationId, FileChangeKind as CoreFileChangeKind,
    MessageRole as CoreMessageRole, RequestedFileSystemAccess as CoreFileSystemAccess,
    RequestedFileSystemPath as CoreFileSystemPath, RequestedSpecialPath as CoreSpecialPath,
    RollupStatus as CoreRollupStatus, RunId, RunStatus as CoreRunStatus, TimelineEventId,
    TimelineEventKind as CoreTimelineEventKind,
};
use prompting_time_core::execution::{
    ExecutionError, ExecutionProduct, ExecutionSettings as CoreExecutionSettings,
    ExecutionSettingsChange as CoreExecutionSettingsChange, ProviderEntry as CoreProviderEntry,
    SettingChange as CoreSettingChange,
};
use prompting_time_core::handoff::HandoffError;
use prompting_time_core::plugins::{
    ACTION_OUTPUT_LIMIT, ActionOutput as CoreActionOutput, ActionRequest as CoreActionRequest,
    PluginError, PluginLog as CorePluginLog, PluginProcess as CorePluginProcess,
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
use tauri::State;
use tauri::ipc::Channel;
use uuid::Uuid;

use crate::menu_bar::MenuBar;
use crate::state::{AppState, ProviderDiagnostic as StateProviderDiagnostic, StateError};

mod conversions;
mod dto;

pub use dto::*;

pub const APP_EVENT_NAME: &str = "prompting-time://app-event";

#[tauri::command]
#[specta::specta]
pub async fn bootstrap(state: State<'_, Arc<AppState>>) -> Result<BootstrapSnapshot, CommandError> {
    Ok(BootstrapSnapshot {
        providers: state.providers().iter().map(Into::into).collect(),
        startup_diagnostic: state.startup_diagnostic().map(|diagnostic| CommandError {
            code: diagnostic.code,
            message: diagnostic.message.clone(),
            action: diagnostic.action.clone(),
        }),
    })
}

#[tauri::command]
#[specta::specta]
pub async fn list_conversations(
    state: State<'_, Arc<AppState>>,
    request: ListConversationsRequest,
) -> Result<ConversationPage, CommandError> {
    let page = state
        .service()?
        .list_conversation_overviews(request.cursor, request.limit)
        .await?;
    Ok(page.into())
}

#[tauri::command]
#[specta::specta]
pub async fn list_child_conversations(
    state: State<'_, Arc<AppState>>,
    request: ListChildConversationsRequest,
) -> Result<ConversationPage, CommandError> {
    Ok(state
        .service()?
        .list_child_conversation_overviews(
            parse_conversation_id(&request.parent_id)?,
            request.cursor,
            request.limit,
        )
        .await?
        .into())
}

#[tauri::command]
#[specta::specta]
pub async fn load_conversation(
    state: State<'_, Arc<AppState>>,
    request: LoadConversationRequest,
) -> Result<ConversationSummary, CommandError> {
    Ok(state
        .service()?
        .load_conversation_overview(parse_conversation_id(&request.conversation_id)?)
        .await?
        .into())
}

#[tauri::command]
#[specta::specta]
pub async fn load_conversation_path(
    state: State<'_, Arc<AppState>>,
    request: LoadConversationRequest,
) -> Result<ConversationPath, CommandError> {
    Ok(state
        .service()?
        .load_conversation_path(parse_conversation_id(&request.conversation_id)?)
        .await?
        .into())
}

#[tauri::command]
#[specta::specta]
pub async fn load_timeline(
    state: State<'_, Arc<AppState>>,
    request: LoadTimelineRequest,
) -> Result<TimelinePage, CommandError> {
    let conversation_id = parse_conversation_id(&request.conversation_id)?;
    let page = state
        .service()?
        .load_timeline_snapshot(conversation_id, request.cursor, request.limit)
        .await?;
    Ok(page.into())
}

#[tauri::command]
#[specta::specta]
pub async fn load_diagnostics(
    state: State<'_, Arc<AppState>>,
    request: LoadTimelineRequest,
) -> Result<DiagnosticsPage, CommandError> {
    let conversation_id = parse_conversation_id(&request.conversation_id)?;
    Ok(state
        .service()?
        .load_diagnostics(conversation_id, request.cursor, request.limit)
        .await?
        .into())
}

#[tauri::command]
#[specta::specta]
pub async fn load_event_detail(
    state: State<'_, Arc<AppState>>,
    request: LoadEventDetailRequest,
) -> Result<EventDetailSnapshot, CommandError> {
    Ok(state
        .service()?
        .load_event_detail(parse_timeline_event_id(&request.event_id)?)
        .await?
        .into())
}

#[tauri::command]
#[specta::specta]
pub async fn load_approvals(
    state: State<'_, Arc<AppState>>,
    request: LoadApprovalsRequest,
) -> Result<ApprovalPage, CommandError> {
    Ok(state
        .service()?
        .load_approvals(
            parse_conversation_id(&request.conversation_id)?,
            request.cursor,
            matches!(request.kind, ApprovalListKind::Pending),
            request.limit,
        )
        .await?
        .into())
}

#[tauri::command]
#[specta::specta]
pub async fn load_approval_detail(
    state: State<'_, Arc<AppState>>,
    request: LoadApprovalDetailRequest,
) -> Result<ApprovalDetailSnapshot, CommandError> {
    Ok(ApprovalDetailSnapshot::from_core(
        state
            .service()?
            .load_approval_detail(parse_approval_id(&request.approval_id)?)
            .await?,
    ))
}

#[tauri::command]
#[specta::specta]
pub async fn load_approval_questions(
    state: State<'_, Arc<AppState>>,
    request: LoadApprovalQuestionsRequest,
) -> Result<ApprovalQuestionPage, CommandError> {
    Ok(state
        .service()?
        .load_approval_questions(
            parse_approval_id(&request.approval_id)?,
            request.cursor,
            request.limit,
        )
        .await?
        .into())
}

#[tauri::command]
#[specta::specta]
pub async fn create_conversation(
    state: State<'_, Arc<AppState>>,
    request: CreateConversationRequest,
) -> Result<ConversationSummary, CommandError> {
    let conversation = state
        .service()?
        .create_conversation_overview(request.into())
        .await?;
    Ok(conversation.into())
}

#[tauri::command]
#[specta::specta]
pub async fn submit_message(
    state: State<'_, Arc<AppState>>,
    request: SubmitMessageRequest,
) -> Result<SubmissionSnapshot, CommandError> {
    let conversation_id = parse_conversation_id(&request.conversation_id)?;
    let submission = state
        .service()?
        .submit(CoreSubmitRequest {
            context_budget: request.context_budget.map(Into::into),
            thinking: request.thinking.map(Into::into),
            command_id: request.command_id,
            conversation_id,
            content: request.text,
            provider_override: request.provider_override.map(Into::into),
        })
        .await?;
    let snapshot = SubmissionSnapshot {
        thinking_decision: submission.thinking_decision.into(),
        run_id: submission.handle.run_id().to_string(),
        status: submission.handle.status().into(),
        provider: submission.decision.provider.into(),
        duplicate: submission.duplicate,
        routing_explanation: submission.decision.explanation,
    };
    Ok(snapshot)
}

#[tauri::command]
#[specta::specta]
pub async fn set_thinking_preference(
    state: State<'_, Arc<AppState>>,
    request: SetThinkingPreferenceRequest,
) -> Result<(), CommandError> {
    state
        .service()?
        .set_thinking_preference(
            parse_conversation_id(&request.conversation_id)?,
            request.preference.into(),
        )
        .await?;
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn set_context_budget(
    state: State<'_, Arc<AppState>>,
    request: SetContextBudgetRequest,
) -> Result<(), CommandError> {
    state
        .service()?
        .set_context_budget(
            parse_conversation_id(&request.conversation_id)?,
            request.preference.into(),
        )
        .await?;
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn steer_run(
    state: State<'_, Arc<AppState>>,
    request: SteerRunRequest,
) -> Result<(), CommandError> {
    state
        .service()?
        .steer_conversation(
            parse_conversation_id(&request.conversation_id)?,
            parse_run_id(&request.run_id)?,
            &request.text,
        )
        .await?;
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn respond_to_approval(
    state: State<'_, Arc<AppState>>,
    request: RespondToApprovalRequest,
) -> Result<(), CommandError> {
    state
        .service()?
        .respond_to_approval_id(
            parse_approval_id(&request.approval_id)?,
            request.response.into(),
        )
        .await?;
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn interrupt_run(
    state: State<'_, Arc<AppState>>,
    request: InterruptRunRequest,
) -> Result<(), CommandError> {
    state
        .service()?
        .interrupt_conversation(
            parse_conversation_id(&request.conversation_id)?,
            parse_run_id(&request.run_id)?,
        )
        .await?;
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn archive_conversation(
    state: State<'_, Arc<AppState>>,
    request: ArchiveConversationRequest,
) -> Result<(), CommandError> {
    state
        .service()?
        .archive(parse_conversation_id(&request.conversation_id)?)
        .await?;
    Ok(())
}

/// Archived chats, most recently archived first, for the sidebar's Archived list.
#[tauri::command]
#[specta::specta]
pub async fn list_archived_conversations(
    state: State<'_, Arc<AppState>>,
    request: ListConversationsRequest,
) -> Result<ArchivedConversationPage, CommandError> {
    Ok(state
        .service()?
        .list_archived_conversations(request.cursor, request.limit)
        .await?
        .into())
}

/// Puts an archived chat back in the sidebar, rebuilding its worktree if it was removed meanwhile,
/// and says what happened to the worktree.
#[tauri::command]
#[specta::specta]
pub async fn restore_conversation(
    state: State<'_, Arc<AppState>>,
    request: RestoreConversationRequest,
) -> Result<RestoredConversation, CommandError> {
    let worktree = state
        .service()?
        .restore(parse_conversation_id(&request.conversation_id)?)
        .await?;
    Ok(RestoredConversation {
        worktree: worktree.into(),
    })
}

/// Tries again to rebuild the worktree of a restored chat that is read-only because its rebuild
/// failed, and says what happened.
#[tauri::command]
#[specta::specta]
pub async fn rebuild_worktree(
    state: State<'_, Arc<AppState>>,
    request: RebuildWorktreeRequest,
) -> Result<RestoredWorktree, CommandError> {
    Ok(state
        .service()?
        .rebuild_worktree(parse_conversation_id(&request.conversation_id)?)
        .await?
        .into())
}

#[tauri::command]
#[specta::specta]
pub async fn inspect_workspace(
    state: State<'_, Arc<AppState>>,
    request: InspectWorkspaceRequest,
) -> Result<InspectorSnapshot, CommandError> {
    let snapshot = state
        .service()?
        .inspect_conversation(parse_conversation_id(&request.conversation_id)?)
        .await?;
    Ok(snapshot.into())
}

#[tauri::command]
#[specta::specta]
pub async fn inspect_project(
    state: State<'_, Arc<AppState>>,
    request: InspectProjectRequest,
) -> Result<ProjectPathSnapshot, CommandError> {
    let is_git = state
        .service()?
        .is_git_project(std::path::Path::new(&request.path))
        .await?;
    Ok(ProjectPathSnapshot { is_git })
}

#[tauri::command]
#[specta::specta]
pub async fn list_run_audits(
    state: State<'_, Arc<AppState>>,
    request: ListRunAuditsRequest,
) -> Result<RunAuditPage, CommandError> {
    Ok(state
        .service()?
        .load_run_audits(
            parse_conversation_id(&request.conversation_id)?,
            request.cursor,
            request.limit,
        )
        .await?
        .into())
}

#[tauri::command]
#[specta::specta]
pub async fn load_run_audit(
    state: State<'_, Arc<AppState>>,
    request: LoadRunAuditRequest,
) -> Result<RunAuditDetailSnapshot, CommandError> {
    Ok(state
        .service()?
        .load_run_audit(
            parse_conversation_id(&request.conversation_id)?,
            parse_run_id(&request.run_id)?,
        )
        .await?
        .into())
}

/// Installs a plugin in place of any plugin of the same name and starts it as Prompting Time does
/// when it opens. Nothing changes when the download, checksum, archive, or manifest fails.
#[tauri::command]
#[specta::specta]
pub async fn install_plugin(
    state: State<'_, Arc<AppState>>,
    request: InstallPluginRequest,
) -> Result<PluginSnapshot, CommandError> {
    Ok(state
        .plugins()?
        .install(request.source.into())
        .await?
        .into())
}

#[tauri::command]
#[specta::specta]
pub async fn list_plugins(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<PluginSnapshot>, CommandError> {
    Ok(state
        .plugins()?
        .list()
        .await
        .into_iter()
        .map(Into::into)
        .collect())
}

/// Runs one of a plugin's actions to its end. A failure the plugin reports, such as a refused
/// submit, comes back as its exit code and stderr rather than as an error. Each new line the action
/// writes to its progress file, such as "Committing fix 2 of 4", goes to `progress` while it runs,
/// so only the caller that started this run sees it.
#[tauri::command]
#[specta::specta]
pub async fn plugin_request(
    state: State<'_, Arc<AppState>>,
    request: PluginActionRequest,
    progress: Channel<String>,
) -> Result<PluginActionResult, CommandError> {
    let report = |line| {
        // A window that went away no longer needs the step.
        let _ = progress.send(line);
    };
    Ok(state
        .plugins()?
        .run_action_with_progress(request.into(), &report)
        .await?
        .into())
}

/// Opens an image or PDF in the plugin's state folder in the Mac's default app for it, such as
/// Preview, when the manifest's `page.open_files` names a folder holding it; else refuses why.
#[tauri::command]
#[specta::specta]
pub async fn open_plugin_file(
    state: State<'_, Arc<AppState>>,
    request: OpenPluginFileRequest,
) -> Result<(), CommandError> {
    let file = state
        .plugins()?
        .file_to_open(&request.plugin, &request.path)?;
    tauri_plugin_opener::open_path(&file, None::<&str>).map_err(|error| CommandError {
        code: "open-failed",
        message: format!("macOS could not open {}: {error}", file.display()),
        action: None,
    })
}

/// Saves settings through the plugin, which checks them; a refusal comes back as its exit code
/// and stderr.
#[tauri::command]
#[specta::specta]
pub async fn save_plugin_settings(
    state: State<'_, Arc<AppState>>,
    request: SavePluginSettingsRequest,
) -> Result<PluginActionResult, CommandError> {
    Ok(state
        .plugins()?
        .save_settings(&request.plugin, &request.values)
        .await?
        .into())
}

/// Stops the start command Prompting Time started for a plugin, which ends a review in progress;
/// it stays stopped until start_plugin or the next time Prompting Time opens. A copy started
/// elsewhere is refused.
#[tauri::command]
#[specta::specta]
pub async fn stop_plugin(
    state: State<'_, Arc<AppState>>,
    request: PluginNameRequest,
) -> Result<PluginSnapshot, CommandError> {
    Ok(state.plugins()?.stop(&request.plugin).await?.into())
}

/// Starts a stopped or exited plugin as Prompting Time does when it opens: not while a needed
/// program is missing or a copy holds its run lock, which the snapshot shows.
#[tauri::command]
#[specta::specta]
pub async fn start_plugin(
    state: State<'_, Arc<AppState>>,
    request: PluginNameRequest,
) -> Result<PluginSnapshot, CommandError> {
    Ok(state.plugins()?.start(&request.plugin).await?.into())
}

/// The end of what a plugin's start command printed since Prompting Time last started it.
#[tauri::command]
#[specta::specta]
pub async fn read_plugin_log(
    state: State<'_, Arc<AppState>>,
    request: PluginNameRequest,
) -> Result<PluginLog, CommandError> {
    Ok(state.plugins()?.read_log(&request.plugin)?.into())
}

/// The products whose jobs the Settings screen lists: Prompting Time's own, then each installed
/// plugin whose manifest declares an `execution` block. Without plugins, only Prompting Time's.
async fn execution_products(state: &AppState) -> Vec<ExecutionProduct> {
    let manifests = match state.plugins() {
        Ok(plugins) => plugins
            .list()
            .await
            .into_iter()
            .map(|plugin| plugin.manifest)
            .collect(),
        Err(_) => Vec::new(),
    };
    prompting_time_core::execution::products(&manifests)
}

/// Where agent work runs, as eevee's config and providers folder say now.
#[tauri::command]
#[specta::specta]
pub async fn load_execution_settings(
    state: State<'_, Arc<AppState>>,
) -> Result<ExecutionSettings, CommandError> {
    let products = execution_products(&state).await;
    Ok(state.execution()?.load_settings(&products)?.into())
}

/// Makes every change or none, keeping the config's comments and the keys the screen doesn't
/// know, and returns the settings as saved.
#[tauri::command]
#[specta::specta]
pub async fn save_execution_settings(
    state: State<'_, Arc<AppState>>,
    request: SaveExecutionSettingsRequest,
) -> Result<ExecutionSettings, CommandError> {
    let products = execution_products(&state).await;
    Ok(state
        .execution()?
        .save_settings(&products, &request.into())
        .await?
        .into())
}

/// Installs a provider in place of any of the same name and names its command in the config.
/// Nothing changes when the download, checksum, archive, or manifest fails.
#[tauri::command]
#[specta::specta]
pub async fn install_execution_provider(
    state: State<'_, Arc<AppState>>,
    request: InstallExecutionProviderRequest,
) -> Result<ExecutionProvider, CommandError> {
    Ok(state
        .execution()?
        .install_provider(request.source.into())
        .await?
        .into())
}

/// Runs the provider's `check`; its reason comes back as the error when it fails, and a provider
/// that doesn't answer within 60 seconds, eevee's limit for `check`, is stopped.
#[tauri::command]
#[specta::specta]
pub async fn check_execution_provider(
    state: State<'_, Arc<AppState>>,
    request: ExecutionProviderRequest,
) -> Result<(), CommandError> {
    Ok(state.execution()?.check_provider(&request.provider).await?)
}

/// Sends the key once, on its stdin, to the `set-key` of the program jobs on the provider run.
/// Prompting Time keeps no copy.
#[tauri::command]
#[specta::specta]
pub async fn set_execution_provider_key(
    state: State<'_, Arc<AppState>>,
    request: SetExecutionProviderKeyRequest,
) -> Result<(), CommandError> {
    Ok(state
        .execution()?
        .set_provider_key(&request.provider, &request.key)
        .await?)
}

/// Shows the background agents' status in the menu bar extra as the window's sidebar shows it, or
/// removes the extra when the request says not to show it.
#[tauri::command]
#[specta::specta]
pub fn update_menu_bar(
    app: tauri::AppHandle,
    menu_bar: State<'_, MenuBar>,
    request: UpdateMenuBarRequest,
) -> Result<(), CommandError> {
    menu_bar.update(&app, request).map_err(|_| CommandError {
        code: "menu-bar-failed",
        message: "Prompting Time could not update its menu bar icon.".to_owned(),
        action: None,
    })
}

pub fn binding_builder() -> tauri_specta::Builder<tauri::Wry> {
    tauri_specta::Builder::<tauri::Wry>::new()
        .commands(tauri_specta::collect_commands![
            bootstrap,
            list_conversations,
            list_child_conversations,
            load_conversation,
            load_conversation_path,
            load_timeline,
            load_diagnostics,
            load_event_detail,
            load_approvals,
            load_approval_detail,
            load_approval_questions,
            create_conversation,
            submit_message,
            set_thinking_preference,
            set_context_budget,
            steer_run,
            respond_to_approval,
            interrupt_run,
            archive_conversation,
            list_archived_conversations,
            restore_conversation,
            rebuild_worktree,
            inspect_workspace,
            inspect_project,
            list_run_audits,
            load_run_audit,
            install_plugin,
            list_plugins,
            plugin_request,
            open_plugin_file,
            save_plugin_settings,
            stop_plugin,
            start_plugin,
            read_plugin_log,
            load_execution_settings,
            save_execution_settings,
            install_execution_provider,
            check_execution_provider,
            set_execution_provider_key,
            update_menu_bar,
        ])
        .typ::<AppEvent>()
        .typ::<MenuBarCommand>()
        .constant("PLUGIN_ACTION_OUTPUT_LIMIT", ACTION_OUTPUT_LIMIT)
}

#[derive(Debug, thiserror::Error)]
pub enum BindingExportError {
    #[error("TypeScript binding generation failed")]
    Generate(#[from] specta_typescript::Error),
    #[error("TypeScript binding output could not be normalized")]
    Io(#[from] std::io::Error),
}

pub fn export_typescript(path: &Path) -> Result<(), BindingExportError> {
    binding_builder().export(
        specta_typescript::Typescript::default()
            .header("/* eslint-disable @typescript-eslint/no-explicit-any */"),
        path,
    )?;
    let generated = std::fs::read_to_string(path)?;
    std::fs::write(path, format!("{}\n", generated.trim_end()))?;
    Ok(())
}

fn parse_conversation_id(value: &str) -> Result<ConversationId, CommandError> {
    parse_uuid(value, "conversation").map(Into::into)
}

fn parse_run_id(value: &str) -> Result<RunId, CommandError> {
    parse_uuid(value, "run").map(Into::into)
}

fn parse_approval_id(value: &str) -> Result<ApprovalId, CommandError> {
    parse_uuid(value, "approval").map(Into::into)
}

fn parse_timeline_event_id(value: &str) -> Result<TimelineEventId, CommandError> {
    parse_uuid(value, "timeline event").map(Into::into)
}

fn parse_uuid(value: &str, entity: &str) -> Result<Uuid, CommandError> {
    Uuid::parse_str(value).map_err(|_| CommandError {
        code: "invalid-request",
        message: format!("The {entity} identifier is invalid."),
        action: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(error.message, "The conversation identifier is invalid.");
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

    #[test]
    fn unified_conversation_bindings_have_no_parallel_agent_navigation_surface() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("types.ts");
        export_typescript(&path).unwrap();
        let generated = std::fs::read_to_string(path).unwrap();
        for removed in [
            "loadAgentTree",
            "AgentSnapshot",
            "AgentTreePage",
            "AgentTreeItem",
            "LoadAgentTreeRequest",
            "agentsTruncated",
            "export type AgentStatus",
        ] {
            assert!(
                !generated.contains(removed),
                "obsolete product surface {removed}"
            );
        }
        assert!(generated.contains("listChildConversations"));
        assert!(generated.contains("loadConversationPath"));
        assert!(generated.contains("setContextBudget"));
        assert!(generated.contains("export type ContextBudget"));
        assert!(generated.contains("activeCompaction: CompactionActivity | null"));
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
            "The run does not belong to the selected conversation."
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
        let provider = ProviderInstallation::from(&StateProviderDiagnostic {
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

    /// The execution commands list Prompting Time's chats and the jobs an installed plugin's
    /// manifest declares, under its title, and save a declared job to the config.
    #[tokio::test]
    async fn execution_commands_list_and_save_the_jobs_installed_plugins_declare() {
        use std::os::unix::fs::PermissionsExt;
        use tauri::Manager;

        let temporary = tempfile::tempdir().unwrap();
        let plugin = temporary.path().join("plugin");
        std::fs::create_dir_all(plugin.join("bin")).unwrap();
        std::fs::write(
            plugin.join("prompting-time-plugin.json"),
            serde_json::json!({
                "manifest_version": 1,
                "name": "fixture-agent",
                "title": "Fixture agent",
                "version": "0.1.0",
                "description": "An invented background agent.",
                "start": ["bin/fixture-run"],
                "prerequisites": [],
                "page": { "entry": "page/index.html", "protocol": 2 },
                "settings": "settings.json",
                "actions": [],
                "execution": {
                    "section": "fixture",
                    "jobs": [
                        { "key": "review", "label": "Reviews" },
                        { "key": "ask", "label": "Asks", "local_only": true }
                    ],
                    "settings": [{ "key": "image", "label": "Image for reviews" }]
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(plugin.join("settings.json"), "{}").unwrap();
        let run = plugin.join("bin/fixture-run");
        std::fs::write(&run, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
        let plugins = prompting_time_core::plugins::PluginHost::new(
            prompting_time_core::plugins::PluginHostConfig {
                plugins_dir: temporary.path().join("plugins"),
                state_home: temporary.path().join("state"),
                downloader: PathBuf::from("/usr/bin/false"),
            },
        )
        .unwrap();
        plugins
            .install(CorePluginSource::Folder { path: plugin })
            .await
            .unwrap();
        let config = temporary.path().join("config.toml");
        std::fs::write(&config, "# mine\n[fixture]\nfoo = 1\n").unwrap();
        let execution = prompting_time_core::execution::Execution::new(
            prompting_time_core::execution::ExecutionPaths {
                config: config.clone(),
                providers_dir: temporary.path().join("providers"),
                downloader: PathBuf::from("/usr/bin/false"),
                check_like_eevee: false,
            },
        );
        let app = tauri::test::mock_app();
        app.manage(AppState::for_execution_tests(Some(plugins), execution));
        let state = || app.state::<Arc<AppState>>();

        let settings = load_execution_settings(state()).await.unwrap();
        let listed: Vec<_> = settings
            .products
            .iter()
            .map(|product| {
                (
                    product.title.as_str(),
                    product.section.as_str(),
                    product
                        .jobs
                        .iter()
                        .map(|job| (job.key.as_str(), job.editable))
                        .collect::<Vec<_>>(),
                    product
                        .settings
                        .iter()
                        .map(|setting| setting.label.as_str())
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                (
                    "Prompting Time",
                    "prompting-time",
                    vec![("chats", false)],
                    vec![]
                ),
                (
                    "Fixture agent",
                    "fixture",
                    vec![("review", true), ("ask", false)],
                    vec!["Image for reviews"]
                ),
            ]
        );

        let request: SaveExecutionSettingsRequest = serde_json::from_value(serde_json::json!({
            "changes": [
                { "kind": "job", "section": "fixture", "job": "review", "provider": "local" },
                { "kind": "setting", "section": "fixture", "key": "image", "value": "registry.example/r:1" },
            ]
        }))
        .unwrap();
        let saved = save_execution_settings(state(), request).await.unwrap();
        assert_eq!(saved.products[1].jobs[0].provider.as_deref(), Some("local"));
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(text.starts_with("# mine\n[fixture]\nfoo = 1\n"), "{text}");
        assert!(text.contains("review = \"local\""), "{text}");
        assert!(text.contains("image = \"registry.example/r:1\""), "{text}");

        let refused: SaveExecutionSettingsRequest = serde_json::from_value(serde_json::json!({
            "changes": [{ "kind": "job", "section": "fixture", "job": "ask", "provider": "local" }]
        }))
        .unwrap();
        let error = save_execution_settings(state(), refused).await.unwrap_err();
        assert_eq!(error.code, "execution-invalid-request");

        let error = check_execution_provider(
            state(),
            ExecutionProviderRequest {
                provider: "missing".to_owned(),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "execution-not-installed");

        app.state::<Arc<AppState>>().shutdown().await;
    }

    #[test]
    fn committed_typescript_binding_is_current() {
        let expected_path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../src/bridge/types.ts");
        if std::env::var_os("PROMPTING_TIME_UPDATE_BINDINGS").is_some() {
            export_typescript(&expected_path).unwrap();
            return;
        }
        let temporary = tempfile::tempdir().unwrap();
        let generated = temporary.path().join("types.ts");
        export_typescript(&generated).unwrap();

        let expected = std::fs::read_to_string(expected_path).unwrap();
        let actual = std::fs::read_to_string(generated).unwrap();
        assert_eq!(actual, expected, "regenerate src/bridge/types.ts from Rust");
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
}
