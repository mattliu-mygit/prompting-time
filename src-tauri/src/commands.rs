use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use prompting_time_api::*;
use prompting_time_core::plugins::{ACTION_OUTPUT_LIMIT, is_openable};
use tauri::State;
use tauri::ipc::Channel;

use crate::menu_bar::MenuBar;
use crate::state::AppState;

pub const APP_EVENT_NAME: &str = "prompting-time://app-event";

#[tauri::command]
#[specta::specta]
pub async fn bootstrap(state: State<'_, Arc<AppState>>) -> Result<BootstrapSnapshot, CommandError> {
    state
        .route(Instance::Local, Request::Bootstrap, &|_| {})
        .await?
        .try_into()
}

/// The root chats of the instance the app is in: on the Mac, both instances' in one list; in the
/// cloud, the cloud instance's only.
#[tauri::command]
#[specta::specta]
pub async fn list_conversations(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: ListConversationsRequest,
) -> Result<ConversationPage, CommandError> {
    state.list_conversations(instance, request).await
}

#[tauri::command]
#[specta::specta]
pub async fn list_child_conversations(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: ListChildConversationsRequest,
) -> Result<ConversationPage, CommandError> {
    state
        .route(instance, Request::ListChildConversations(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn load_conversation(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: LoadConversationRequest,
) -> Result<ConversationSummary, CommandError> {
    state
        .route(instance, Request::LoadConversation(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn load_conversation_path(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: LoadConversationRequest,
) -> Result<ConversationPath, CommandError> {
    state
        .route(instance, Request::LoadConversationPath(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn load_timeline(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: LoadTimelineRequest,
) -> Result<TimelinePage, CommandError> {
    state
        .route(instance, Request::LoadTimeline(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn load_diagnostics(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: LoadTimelineRequest,
) -> Result<DiagnosticsPage, CommandError> {
    state
        .route(instance, Request::LoadDiagnostics(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn load_event_detail(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: LoadEventDetailRequest,
) -> Result<EventDetailSnapshot, CommandError> {
    state
        .route(instance, Request::LoadEventDetail(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn load_approvals(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: LoadApprovalsRequest,
) -> Result<ApprovalPage, CommandError> {
    state
        .route(instance, Request::LoadApprovals(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn load_approval_detail(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: LoadApprovalDetailRequest,
) -> Result<ApprovalDetailSnapshot, CommandError> {
    state
        .route(instance, Request::LoadApprovalDetail(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn load_approval_questions(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: LoadApprovalQuestionsRequest,
) -> Result<ApprovalQuestionPage, CommandError> {
    state
        .route(instance, Request::LoadApprovalQuestions(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn create_conversation(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: CreateConversationRequest,
) -> Result<ConversationSummary, CommandError> {
    // Cloud chats get repos, not this Mac's folders, once they run in sandboxes.
    if instance == Instance::Cloud
        && !matches!(request.workspace, ConversationWorkspaceRequest::Projectless)
    {
        return Err(CommandError {
            code: "invalid-request".into(),
            message: "A cloud chat can't work in a folder on this Mac yet: choose No folder."
                .to_owned(),
            action: None,
        });
    }
    state
        .route(instance, Request::CreateConversation(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn submit_message(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: SubmitMessageRequest,
) -> Result<SubmissionSnapshot, CommandError> {
    state
        .route(instance, Request::SubmitMessage(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn set_thinking_preference(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: SetThinkingPreferenceRequest,
) -> Result<(), CommandError> {
    state
        .route(instance, Request::SetThinkingPreference(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn set_context_budget(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: SetContextBudgetRequest,
) -> Result<(), CommandError> {
    state
        .route(instance, Request::SetContextBudget(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn set_model_choice(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: SetModelChoiceRequest,
) -> Result<(), CommandError> {
    state
        .route(instance, Request::SetModelChoice(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn set_routing_profile(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: SetRoutingProfileRequest,
) -> Result<(), CommandError> {
    state
        .route(instance, Request::SetRoutingProfile(request), &|_| {})
        .await?
        .try_into()
}

/// The models and efforts a provider offers on `instance`, whose CLIs its chats run.
#[tauri::command]
#[specta::specta]
pub async fn list_model_choices(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: ListModelChoicesRequest,
) -> Result<AgentChoices, CommandError> {
    state
        .route(instance, Request::ListModelChoices(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn steer_run(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: SteerRunRequest,
) -> Result<(), CommandError> {
    state
        .route(instance, Request::SteerRun(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn respond_to_approval(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: RespondToApprovalRequest,
) -> Result<(), CommandError> {
    state
        .route(instance, Request::RespondToApproval(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn interrupt_run(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: InterruptRunRequest,
) -> Result<(), CommandError> {
    state
        .route(instance, Request::InterruptRun(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn archive_conversation(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: ArchiveConversationRequest,
) -> Result<(), CommandError> {
    state
        .route(instance, Request::ArchiveConversation(request), &|_| {})
        .await?
        .try_into()
}

/// Archived chats, most recently archived first, for the sidebar's Archived list.
#[tauri::command]
#[specta::specta]
pub async fn list_archived_conversations(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: ListConversationsRequest,
) -> Result<ArchivedConversationPage, CommandError> {
    state
        .route(
            instance,
            Request::ListArchivedConversations(request),
            &|_| {},
        )
        .await?
        .try_into()
}

/// Puts an archived chat back in the sidebar, rebuilding its worktree if it was removed meanwhile,
/// and says what happened to the worktree.
#[tauri::command]
#[specta::specta]
pub async fn restore_conversation(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: RestoreConversationRequest,
) -> Result<RestoredConversation, CommandError> {
    state
        .route(instance, Request::RestoreConversation(request), &|_| {})
        .await?
        .try_into()
}

/// Tries again to rebuild the worktree of a restored chat that is read-only because its rebuild
/// failed, and says what happened.
#[tauri::command]
#[specta::specta]
pub async fn rebuild_worktree(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: RebuildWorktreeRequest,
) -> Result<RestoredWorktree, CommandError> {
    state
        .route(instance, Request::RebuildWorktree(request), &|_| {})
        .await?
        .try_into()
}

/// Matt's answer to the environment file proposed for a cloud task's repo.
#[tauri::command]
#[specta::specta]
pub async fn answer_environment_proposal(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: AnswerEnvironmentProposalRequest,
) -> Result<(), CommandError> {
    state
        .route(
            instance,
            Request::AnswerEnvironmentProposal(request),
            &|_| {},
        )
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn inspect_workspace(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: InspectWorkspaceRequest,
) -> Result<InspectorSnapshot, CommandError> {
    state
        .route(instance, Request::InspectWorkspace(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn inspect_project(
    state: State<'_, Arc<AppState>>,
    request: InspectProjectRequest,
) -> Result<ProjectPathSnapshot, CommandError> {
    state
        .route(Instance::Local, Request::InspectProject(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn list_run_audits(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: ListRunAuditsRequest,
) -> Result<RunAuditPage, CommandError> {
    state
        .route(instance, Request::ListRunAudits(request), &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn load_run_audit(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: LoadRunAuditRequest,
) -> Result<RunAuditDetailSnapshot, CommandError> {
    state
        .route(instance, Request::LoadRunAudit(request), &|_| {})
        .await?
        .try_into()
}

/// Installs a plugin in place of any plugin of the same name and starts it as Prompting Time does
/// when it opens. Nothing changes when the download, checksum, archive, or manifest fails, or when
/// the install asks the user about the plugin's needs first, which it answers instead.
#[tauri::command]
#[specta::specta]
pub async fn install_plugin(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: InstallPluginRequest,
) -> Result<PluginInstall, CommandError> {
    state
        .route(instance, Request::InstallPlugin(request), &|_| {})
        .await?
        .try_into()
}

/// Gives a plugin one of the needs its manifest declares, from Settings → the plugin → Access.
#[tauri::command]
#[specta::specta]
pub async fn allow_plugin_access(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: PluginAccessRequest,
) -> Result<PluginSnapshot, CommandError> {
    state
        .route(instance, Request::AllowPluginAccess(request), &|_| {})
        .await?
        .try_into()
}

/// Takes back one of a plugin's needs the user allowed, from Settings → the plugin → Access.
#[tauri::command]
#[specta::specta]
pub async fn remove_plugin_access(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: PluginAccessRequest,
) -> Result<PluginSnapshot, CommandError> {
    state
        .route(instance, Request::RemovePluginAccess(request), &|_| {})
        .await?
        .try_into()
}

/// "Upload an archive…": sends the release archive at `path` on this Mac to the cloud instance in
/// parts checked by their SHA-256, and installs it there as an archive install once its SHA-256 is
/// the one given. `progress` gets "Sent 2 of 5 parts" as they go, then the cloud's install steps. An
/// upload the connection cut off sends only the parts the cloud lacks when tried again.
#[tauri::command]
#[specta::specta]
pub async fn upload_plugin(
    state: State<'_, Arc<AppState>>,
    request: UploadPluginRequest,
    progress: Channel<String>,
) -> Result<PluginInstall, CommandError> {
    let report = |line| {
        // A window that went away no longer needs the step.
        let _ = progress.send(line);
    };
    let state = state.inner();
    prompting_time_api::upload_plugin(
        Path::new(&request.path),
        &request.sha256,
        request.access,
        |request| state.route(Instance::Cloud, request, &report),
        &report,
    )
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn list_plugins(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
) -> Result<Vec<PluginSnapshot>, CommandError> {
    state
        .route(instance, Request::ListPlugins, &|_| {})
        .await?
        .try_into()
}

/// Runs one of a plugin's actions to its end. A failure the plugin reports, such as a refused
/// submit, comes back as its exit code and stderr rather than as an error. Each new line the action
/// writes to its progress file, such as "Committing fix 2 of 4", goes to `progress` while it runs,
/// so only the caller that started this run sees it.
#[tauri::command]
#[specta::specta]
pub async fn plugin_request(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: PluginActionRequest,
    progress: Channel<String>,
) -> Result<PluginActionResult, CommandError> {
    let report = |line| {
        // A window that went away no longer needs the step.
        let _ = progress.send(line);
    };
    state
        .route(instance, Request::PluginRequest(request), &report)
        .await?
        .try_into()
}

/// Opens an image or PDF in the plugin's state folder in the Mac's default app for it, such as
/// Preview, when the manifest's `page.open_files` names a folder holding it; else refuses why. A
/// cloud plugin's file opens as a copy in this Mac's temporary folder.
#[tauri::command]
#[specta::specta]
pub async fn open_plugin_file(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: OpenPluginFileRequest,
) -> Result<(), CommandError> {
    let file = match instance {
        Instance::Local => state
            .handler()
            .plugins()?
            .file_to_open(&request.plugin, &request.path)?,
        Instance::Cloud => cloud_copy(&state, request).await?,
    };
    tauri_plugin_opener::open_path(&file, None::<&str>).map_err(|error| CommandError {
        code: "open-failed".into(),
        message: format!("macOS could not open {}: {error}", file.display()),
        action: None,
    })
}

/// A copy, in this Mac's temporary folder, of the cloud plugin's file that `request` names, by the
/// name of the file it resolves to. The cloud instance runs the plugin, so the Mac refuses a name
/// that isn't an image or PDF's, or that leaves the folder, rather than trust its check.
pub(crate) async fn cloud_copy(
    state: &AppState,
    request: OpenPluginFileRequest,
) -> Result<PathBuf, CommandError> {
    let folder = std::env::temp_dir()
        .join("prompting-time-cloud")
        .join(&request.plugin);
    let file: PluginFile = state
        .route(Instance::Cloud, Request::ReadPluginFile(request), &|_| {})
        .await?
        .try_into()?;
    let name = Path::new(&file.name);
    if name.file_name() != Some(name.as_os_str()) || !is_openable(name) {
        return Err(CommandError {
            code: "open-failed".into(),
            message: format!(
                "The cloud instance sent a file named {:?}, and Prompting Time opens only images and PDFs.",
                file.name
            ),
            action: None,
        });
    }
    let copy = folder.join(name);
    std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::write(&copy, file.bytes))
        .map_err(|error| CommandError {
            code: "open-failed".into(),
            message: format!(
                "Prompting Time could not save a copy at {}: {error}",
                copy.display()
            ),
            action: None,
        })?;
    Ok(copy)
}

/// Saves settings through the plugin, which checks them; a refusal comes back as its exit code
/// and stderr.
#[tauri::command]
#[specta::specta]
pub async fn save_plugin_settings(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: SavePluginSettingsRequest,
) -> Result<PluginActionResult, CommandError> {
    state
        .route(instance, Request::SavePluginSettings(request), &|_| {})
        .await?
        .try_into()
}

/// Stops the start command Prompting Time started for a plugin, which ends a review in progress;
/// it stays stopped until start_plugin or the next time Prompting Time opens. A copy started
/// elsewhere is refused.
#[tauri::command]
#[specta::specta]
pub async fn stop_plugin(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: PluginNameRequest,
) -> Result<PluginSnapshot, CommandError> {
    state
        .route(instance, Request::StopPlugin(request), &|_| {})
        .await?
        .try_into()
}

/// Starts a stopped or exited plugin as Prompting Time does when it opens: not while a needed
/// program is missing or a copy holds its run lock, which the snapshot shows.
#[tauri::command]
#[specta::specta]
pub async fn start_plugin(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: PluginNameRequest,
) -> Result<PluginSnapshot, CommandError> {
    state
        .route(instance, Request::StartPlugin(request), &|_| {})
        .await?
        .try_into()
}

/// The end of what a plugin's start command printed since Prompting Time last started it.
#[tauri::command]
#[specta::specta]
pub async fn read_plugin_log(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: PluginNameRequest,
) -> Result<PluginLog, CommandError> {
    state
        .route(instance, Request::ReadPluginLog(request), &|_| {})
        .await?
        .try_into()
}

/// Where agent work runs, as eevee's config and providers folder say now.
#[tauri::command]
#[specta::specta]
pub async fn load_execution_settings(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
) -> Result<ExecutionSettings, CommandError> {
    state
        .route(instance, Request::LoadExecutionSettings, &|_| {})
        .await?
        .try_into()
}

/// Makes every change or none, keeping the config's comments and the keys the screen doesn't
/// know, and returns the settings as saved.
#[tauri::command]
#[specta::specta]
pub async fn save_execution_settings(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: SaveExecutionSettingsRequest,
) -> Result<ExecutionSettings, CommandError> {
    state
        .route(instance, Request::SaveExecutionSettings(request), &|_| {})
        .await?
        .try_into()
}

/// Installs a provider in place of any of the same name and names its command in the config.
/// Nothing changes when the download, checksum, archive, or manifest fails.
#[tauri::command]
#[specta::specta]
pub async fn install_execution_provider(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: InstallExecutionProviderRequest,
) -> Result<ExecutionProvider, CommandError> {
    state
        .route(
            instance,
            Request::InstallExecutionProvider(request),
            &|_| {},
        )
        .await?
        .try_into()
}

/// Runs the provider's `check`; its reason comes back as the error when it fails, and a provider
/// that doesn't answer within 60 seconds, eevee's limit for `check`, is stopped.
#[tauri::command]
#[specta::specta]
pub async fn check_execution_provider(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: ExecutionProviderRequest,
) -> Result<(), CommandError> {
    state
        .route(instance, Request::CheckExecutionProvider(request), &|_| {})
        .await?
        .try_into()
}

/// Sends the key once, on its stdin, to the `set-key` of the program jobs on the provider run.
/// Prompting Time keeps no copy, but the cloud instance keeps its CoreWeave provider's key in a
/// file of its own.
#[tauri::command]
#[specta::specta]
pub async fn set_execution_provider_key(
    state: State<'_, Arc<AppState>>,
    instance: Instance,
    request: SetExecutionProviderKeyRequest,
) -> Result<(), CommandError> {
    state
        .route(instance, Request::SetExecutionProviderKey(request), &|_| {})
        .await?
        .try_into()
}

/// "Sync with cloud": downloads the cloud instance's tasks that finished since the last sync as a
/// new backup on this Mac, in either mode. A sync cut off resumes at the next. None when no task
/// finished since.
#[tauri::command]
#[specta::specta]
pub async fn sync_with_cloud(
    state: State<'_, Arc<AppState>>,
) -> Result<Option<BackupSummary>, CommandError> {
    let state = state.inner();
    prompting_time_api::sync_with_cloud(state.handler(), |request| {
        state.route(Instance::Cloud, request, &|_| {})
    })
    .await
}

/// "Sync environment files": sends this Mac's eevee environment files, and the images config.json
/// names for proposed files, to the cloud instance, which reports what it did with each. A file
/// that differs from the cloud's is left until `replace_environment_files` sends it again.
#[tauri::command]
#[specta::specta]
pub async fn sync_environment_files(
    state: State<'_, Arc<AppState>>,
) -> Result<EnvironmentSyncReport, CommandError> {
    let state = state.inner();
    let config = state.handler().execution()?.paths().config.clone();
    let data = state.handler().core()?.data_dir().to_owned();
    prompting_time_api::sync_environment_files(&config, &data, |request| {
        state.route(Instance::Cloud, request, &|_| {})
    })
    .await
}

/// Replaces the cloud's environment files that differ from this Mac's, once Matt confirmed what
/// changes: each copy names the cloud's file it replaces, as the report showed it. A copy that
/// names the setup secrets the cloud can't have syncs without them, as Matt chose.
#[tauri::command]
#[specta::specta]
pub async fn replace_environment_files(
    state: State<'_, Arc<AppState>>,
    files: Vec<EnvironmentFileCopy>,
) -> Result<EnvironmentSyncReport, CommandError> {
    let request = SyncEnvironmentsRequest {
        files,
        images: None,
    };
    state
        .route(Instance::Cloud, Request::SyncEnvironments(request), &|_| {})
        .await?
        .try_into()
}

/// The cloud's secrets, each with whether this Mac approved its source; never a value.
#[tauri::command]
#[specta::specta]
pub async fn list_secrets(state: State<'_, Arc<AppState>>) -> Result<SecretsView, CommandError> {
    let request = Request::ListSecrets;
    state
        .route(Instance::Cloud, request, &|_| {})
        .await?
        .try_into()
}

/// Adds a cloud secret, or changes its source and schedule. A source this Mac runs is approved
/// here too: Matt wrote or read it in full before saving.
#[tauri::command]
#[specta::specta]
pub async fn save_secret_source(
    state: State<'_, Arc<AppState>>,
    request: SaveSecretSourceRequest,
) -> Result<(), CommandError> {
    let approval = SecretApproval {
        name: request.name.clone(),
        source: request.source.clone(),
    };
    let saved = Request::SaveSecretSource(request);
    state.route(Instance::Cloud, saved, &|_| {}).await?;
    let source = prompting_time_core::store::Source::from(approval.source.clone());
    if source.runs_on_mac() {
        approve_secret(state, approval).await?;
    }
    Ok(())
}

/// Saves a value Matt pasted to Forge, through the cloud, which keeps no copy.
#[tauri::command]
#[specta::specta]
pub async fn set_secret_value(
    state: State<'_, Arc<AppState>>,
    request: SetSecretValueRequest,
) -> Result<(), CommandError> {
    let request = Request::SetSecretValue(request);
    state
        .route(Instance::Cloud, request, &|_| {})
        .await?
        .try_into()
}

/// Runs a cloud refresher now, or makes a Mac's source due, which an approving Mac refreshes.
#[tauri::command]
#[specta::specta]
pub async fn refresh_secret(
    state: State<'_, Arc<AppState>>,
    request: SecretNameRequest,
) -> Result<(), CommandError> {
    let request = Request::RefreshSecret(request);
    state
        .route(Instance::Cloud, request, &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn delete_secret(
    state: State<'_, Arc<AppState>>,
    request: DeleteSecretRequest,
) -> Result<(), CommandError> {
    let request = Request::DeleteSecret(request);
    state
        .route(Instance::Cloud, request, &|_| {})
        .await?
        .try_into()
}

/// A source Matt approved on this Mac, as the list showed it in full.
#[derive(Clone, Debug, serde::Deserialize, specta::Type)]
pub struct SecretApproval {
    pub name: String,
    pub source: SecretSource,
}

/// Approves the source of a secret on this Mac, by the hash this Mac computes from it, so this Mac
/// refreshes it when it's due, from now on; a changed source asks again. The cloud never hears of
/// it.
#[tauri::command]
#[specta::specta]
pub async fn approve_secret(
    state: State<'_, Arc<AppState>>,
    request: SecretApproval,
) -> Result<(), CommandError> {
    let source = prompting_time_core::store::Source::from(request.source);
    let sha = source
        .sha256()
        .filter(|_| source.runs_on_mac())
        .ok_or_else(|| CommandError {
            code: "invalid-request".into(),
            message: "Only a command or a Keychain item runs on this Mac.".to_owned(),
            action: None,
        })?;
    let core = state.handler().core()?;
    (core
        .store()
        .approve_secret(&request.name, &sha, unix_now())
        .await)
        .map_err(|error| CommandError {
            code: "secrets-store".into(),
            message: format!("This Mac couldn't record the approval: {error}"),
            action: None,
        })?;
    state.wake_secrets();
    Ok(())
}

/// "Manage it here" for a file the cloud refused for setup secrets only this Mac makes: saves each
/// of `names` as a cloud secret with the file's own source, approved here, makes it once, and syncs
/// the cloud's copy naming each by its Forge name.
#[tauri::command]
#[specta::specta]
pub async fn manage_environment_secrets(
    state: State<'_, Arc<AppState>>,
    file: EnvironmentFileCopy,
    names: Vec<String>,
) -> Result<EnvironmentSyncReport, CommandError> {
    let state = state.inner();
    let core = state.handler().core()?;
    let cloud = |request| state.route(Instance::Cloud, request, &|_| {});
    let minter = eevee_env::Minter::default();
    crate::secrets::manage_here(core.store(), &minter, cloud, file, &names).await
}

/// "Move to cloud" or "Move to Mac": moves a chat to the other instance, which owns it from then
/// on, and returns its copy there; a task on a repo moving to the Mac lands in a worktree of the
/// clone `repoFolder` names, or of one the Mac's chats use. A move the connection cut off goes on
/// once the cloud instance is back.
#[tauri::command]
#[specta::specta]
pub async fn move_conversation(
    state: State<'_, Arc<AppState>>,
    request: MoveConversationRequest,
) -> Result<ConversationSummary, CommandError> {
    state.inner().move_conversation(request).await
}

/// Calls off a chat's move that hasn't finished, unless the other instance already took it.
#[tauri::command]
#[specta::specta]
pub async fn cancel_move(
    state: State<'_, Arc<AppState>>,
    request: LoadConversationRequest,
) -> Result<(), CommandError> {
    let state = state.inner();
    prompting_time_api::cancel_move(
        state.handler(),
        |request| state.route(Instance::Cloud, request, &|_| {}),
        &request.conversation_id,
    )
    .await
}

/// The backups on this Mac, newest first.
#[tauri::command]
#[specta::specta]
pub async fn list_backups(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<BackupSummary>, CommandError> {
    state
        .route(Instance::Local, Request::ListBackups, &|_| {})
        .await?
        .try_into()
}

#[tauri::command]
#[specta::specta]
pub async fn load_backup(
    state: State<'_, Arc<AppState>>,
    request: LoadBackupRequest,
) -> Result<BackupContents, CommandError> {
    state
        .route(Instance::Local, Request::LoadBackup(request), &|_| {})
        .await?
        .try_into()
}

/// Restores a backup's tasks as new tasks on this Mac; the cloud's are untouched.
#[tauri::command]
#[specta::specta]
pub async fn restore_backup(
    state: State<'_, Arc<AppState>>,
    request: RestoreBackupRequest,
) -> Result<RestoreOutcome, CommandError> {
    state
        .route(Instance::Local, Request::RestoreBackup(request), &|_| {})
        .await?
        .try_into()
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
        code: "menu-bar-failed".into(),
        message: "Prompting Time could not update its menu bar icon.".to_owned(),
        action: None,
    })
}

/// The config file the Mac app reads the cloud instance from, and the instance it names.
#[tauri::command]
#[specta::specta]
pub fn load_cloud_setup(app: tauri::AppHandle) -> Result<CloudSetup, CommandError> {
    let folder = config_folder(&app)?;
    let config = prompting_time_core::ai_config::AiConfig::load(&folder).map_err(config_error)?;
    Ok(CloudSetup {
        config_path: folder
            .join(prompting_time_core::ai_config::CONFIG_FILE)
            .display()
            .to_string(),
        location: config.cloud().map(|location| match location {
            prompting_time_core::ai_config::CloudLocation::Tag(tag) => {
                CloudLocation::Tag { tag: tag.clone() }
            }
            prompting_time_core::ai_config::CloudLocation::Url(url) => {
                CloudLocation::Url { url: url.clone() }
            }
        }),
    })
}

/// Saves where the cloud instance is in the config file; Prompting Time connects to it from its
/// next start.
#[tauri::command]
#[specta::specta]
pub fn save_cloud_setup(
    app: tauri::AppHandle,
    location: CloudLocation,
) -> Result<CloudSetup, CommandError> {
    let location = match location {
        CloudLocation::Tag { tag } => prompting_time_core::ai_config::CloudLocation::Tag(tag),
        CloudLocation::Url { url } => prompting_time_core::ai_config::CloudLocation::Url(url),
    };
    prompting_time_core::ai_config::save_cloud(&config_folder(&app)?, &location)
        .map_err(config_error)?;
    load_cloud_setup(app)
}

/// Prompting Time's Application Support folder, which holds config.json.
fn config_folder(app: &tauri::AppHandle) -> Result<PathBuf, CommandError> {
    use tauri::Manager;
    app.path().app_data_dir().map_err(|_| CommandError {
        code: "storage-error".into(),
        message: "Prompting Time could not resolve its Application Support folder.".to_owned(),
        action: None,
    })
}

fn config_error(message: String) -> CommandError {
    CommandError {
        code: "config-error".into(),
        message,
        action: None,
    }
}

/// Checks the View menu's Appearance item for `choice`, as the window chose it, by that menu or
/// otherwise.
#[tauri::command]
#[specta::specta]
pub fn show_appearance(app: tauri::AppHandle, choice: Appearance) -> Result<(), CommandError> {
    crate::menu_bar::show_appearance(&app, choice).map_err(|_| CommandError {
        code: "menu-failed".into(),
        message: "Prompting Time could not check its Appearance menu item.".to_owned(),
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
            set_model_choice,
            set_routing_profile,
            list_model_choices,
            steer_run,
            respond_to_approval,
            interrupt_run,
            archive_conversation,
            list_archived_conversations,
            restore_conversation,
            rebuild_worktree,
            answer_environment_proposal,
            inspect_workspace,
            inspect_project,
            list_run_audits,
            load_run_audit,
            install_plugin,
            remove_plugin_access,
            allow_plugin_access,
            upload_plugin,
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
            sync_with_cloud,
            sync_environment_files,
            replace_environment_files,
            manage_environment_secrets,
            list_backups,
            load_backup,
            restore_backup,
            move_conversation,
            cancel_move,
            list_secrets,
            save_secret_source,
            set_secret_value,
            refresh_secret,
            delete_secret,
            approve_secret,
            update_menu_bar,
            show_appearance,
            load_cloud_setup,
            save_cloud_setup,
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use prompting_time_core::plugins::PluginSource as CorePluginSource;

    use super::*;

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
                cache_home: temporary.path().join("cache"),
                downloader: PathBuf::from("/usr/bin/false"),
                withheld_variables: &[],
                plugin_users: false,
                readable: Vec::new(),
                storage_helper: None,
                forge_key_file: None,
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

        let settings = load_execution_settings(state(), Instance::Local)
            .await
            .unwrap();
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
        let saved = save_execution_settings(state(), Instance::Local, request)
            .await
            .unwrap();
        assert_eq!(saved.products[1].jobs[0].provider.as_deref(), Some("local"));
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(text.starts_with("# mine\n[fixture]\nfoo = 1\n"), "{text}");
        assert!(text.contains("review = \"local\""), "{text}");
        assert!(text.contains("image = \"registry.example/r:1\""), "{text}");

        let refused: SaveExecutionSettingsRequest = serde_json::from_value(serde_json::json!({
            "changes": [{ "kind": "job", "section": "fixture", "job": "ask", "provider": "local" }]
        }))
        .unwrap();
        let error = save_execution_settings(state(), Instance::Local, refused)
            .await
            .unwrap_err();
        assert_eq!(error.code, "execution-invalid-request");

        let error = check_execution_provider(
            state(),
            Instance::Local,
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
}
