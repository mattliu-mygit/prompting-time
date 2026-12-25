use std::sync::{Arc, Mutex};

use prompting_time_core::app::PromptingTime;
use prompting_time_core::execution::{Execution, ExecutionProduct};
use prompting_time_core::forge::Forge;
use prompting_time_core::plugins::{InstallOutcome, PluginHost};
use prompting_time_core::providers::ProviderCapabilities;
use tokio::sync::{Notify, OwnedRwLockWriteGuard, RwLock, broadcast, watch};

use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderDiagnostic {
    pub id: CoreProviderId,
    pub installed: bool,
    pub available: bool,
    pub version: Option<String>,
    pub diagnostic: Option<String>,
    pub action: Option<String>,
    pub capabilities: ProviderCapabilities,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StartupDiagnostic {
    pub code: &'static str,
    pub message: String,
    pub action: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("application services are unavailable")]
    Unavailable,
    #[error("plugins are unavailable")]
    PluginsUnavailable,
    /// `variable` is the environment variable that keeps eevee's paths from being found.
    #[error("execution settings are unavailable: {variable} isn't an absolute path")]
    ExecutionUnavailable { variable: &'static str },
}

/// How far a replacement (`Host::hold_writes_to_replace`) has come, which decides the requests
/// it refuses at once.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Replacing {
    No,
    /// Running and queued turns are ending: of the requests changing conversations, only those
    /// that help them end run.
    SettlingTurns,
    /// Writes are held for the checkpoint and the successor: every request changing the data
    /// folder is refused, and every plugin action.
    Holding,
}

impl Replacing {
    fn refuses(self, request: &Request) -> bool {
        match self {
            Replacing::No => false,
            Replacing::SettlingTurns => request.changes_conversations() && !request.ends_turns(),
            Replacing::Holding => request.changes_data() || request.runs_plugin_action(),
        }
    }
}

/// What `Handler::refuse_changes` returns: requests are refused until it's dropped, at first those
/// changing conversations but those ending turns, and after `hold` those changing the data folder
/// and plugin actions.
pub(crate) struct RefusingChanges(watch::Sender<Replacing>);

impl RefusingChanges {
    pub(crate) fn hold(&self) {
        self.0.send_replace(Replacing::Holding);
    }
}

impl Drop for RefusingChanges {
    fn drop(&mut self) {
        self.0.send_replace(Replacing::No);
    }
}

pub struct Handler {
    core: Mutex<Option<Arc<PromptingTime>>>,
    providers: Vec<ProviderDiagnostic>,
    startup_diagnostic: Option<StartupDiagnostic>,
    plugins: Option<PluginHost>,
    /// Where agent work runs; the environment variable at fault when eevee's paths can't be
    /// found, such as HOME when it isn't absolute.
    execution: Result<Execution, &'static str>,
    /// Read by each request that changes the data folder while it runs; `Host::hold_writes` writes.
    changes: Arc<RwLock<()>>,
    /// Set while a replacement waits for turns and holds writes (`Host::hold_writes_to_replace`),
    /// which can last half an hour or more: the requests that would wait for it are refused at once
    /// instead.
    replacing: watch::Sender<Replacing>,
    /// Held by the "Sync with cloud" running, which has the backups folder's `.incoming` to itself.
    pub(crate) syncing: tokio::sync::Mutex<()>,
    /// Held by an export or a restore while it runs: two exports at once would delete each other's
    /// files, and two restores of one task would each find no copy and make one.
    backup_writes: tokio::sync::Mutex<()>,
    /// Held by each request of a move while it runs, so two steps never work on one bundle.
    moves: tokio::sync::Mutex<()>,
    /// Held by the Mac's drive of its moves (`move_conversation`, `reconcile_moves`).
    pub(crate) driving: tokio::sync::Mutex<()>,
    /// Where this instance's CLIs keep the sessions a move carries.
    pub(crate) sessions: crate::moving::SessionPlace,
    /// The folder holding the CLIs this instance runs, None for PATH (`HostOptions::cli_dir`).
    pub(crate) cli_dir: Option<std::path::PathBuf>,
    /// Where the cloud instance saves secrets; None on the Mac (`HostOptions::forge`).
    pub(crate) forge: Option<Forge>,
    /// The instance's own secrets, listed read-only (`HostOptions::withheld_variables`).
    pub(crate) server_secrets: &'static [&'static str],
    /// When this instance started, in seconds since 1970: when its own secrets were last set.
    pub(crate) started_at: i64,
    /// Sent each time the secrets change, which the host passes on as `AppInvalidation::Secrets`.
    pub(crate) secrets: broadcast::Sender<()>,
    pub(crate) refresh_asked: Arc<Notify>,
}

impl Handler {
    pub fn new(
        core: Option<PromptingTime>,
        providers: Vec<ProviderDiagnostic>,
        startup_diagnostic: Option<StartupDiagnostic>,
        plugins: Option<PluginHost>,
        execution: Result<Execution, &'static str>,
    ) -> Self {
        Self {
            core: Mutex::new(core.map(Arc::new)),
            providers,
            startup_diagnostic,
            plugins,
            execution,
            changes: Arc::default(),
            replacing: watch::Sender::new(Replacing::No),
            syncing: tokio::sync::Mutex::default(),
            backup_writes: tokio::sync::Mutex::default(),
            moves: tokio::sync::Mutex::default(),
            driving: tokio::sync::Mutex::default(),
            sessions: crate::moving::SessionPlace::Home(None),
            cli_dir: None,
            forge: None,
            server_secrets: &[],
            started_at: crate::unix_now(),
            secrets: broadcast::channel(16).0,
            refresh_asked: Arc::default(),
        }
    }

    pub fn core(&self) -> Result<Arc<PromptingTime>, StateError> {
        self.core
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(StateError::Unavailable)
    }

    pub fn take_core(&self) -> Option<Arc<PromptingTime>> {
        self.core
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    pub fn plugins(&self) -> Result<&PluginHost, StateError> {
        self.plugins.as_ref().ok_or(StateError::PluginsUnavailable)
    }

    pub fn execution(&self) -> Result<&Execution, StateError> {
        self.execution
            .as_ref()
            .map_err(|&variable| StateError::ExecutionUnavailable { variable })
    }

    pub fn providers(&self) -> &[ProviderDiagnostic] {
        &self.providers
    }

    pub fn startup_diagnostic(&self) -> Option<&StartupDiagnostic> {
        self.startup_diagnostic.as_ref()
    }

    /// Waits for the requests changing the data folder to finish, then holds the next ones until
    /// the guard is dropped.
    pub(crate) async fn hold_changes(&self) -> OwnedRwLockWriteGuard<()> {
        Arc::clone(&self.changes).write_owned().await
    }

    /// Until the returned guard is dropped, refuses the requests changing conversations, those
    /// waiting included, but those ending turns; after `RefusingChanges::hold`, every request
    /// changing the data folder and every plugin action (`Replacing::refuses`).
    pub(crate) fn refuse_changes(&self) -> RefusingChanges {
        self.replacing.send_replace(Replacing::SettlingTurns);
        RefusingChanges(self.replacing.clone())
    }

    /// `progress` gets each line a plugin action reports, and the steps of an uploaded archive's
    /// install; other requests never call it.
    pub async fn handle(
        &self,
        request: Request,
        progress: &(dyn Fn(String) + Sync),
    ) -> Result<Response, CommandError> {
        let _changing = if request.changes_data() {
            let mut replacing = self.replacing.subscribe();
            tokio::select! {
                biased;
                Ok(_) = replacing.wait_for(|replacing| replacing.refuses(&request)) => {
                    return Err(cloud_restarting());
                }
                changing = self.changes.read() => Some(changing),
            }
        } else if self.replacing.borrow().refuses(&request) {
            return Err(cloud_restarting());
        } else {
            None
        };
        Ok(match request {
            Request::Bootstrap => Response::Bootstrap(BootstrapSnapshot {
                providers: self.providers.iter().map(Into::into).collect(),
                startup_diagnostic: self.startup_diagnostic.as_ref().map(|diagnostic| {
                    CommandError {
                        code: diagnostic.code.into(),
                        message: diagnostic.message.clone(),
                        action: diagnostic.action.clone(),
                    }
                }),
            }),
            Request::ListConversations(request) => Response::ConversationPage(
                self.core()?
                    .list_conversation_overviews(request.cursor, request.limit)
                    .await?
                    .into(),
            ),
            Request::ListChildConversations(request) => Response::ConversationPage(
                self.core()?
                    .list_child_conversation_overviews(
                        parse_conversation_id(&request.parent_id)?,
                        request.cursor,
                        request.limit,
                    )
                    .await?
                    .into(),
            ),
            Request::LoadConversation(request) => Response::ConversationSummary(
                self.core()?
                    .load_conversation_overview(parse_conversation_id(&request.conversation_id)?)
                    .await?
                    .into(),
            ),
            Request::LoadConversationPath(request) => Response::ConversationPath(
                self.core()?
                    .load_conversation_path(parse_conversation_id(&request.conversation_id)?)
                    .await?
                    .into(),
            ),
            Request::LoadTimeline(request) => {
                let conversation_id = parse_conversation_id(&request.conversation_id)?;
                Response::TimelinePage(
                    self.core()?
                        .load_timeline_snapshot(conversation_id, request.cursor, request.limit)
                        .await?
                        .into(),
                )
            }
            Request::LoadDiagnostics(request) => {
                let conversation_id = parse_conversation_id(&request.conversation_id)?;
                Response::DiagnosticsPage(
                    self.core()?
                        .load_diagnostics(conversation_id, request.cursor, request.limit)
                        .await?
                        .into(),
                )
            }
            Request::LoadEventDetail(request) => Response::EventDetail(
                self.core()?
                    .load_event_detail(parse_timeline_event_id(&request.event_id)?)
                    .await?
                    .into(),
            ),
            Request::LoadApprovals(request) => Response::ApprovalPage(
                self.core()?
                    .load_approvals(
                        parse_conversation_id(&request.conversation_id)?,
                        request.cursor,
                        matches!(request.kind, ApprovalListKind::Pending),
                        request.limit,
                    )
                    .await?
                    .into(),
            ),
            Request::LoadApprovalDetail(request) => {
                Response::ApprovalDetail(ApprovalDetailSnapshot::from_core(
                    self.core()?
                        .load_approval_detail(parse_approval_id(&request.approval_id)?)
                        .await?,
                ))
            }
            Request::LoadApprovalQuestions(request) => Response::ApprovalQuestionPage(
                self.core()?
                    .load_approval_questions(
                        parse_approval_id(&request.approval_id)?,
                        request.cursor,
                        request.limit,
                    )
                    .await?
                    .into(),
            ),
            Request::CreateConversation(request) => Response::ConversationSummary(
                self.core()?
                    .create_conversation_overview(request.into())
                    .await?
                    .into(),
            ),
            Request::SubmitMessage(request) => {
                let conversation_id = parse_conversation_id(&request.conversation_id)?;
                let submission = self
                    .core()?
                    .submit(CoreSubmitRequest {
                        context_budget: request.context_budget.map(Into::into),
                        thinking: request.thinking.map(Into::into),
                        command_id: request.command_id,
                        conversation_id,
                        content: request.text,
                        provider_override: request.provider_override.map(Into::into),
                    })
                    .await?;
                Response::Submission(SubmissionSnapshot {
                    thinking_decision: submission.thinking_decision.into(),
                    run_id: submission.handle.run_id().to_string(),
                    status: submission.handle.status().into(),
                    provider: submission.decision.provider.into(),
                    duplicate: submission.duplicate,
                    routing_explanation: submission.decision.explanation,
                })
            }
            Request::SetThinkingPreference(request) => {
                self.core()?
                    .set_thinking_preference(
                        parse_conversation_id(&request.conversation_id)?,
                        request.preference.into(),
                    )
                    .await?;
                Response::Unit(())
            }
            Request::SetContextBudget(request) => {
                self.core()?
                    .set_context_budget(
                        parse_conversation_id(&request.conversation_id)?,
                        request.preference.into(),
                    )
                    .await?;
                Response::Unit(())
            }
            Request::SetModelChoice(request) => {
                self.core()?
                    .set_model_choice(
                        parse_conversation_id(&request.conversation_id)?,
                        request.provider.into(),
                        request.model,
                    )
                    .await?;
                Response::Unit(())
            }
            Request::SetRoutingProfile(request) => {
                self.core()?
                    .set_routing_profile(
                        parse_conversation_id(&request.conversation_id)?,
                        request.routing_profile.into(),
                    )
                    .await?;
                Response::Unit(())
            }
            Request::ListModelChoices(request) => Response::ModelChoices(
                self.core()?
                    .model_choices(request.provider.into(), request.refresh)
                    .await?
                    .into(),
            ),
            Request::SteerRun(request) => {
                self.core()?
                    .steer_conversation(
                        parse_conversation_id(&request.conversation_id)?,
                        parse_run_id(&request.run_id)?,
                        &request.text,
                    )
                    .await?;
                Response::Unit(())
            }
            Request::RespondToApproval(request) => {
                self.core()?
                    .respond_to_approval_id(
                        parse_approval_id(&request.approval_id)?,
                        request.response.into(),
                    )
                    .await?;
                Response::Unit(())
            }
            Request::InterruptRun(request) => {
                self.core()?
                    .interrupt_conversation(
                        parse_conversation_id(&request.conversation_id)?,
                        parse_run_id(&request.run_id)?,
                    )
                    .await?;
                Response::Unit(())
            }
            Request::SyncEnvironments(request) => {
                Response::EnvironmentSync(crate::environments::sync(self, request).await?)
            }
            Request::AnswerEnvironmentProposal(request) => {
                self.core()?
                    .answer_environment_proposal(
                        &request.repository,
                        &request.sha256,
                        request.approve,
                    )
                    .await?;
                Response::Unit(())
            }
            Request::ArchiveConversation(request) => {
                self.core()?
                    .archive(parse_conversation_id(&request.conversation_id)?)
                    .await?;
                Response::Unit(())
            }
            Request::ListArchivedConversations(request) => Response::ArchivedConversationPage(
                self.core()?
                    .list_archived_conversations(request.cursor, request.limit)
                    .await?
                    .into(),
            ),
            Request::RestoreConversation(request) => {
                let worktree = self
                    .core()?
                    .restore(parse_conversation_id(&request.conversation_id)?)
                    .await?;
                Response::RestoredConversation(RestoredConversation {
                    worktree: worktree.into(),
                })
            }
            Request::RebuildWorktree(request) => Response::RestoredWorktree(
                self.core()?
                    .rebuild_worktree(parse_conversation_id(&request.conversation_id)?)
                    .await?
                    .into(),
            ),
            Request::InspectWorkspace(request) => Response::Inspector(
                self.core()?
                    .inspect_conversation(parse_conversation_id(&request.conversation_id)?)
                    .await?
                    .into(),
            ),
            Request::InspectProject(request) => {
                let is_git = self
                    .core()?
                    .is_git_project(std::path::Path::new(&request.path))
                    .await?;
                Response::ProjectPath(ProjectPathSnapshot { is_git })
            }
            Request::ListRunAudits(request) => Response::RunAuditPage(
                self.core()?
                    .load_run_audits(
                        parse_conversation_id(&request.conversation_id)?,
                        request.cursor,
                        request.limit,
                    )
                    .await?
                    .into(),
            ),
            Request::LoadRunAudit(request) => Response::RunAuditDetail(
                self.core()?
                    .load_run_audit(
                        parse_conversation_id(&request.conversation_id)?,
                        parse_run_id(&request.run_id)?,
                    )
                    .await?
                    .into(),
            ),
            Request::InstallPlugin(request) => match self
                .plugins()?
                .install_asking(
                    request.source.into(),
                    crate::conversions::access(request.access.as_deref()),
                )
                .await?
            {
                InstallOutcome::Installed(snapshot) => Response::Plugin((*snapshot).into()),
                InstallOutcome::Asks(question) => Response::PluginAccessQuestion(question.into()),
            },
            Request::RemovePluginAccess(request) => Response::Plugin(
                self.plugins()?
                    .remove_access(&request.plugin, request.need.into())
                    .await?
                    .into(),
            ),
            Request::AllowPluginAccess(request) => Response::Plugin(
                self.plugins()?
                    .allow_access(&request.plugin, request.need.into())
                    .await?
                    .into(),
            ),
            Request::ReceivePluginUpload(file) => {
                Response::PluginUploadParts(plugin_upload::receive(self.plugins()?, &file)?)
            }
            Request::WritePluginUploadPart(request) => {
                plugin_upload::write_part(self.plugins()?, &request)?;
                Response::Unit(())
            }
            Request::InstallPluginUpload(request) => {
                plugin_upload::install(self.plugins()?, &request, progress).await?
            }
            Request::ListPlugins => Response::Plugins(
                self.plugins()?
                    .list()
                    .await
                    .into_iter()
                    .map(Into::into)
                    .collect(),
            ),
            Request::PluginRequest(request) => Response::PluginActionResult(
                self.plugins()?
                    .run_action_with_progress(request.into(), progress)
                    .await?
                    .into(),
            ),
            Request::SavePluginSettings(request) => Response::PluginActionResult(
                self.plugins()?
                    .save_settings(&request.plugin, &request.values)
                    .await?
                    .into(),
            ),
            Request::StopPlugin(request) => {
                Response::Plugin(self.plugins()?.stop(&request.plugin).await?.into())
            }
            Request::StartPlugin(request) => {
                Response::Plugin(self.plugins()?.start(&request.plugin).await?.into())
            }
            Request::ReadPluginLog(request) => {
                Response::PluginLog(self.plugins()?.read_log(&request.plugin)?.into())
            }
            Request::PluginPageFile(request) => Response::PluginFile(PluginFile {
                bytes: self.plugins()?.page_file(&request.plugin, &request.path)?,
                content_type: plugin_pages::content_type(&request.path).to_owned(),
                name: String::new(),
            }),
            Request::ReadPluginFile(request) => {
                let (file, bytes) = self
                    .plugins()?
                    .read_file_to_open(&request.plugin, &request.path)?;
                let name = file
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                Response::PluginFile(PluginFile {
                    bytes,
                    content_type: plugin_pages::content_type(&name).to_owned(),
                    name,
                })
            }
            Request::LoadExecutionSettings => {
                let products = self.execution_products().await;
                Response::ExecutionSettings(self.execution()?.load_settings(&products)?.into())
            }
            Request::SaveExecutionSettings(request) => {
                let products = self.execution_products().await;
                Response::ExecutionSettings(
                    self.execution()?
                        .save_settings(&products, &request.into())
                        .await?
                        .into(),
                )
            }
            Request::InstallExecutionProvider(request) => Response::ExecutionProvider(
                self.execution()?
                    .install_provider(request.source.into())
                    .await?
                    .into(),
            ),
            Request::CheckExecutionProvider(request) => {
                self.execution()?.check_provider(&request.provider).await?;
                Response::Unit(())
            }
            Request::ExportBackup(request) => {
                let _writing = self.backup_writes.lock().await;
                Response::BackupManifest(backups::export(self, request.since).await?)
            }
            Request::ReadBackupChunk(request) => {
                Response::BackupChunk(backups::read_chunk(&*self.core()?, &request)?)
            }
            Request::ListBackups => Response::Backups(backups::list(&*self.core()?).await?),
            Request::LoadBackup(request) => {
                Response::Backup(backups::load(&*self.core()?, &request.backup_id).await?)
            }
            Request::RestoreBackup(request) => {
                let _writing = self.backup_writes.lock().await;
                Response::RestoreOutcome(backups::restore(self, request).await?)
            }
            Request::ExportHandoff(request) => {
                let _moving = self.moves.lock().await;
                Response::HandoffManifest(moving::export(self, request).await?)
            }
            Request::ReceiveHandoff(manifest) => {
                let _moving = self.moves.lock().await;
                Response::MissingParts(moving::receive(self, *manifest).await?)
            }
            Request::ReadHandoffPart(request) => {
                Response::BackupChunk(moving::read_part(self, request).await?)
            }
            Request::WriteHandoffPart(request) => {
                let _moving = self.moves.lock().await;
                moving::write_part(self, request).await?;
                Response::Unit(())
            }
            Request::AcceptHandoff(request) => {
                let _moving = self.moves.lock().await;
                Response::ConversationSummary(moving::accept(self, &request.handoff_id).await?)
            }
            Request::FinishHandoff(request) => {
                let _moving = self.moves.lock().await;
                moving::finish(self, &request.handoff_id).await?;
                Response::Unit(())
            }
            Request::AbortHandoff(request) => {
                let _moving = self.moves.lock().await;
                moving::abort(self, &request.handoff_id).await?;
                Response::Unit(())
            }
            Request::HandoffStatus(request) => {
                Response::HandoffStatus(moving::status(self, &request.handoff_id).await?)
            }
            Request::SetExecutionProviderKey(request) => {
                self.execution()?
                    .set_provider_key(&request.provider, &request.key)
                    .await?;
                Response::Unit(())
            }
            request @ (Request::ListSecrets
            | Request::SaveSecretSource(_)
            | Request::SetSecretValue(_)
            | Request::RefreshSecret(_)
            | Request::DeleteSecret(_)
            | Request::ClaimSecretRefresh(_)
            | Request::CompleteSecretRefresh(_)) => crate::secrets::handle(self, request).await?,
        })
    }

    /// Tells the Macs the secrets changed (`AppInvalidation::Secrets`).
    pub fn secrets_changed(&self) {
        let _ = self.secrets.send(());
    }

    /// Woken when Matt asks for a cloud refresher to run, or saves one.
    pub fn refresh_asked(&self) -> Arc<Notify> {
        Arc::clone(&self.refresh_asked)
    }

    /// The products whose jobs the Settings screen lists: Prompting Time's own, then each installed
    /// plugin whose manifest declares an `execution` block. Without plugins, only Prompting Time's.
    async fn execution_products(&self) -> Vec<ExecutionProduct> {
        let manifests = match self.plugins() {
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
}

/// The answer to a request changing a conversation while the instance replaces itself: it didn't
/// run, so the client may send it again, to the successor.
fn cloud_restarting() -> CommandError {
    CommandError {
        code: "cloud-restarting".into(),
        message: "Prompting Time's cloud instance is restarting, so this didn't happen. Try again in a few minutes.".to_owned(),
        action: None,
    }
}

pub fn parse_conversation_id(value: &str) -> Result<ConversationId, CommandError> {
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
        code: "invalid-request".into(),
        message: format!("The {entity} identifier is invalid."),
        action: None,
    })
}
