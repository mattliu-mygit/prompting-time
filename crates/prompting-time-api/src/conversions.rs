use prompting_time_core::store::{MoveRefusal, Place};

use super::*;

impl From<&ProviderDiagnostic> for ProviderInstallation {
    fn from(value: &ProviderDiagnostic) -> Self {
        let diagnostic = match (&value.diagnostic, &value.action) {
            (Some(diagnostic), Some(action)) => Some(format!("{diagnostic} {action}")),
            (Some(diagnostic), None) => Some(diagnostic.clone()),
            (None, Some(action)) => Some(action.clone()),
            (None, None) => None,
        };
        Self {
            id: value.id.into(),
            installed: value.installed,
            available: value.available,
            version: value.version.clone(),
            diagnostic,
            capabilities: provider_capabilities(&value.capabilities),
        }
    }
}

fn provider_capabilities(
    capabilities: &prompting_time_core::providers::ProviderCapabilities,
) -> Vec<ProviderCapability> {
    [
        CoreProviderCapability::Streaming,
        CoreProviderCapability::Steering,
        CoreProviderCapability::DeferredApproval,
        CoreProviderCapability::Interruption,
        CoreProviderCapability::Resume,
        CoreProviderCapability::ChildAgents,
    ]
    .into_iter()
    .filter(|capability| capabilities.supports(*capability))
    .map(Into::into)
    .collect()
}

impl From<CoreProviderId> for ProviderId {
    fn from(value: CoreProviderId) -> Self {
        match value {
            CoreProviderId::Codex => Self::Codex,
            CoreProviderId::Claude => Self::Claude,
            CoreProviderId::Devin => Self::Devin,
        }
    }
}

impl From<ProviderId> for CoreProviderId {
    fn from(value: ProviderId) -> Self {
        match value {
            ProviderId::Codex => Self::Codex,
            ProviderId::Claude => Self::Claude,
            ProviderId::Devin => Self::Devin,
        }
    }
}

impl From<RoutingProfile> for CoreRoutingProfile {
    fn from(value: RoutingProfile) -> Self {
        match value {
            RoutingProfile::Balanced => Self::Balanced,
            RoutingProfile::BestFit => Self::BestFit,
            RoutingProfile::UsageBalance => Self::UsageBalance,
        }
    }
}

impl From<CreateConversationRequest> for CoreConversationRequest {
    fn from(value: CreateConversationRequest) -> Self {
        Self {
            title: value.title,
            objective: value.objective,
            constraints: value.constraints,
            workspace: match value.workspace {
                ConversationWorkspaceRequest::Projectless => ConversationWorkspace::Projectless,
                ConversationWorkspaceRequest::Isolated { path } => {
                    ConversationWorkspace::Isolated(PathBuf::from(path))
                }
                ConversationWorkspaceRequest::Direct { path } => {
                    ConversationWorkspace::Direct(PathBuf::from(path))
                }
                ConversationWorkspaceRequest::Remote {
                    repository,
                    git_ref,
                } => ConversationWorkspace::Remote(CoreRemoteRepo {
                    repository: repository.trim().to_owned(),
                    git_ref: git_ref
                        .map(|name| name.trim().to_owned())
                        .filter(|name| !name.is_empty()),
                }),
            },
            routing_profile: value.routing_profile.into(),
        }
    }
}

impl From<prompting_time_core::context_usage::ContextTokens> for ContextTokens {
    fn from(value: prompting_time_core::context_usage::ContextTokens) -> Self {
        Self {
            used: value.used,
            window: value.window,
            compacts_at: value.compacts_at,
            last_turn: value.last_turn.map(Into::into),
            turns_total: value.turns_total.into(),
        }
    }
}

impl From<prompting_time_core::context_usage::Tokens> for Tokens {
    fn from(value: prompting_time_core::context_usage::Tokens) -> Self {
        Self {
            input: value.input,
            cache_read: value.cache_read,
            cache_write: value.cache_write,
            output: value.output,
        }
    }
}

impl From<CoreRemoteRepo> for RemoteRepo {
    fn from(value: CoreRemoteRepo) -> Self {
        Self {
            repository: value.repository,
            git_ref: value.git_ref,
        }
    }
}

impl From<ConversationOverview> for ConversationSummary {
    fn from(value: ConversationOverview) -> Self {
        Self {
            instance: Instance::Local,
            updated_at: value.conversation.updated_at.to_string(),
            context_budget: value.context_budget.into(),
            run_context_budget: value.run_context_budget.map(Into::into),
            thinking_preference: value.thinking_preference.into(),
            thinking_decision: value.thinking_decision.map(Into::into),
            thinking_configuration: value.thinking_configuration.map(Into::into),
            model_choices: (value.model_choices.into_iter())
                .map(|(provider, model)| (provider.into(), model))
                .collect(),
            context: value.context.map(|context| Box::new(context.into())),
            id: value.conversation.id.to_string(),
            parent_id: value.conversation.parent_id.map(|id| id.to_string()),
            title: value.conversation.title,
            has_children: value.has_children,
            summary: value.summary,
            capabilities: ConversationCapabilities {
                can_send: value.capabilities.can_send,
                can_interrupt: value.capabilities.can_interrupt,
                can_archive: value.capabilities.can_archive,
                can_route: value.capabilities.can_route,
                can_rebuild_worktree: value.capabilities.can_rebuild_worktree,
                unavailable_reason: value.capabilities.unavailable_reason,
            },
            routing_profile: match value.routing_profile {
                CoreRoutingProfile::Balanced => RoutingProfile::Balanced,
                CoreRoutingProfile::BestFit => RoutingProfile::BestFit,
                CoreRoutingProfile::UsageBalance => RoutingProfile::UsageBalance,
            },
            workspace_id: value.conversation.workspace_id.map(|id| id.to_string()),
            archived: value.conversation.archived,
            project_root: value
                .project_root
                .map(|path| path.to_string_lossy().into_owned()),
            remote: value.remote.map(Into::into),
            current_run_id: value.run.as_ref().map(|run| run.id.to_string()),
            provider: value.run.as_ref().map(|run| run.provider.into()),
            run_status: value.run.as_ref().map(|run| run.status.into()),
            rollup_status: value.rollup_status.map(Into::into),
            newest_pending_approval_id: value.newest_pending_approval_id.map(|id| id.to_string()),
            restored_from: value.restored_from.map(|at| at.to_string()),
            handoff: value.handoff.map(|handoff| ConversationHandoff {
                moved: handoff.moved,
                to: match handoff.to {
                    Place::Cloud => MovePlace::Cloud,
                    Place::Mac => MovePlace::Mac,
                },
            }),
            preparing_dependencies: value.preparing_dependencies,
            environment_proposal: value
                .environment_proposal
                .map(|proposal| EnvironmentProposal {
                    repository: proposal.repository,
                    text: proposal.text,
                    sha256: proposal.sha256,
                    image: Some(proposal.image),
                }),
        }
    }
}

impl From<eevee_chat::choices::Choices> for AgentChoices {
    fn from(value: eevee_chat::choices::Choices) -> Self {
        Self {
            ai: match value.ai {
                eevee_chat::choices::Ai::Claude => ProviderId::Claude,
                eevee_chat::choices::Ai::Codex => ProviderId::Codex,
                eevee_chat::choices::Ai::Devin => ProviderId::Devin,
            },
            fetched_at: value.fetched_at,
            stale: value.stale,
            families: (value.families.into_iter())
                .map(|family| AgentModelFamily {
                    id: family.id,
                    label: family.label,
                    options: (family.options.into_iter())
                        .map(|option| AgentChoiceOption {
                            model: option.model,
                            effort: option.effort,
                            fast: option.fast,
                            label: option.label,
                            window: option.window,
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

impl From<Page<ConversationOverview>> for ConversationPage {
    fn from(value: Page<ConversationOverview>) -> Self {
        Self {
            items: value.items.into_iter().map(Into::into).collect(),
            next_cursor: value.next_cursor,
            cloud: CloudStatus::Off,
        }
    }
}

impl From<CoreRestoredWorktree> for RestoredWorktree {
    fn from(value: CoreRestoredWorktree) -> Self {
        match value {
            CoreRestoredWorktree::Kept => Self::Kept,
            CoreRestoredWorktree::Rebuilt => Self::Rebuilt,
            CoreRestoredWorktree::NotRebuilt { reason } => Self::NotRebuilt { reason },
        }
    }
}

impl From<Page<CoreArchivedConversation>> for ArchivedConversationPage {
    fn from(value: Page<CoreArchivedConversation>) -> Self {
        Self {
            items: value
                .items
                .into_iter()
                .map(|conversation| ArchivedConversation {
                    instance: Instance::Local,
                    id: conversation.id.to_string(),
                    title: conversation.title,
                    project_root: conversation
                        .project_root
                        .map(|path| path.to_string_lossy().into_owned()),
                    remote: conversation.remote.map(Into::into),
                    worktree_removed: conversation.worktree_removed,
                    worktree_kept_reason: conversation.worktree_kept_reason,
                })
                .collect(),
            next_cursor: value.next_cursor,
        }
    }
}

impl From<prompting_time_core::store::ConversationPath<ConversationOverview>> for ConversationPath {
    fn from(value: prompting_time_core::store::ConversationPath<ConversationOverview>) -> Self {
        Self {
            items: value.items.into_iter().map(Into::into).collect(),
            truncated: value.truncated,
            owner_conversation_id: value.owner_conversation_id.to_string(),
        }
    }
}

impl From<CoreRollupStatus> for RollupStatus {
    fn from(value: CoreRollupStatus) -> Self {
        match value {
            CoreRollupStatus::NeedsAttention => Self::NeedsAttention,
            CoreRollupStatus::Active => Self::Active,
            CoreRollupStatus::Failed => Self::Failed,
            CoreRollupStatus::Interrupted => Self::Interrupted,
            CoreRollupStatus::Completed => Self::Completed,
        }
    }
}

impl From<CoreTimelineEventKind> for TimelineItemKind {
    fn from(value: CoreTimelineEventKind) -> Self {
        match value {
            CoreTimelineEventKind::Message => Self::Message,
            CoreTimelineEventKind::Tool => Self::Tool,
            CoreTimelineEventKind::Progress => Self::Progress,
            CoreTimelineEventKind::Diagnostic => Self::Diagnostic,
            CoreTimelineEventKind::Lifecycle => Self::Lifecycle,
        }
    }
}

impl From<CoreMessageRole> for MessageRole {
    fn from(value: CoreMessageRole) -> Self {
        match value {
            CoreMessageRole::User => Self::User,
            CoreMessageRole::Assistant => Self::Assistant,
        }
    }
}

impl From<TimelineRecord> for TimelineItem {
    fn from(value: TimelineRecord) -> Self {
        Self {
            operation: value.operation.map(Into::into),
            id: value.event.id.to_string(),
            conversation_id: value.event.conversation_id.to_string(),
            run_id: value.event.run_id.to_string(),
            agent_id: value.event.agent_id.to_string(),
            sequence: value.event.sequence.to_string(),
            kind: value.event.kind.into(),
            presentation: value.presentation.into(),
            role: value.event.role.map(Into::into),
            content: value.event.content,
            content_bytes: value.content_bytes.to_string(),
            truncated: value.content_truncated,
            provider: value.provider.into(),
        }
    }
}

impl From<CoreTimelinePresentation> for TimelinePresentation {
    fn from(value: CoreTimelinePresentation) -> Self {
        match value {
            CoreTimelinePresentation::Normal => Self::Normal,
            CoreTimelinePresentation::Notice => Self::Notice,
            CoreTimelinePresentation::Failure => Self::Failure,
            CoreTimelinePresentation::Telemetry => Self::Telemetry,
        }
    }
}

impl From<Page<TimelineRecord>> for DiagnosticsPage {
    fn from(value: Page<TimelineRecord>) -> Self {
        Self {
            items: value.items.into_iter().map(Into::into).collect(),
            next_cursor: value.next_cursor,
        }
    }
}

impl From<CoreTimelineSnapshot> for TimelinePage {
    fn from(value: CoreTimelineSnapshot) -> Self {
        Self {
            active_compaction: value.active_compaction.map(|activity| CompactionActivity {
                run_id: activity.run_id.to_string(),
                agent_id: activity.agent_id.to_string(),
                provider: activity.provider.into(),
            }),
            items: value.events.items.into_iter().map(Into::into).collect(),
            next_cursor: value.events.next_cursor,
            approvals: value.approvals.items.into_iter().map(Into::into).collect(),
            approvals_truncated: value.approvals.truncated,
            approvals_next_cursor: value.approvals.next_cursor,
        }
    }
}

impl From<CoreEventDetail> for EventDetailSnapshot {
    fn from(value: CoreEventDetail) -> Self {
        Self {
            operation: value.operation.map(Into::into),
            id: value.id.to_string(),
            content: value.content,
            content_bytes: value.content_bytes.to_string(),
            truncated: value.truncated,
        }
    }
}

impl From<prompting_time_core::tool_operation::ToolOperationStatus> for ToolOperationStatus {
    fn from(value: prompting_time_core::tool_operation::ToolOperationStatus) -> Self {
        use prompting_time_core::tool_operation::ToolOperationStatus as Core;
        match value {
            Core::Running => Self::Running,
            Core::Succeeded => Self::Succeeded,
            Core::Failed => Self::Failed,
            Core::Interrupted => Self::Interrupted,
            Core::Unknown => Self::Unknown,
        }
    }
}

impl From<prompting_time_core::tool_operation::ToolOperationSummary> for ToolOperationSummary {
    fn from(value: prompting_time_core::tool_operation::ToolOperationSummary) -> Self {
        Self {
            status: value.status.into(),
            has_details: value.has_details,
            detail_revision: value.detail_revision.to_string(),
            duration_ms: value.duration_ms.map(|value| value.to_string()),
            exit_code: value.exit_code,
            truncated: value.truncated,
            conflicted: value.conflicted,
        }
    }
}

impl From<prompting_time_core::tool_operation::ToolOperationDetail>
    for ToolOperationDetailSnapshot
{
    fn from(value: prompting_time_core::tool_operation::ToolOperationDetail) -> Self {
        let operation = value.operation.bounded();
        Self {
            title: operation.title,
            status: operation.status.into(),
            input: operation.input,
            output: operation.output,
            error: operation.error,
            context: operation.context,
            duration_ms: operation.duration_ms.map(|value| value.to_string()),
            exit_code: operation.exit_code,
            truncated: operation.truncated,
            conflicted: operation.conflicted,
            detail_revision: value.revision.to_string(),
        }
    }
}

impl From<CoreRunStatus> for RunStatus {
    fn from(value: CoreRunStatus) -> Self {
        match value {
            CoreRunStatus::Queued => Self::Queued,
            CoreRunStatus::Running => Self::Running,
            CoreRunStatus::Waiting => Self::Waiting,
            CoreRunStatus::Completed => Self::Completed,
            CoreRunStatus::Interrupted => Self::Interrupted,
            CoreRunStatus::Failed => Self::Failed,
        }
    }
}

impl From<ApprovalResponse> for CoreApprovalResponse {
    fn from(value: ApprovalResponse) -> Self {
        match value {
            ApprovalResponse::Approved => Self::Approved,
            ApprovalResponse::Denied => Self::Denied,
            ApprovalResponse::Answer(answer) => Self::Answer(answer),
            ApprovalResponse::Answers(answers) => Self::Answers(answers),
        }
    }
}

impl From<prompting_time_core::store::ApprovalSummary> for ApprovalSnapshot {
    fn from(value: prompting_time_core::store::ApprovalSummary) -> Self {
        Self {
            id: value.id.to_string(),
            run_id: value.run_id.to_string(),
            agent_id: value.agent_id.to_string(),
            provider: value.provider.into(),
            operation: truncate_utf8(value.operation, 256),
            scope: truncate_utf8(value.scope, 512),
            status: value.status.into(),
            response_pending: value.response_pending,
            agent_path: value.agent_path,
            agent_path_truncated: value.agent_path_truncated,
        }
    }
}

impl From<prompting_time_core::store::ApprovalPage> for ApprovalPage {
    fn from(value: prompting_time_core::store::ApprovalPage) -> Self {
        Self {
            items: value.items.into_iter().map(Into::into).collect(),
            next_cursor: value.next_cursor,
        }
    }
}

impl ApprovalDetailSnapshot {
    pub(crate) fn from_core(value: CoreApprovalDetail) -> Self {
        const MAX_DETAIL_BYTES: usize = 256 * 1024;
        let mut detail = Self {
            id: value.id.to_string(),
            status: value.status.into(),
            response_pending: value.response_pending,
            agent_path: value.agent_path,
            agent_path_truncated: value.agent_path_truncated,
            operation: value.operation,
            scope: value.scope,
            input: value.input.map(|input| UserInputRequest {
                questions: input
                    .questions
                    .into_iter()
                    .map(|question| UserInputQuestion {
                        id: question.id,
                        header: question.header,
                        question: question.question,
                        options: question.options.map(|options| {
                            options
                                .into_iter()
                                .map(|option| UserInputOption {
                                    label: option.label,
                                    description: option.description,
                                })
                                .collect()
                        }),
                        is_other: question.is_other,
                        is_secret: question.is_secret,
                    })
                    .collect(),
                auto_resolution_ms: input.auto_resolution_ms.map(|value| value.to_string()),
            }),
            details: value.details.map(Into::into),
            question_count: value.question_count,
            truncated: value.truncated,
        };
        if serde_json::to_vec(&detail).is_ok_and(|encoded| encoded.len() > MAX_DETAIL_BYTES) {
            detail.operation = truncate_utf8(detail.operation, 256);
            detail.scope = truncate_utf8(detail.scope, 512);
            detail.input = None;
            detail.details = None;
            detail.truncated = true;
        }
        detail
    }
}

impl From<prompting_time_core::store::ApprovalQuestionPreview> for ApprovalQuestionPreview {
    fn from(value: prompting_time_core::store::ApprovalQuestionPreview) -> Self {
        Self {
            id: value.id,
            header: value.header,
            question: value.question,
            options: value.options.map(|options| {
                options
                    .into_iter()
                    .map(|option| UserInputOption {
                        label: option.label,
                        description: option.description,
                    })
                    .collect()
            }),
            is_other: value.is_other,
            is_secret: value.is_secret,
            truncated: value.truncated,
        }
    }
}

impl From<prompting_time_core::store::ApprovalQuestionPage> for ApprovalQuestionPage {
    fn from(value: prompting_time_core::store::ApprovalQuestionPage) -> Self {
        Self {
            items: value.items.into_iter().map(Into::into).collect(),
            total_count: value.total_count,
            next_cursor: value.next_cursor,
        }
    }
}

fn truncate_utf8(mut value: String, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value.truncate(end);
    value
}

impl From<CoreApprovalStatus> for ApprovalStatus {
    fn from(value: CoreApprovalStatus) -> Self {
        match value {
            CoreApprovalStatus::Pending => Self::Pending,
            CoreApprovalStatus::Approved => Self::Approved,
            CoreApprovalStatus::Denied => Self::Denied,
            CoreApprovalStatus::Answered => Self::Answered,
            CoreApprovalStatus::Cancelled => Self::Cancelled,
            CoreApprovalStatus::Failed => Self::Failed,
        }
    }
}

impl From<CoreApprovalRequestDetails> for ApprovalDetails {
    fn from(value: CoreApprovalRequestDetails) -> Self {
        match value {
            CoreApprovalRequestDetails::CommandExecution { command, cwd } => {
                Self::CommandExecution { command, cwd }
            }
            CoreApprovalRequestDetails::NetworkAccess {
                host,
                protocol,
                command,
                cwd,
            } => Self::NetworkAccess {
                host,
                protocol,
                command,
                cwd,
            },
            CoreApprovalRequestDetails::FileChange {
                changes,
                grant_root,
                reason,
            } => Self::FileChange {
                changes: changes
                    .into_iter()
                    .map(|change| FileChange {
                        path: change.path,
                        change: change.change.into(),
                    })
                    .collect(),
                grant_root,
                reason,
            },
            CoreApprovalRequestDetails::PermissionProfile { cwd, profile } => {
                let file_system = profile.file_system;
                Self::PermissionProfile {
                    cwd,
                    profile: PermissionProfile {
                        entries: file_system.as_ref().and_then(|permissions| {
                            permissions.entries.as_ref().map(|entries| {
                                entries
                                    .iter()
                                    .cloned()
                                    .map(|entry| PermissionEntry {
                                        access: entry.access.into(),
                                        path: entry.path.into(),
                                    })
                                    .collect()
                            })
                        }),
                        glob_scan_max_depth: file_system
                            .as_ref()
                            .and_then(|permissions| permissions.glob_scan_max_depth)
                            .map(|value| value.to_string()),
                        read: file_system
                            .as_ref()
                            .and_then(|permissions| permissions.read.clone()),
                        write: file_system
                            .as_ref()
                            .and_then(|permissions| permissions.write.clone()),
                        network_enabled: profile.network.and_then(|network| network.enabled),
                    },
                }
            }
        }
    }
}

impl From<CoreFileChangeKind> for FileChangeKind {
    fn from(value: CoreFileChangeKind) -> Self {
        match value {
            CoreFileChangeKind::Add => Self::Add,
            CoreFileChangeKind::Delete => Self::Delete,
            CoreFileChangeKind::Update { move_path } => Self::Update { move_path },
        }
    }
}

impl From<CoreFileSystemAccess> for FileSystemAccess {
    fn from(value: CoreFileSystemAccess) -> Self {
        match value {
            CoreFileSystemAccess::Read => Self::Read,
            CoreFileSystemAccess::Write => Self::Write,
            CoreFileSystemAccess::Deny => Self::Deny,
        }
    }
}

impl From<CoreFileSystemPath> for FileSystemPath {
    fn from(value: CoreFileSystemPath) -> Self {
        match value {
            CoreFileSystemPath::Path { path } => Self::Path { path },
            CoreFileSystemPath::GlobPattern { pattern } => Self::GlobPattern { pattern },
            CoreFileSystemPath::Special { value } => Self::Special {
                value: value.into(),
            },
        }
    }
}

impl From<CoreSpecialPath> for SpecialPath {
    fn from(value: CoreSpecialPath) -> Self {
        match value {
            CoreSpecialPath::Root => Self::Root,
            CoreSpecialPath::Minimal => Self::Minimal,
            CoreSpecialPath::ProjectRoots { subpath } => Self::ProjectRoots { subpath },
            CoreSpecialPath::Tmpdir => Self::Tmpdir,
            CoreSpecialPath::SlashTmp => Self::SlashTmp,
            CoreSpecialPath::Unknown { path, subpath } => Self::Unknown { path, subpath },
        }
    }
}

impl From<CoreWorkspaceSnapshot> for WorkspaceSnapshot {
    fn from(value: CoreWorkspaceSnapshot) -> Self {
        Self {
            mode: match value.mode {
                CoreWorkspaceMode::Projectless => WorkspaceMode::Projectless,
                CoreWorkspaceMode::Direct => WorkspaceMode::Direct,
                CoreWorkspaceMode::Isolated => WorkspaceMode::Isolated,
            },
            changes: value
                .changes
                .into_iter()
                .map(|change| WorkspaceChange {
                    kind: match change.kind {
                        CoreWorkspaceChangeKind::Present => WorkspaceChangeKind::Present,
                        CoreWorkspaceChangeKind::Added => WorkspaceChangeKind::Added,
                        CoreWorkspaceChangeKind::Modified => WorkspaceChangeKind::Modified,
                        CoreWorkspaceChangeKind::Deleted => WorkspaceChangeKind::Deleted,
                        CoreWorkspaceChangeKind::Renamed => WorkspaceChangeKind::Renamed,
                        CoreWorkspaceChangeKind::Copied => WorkspaceChangeKind::Copied,
                        CoreWorkspaceChangeKind::Untracked => WorkspaceChangeKind::Untracked,
                        CoreWorkspaceChangeKind::Conflicted => WorkspaceChangeKind::Conflicted,
                    },
                    relative_path: change.relative_path,
                })
                .collect(),
            truncated: value.truncated,
        }
    }
}

impl From<CoreInspectorSnapshot> for InspectorSnapshot {
    fn from(value: CoreInspectorSnapshot) -> Self {
        let cleanup = match value.cleanup {
            CoreCleanupEligibility::Eligible => CleanupSnapshot {
                eligible: true,
                blocker: None,
            },
            CoreCleanupEligibility::Blocked(blocker) => CleanupSnapshot {
                eligible: false,
                blocker: Some(blocker.into()),
            },
        };
        Self {
            workspace: value.workspace.into(),
            execution_path: value.execution_path.to_string_lossy().into_owned(),
            owned_worktree: value.owned_worktree,
            cleanup,
            current_run: value.run.map(|run| CurrentRunSnapshot {
                id: run.id.to_string(),
                provider: run.provider.into(),
                status: run.status.into(),
            }),
            routing: value.routing.map(routing_snapshot),
            handoff: value.handoff,
            active_descendant_count: u32::try_from(value.active_descendant_count)
                .unwrap_or(u32::MAX),
        }
    }
}

impl From<prompting_time_core::store::RunAuditPage> for RunAuditPage {
    fn from(value: prompting_time_core::store::RunAuditPage) -> Self {
        Self {
            items: value
                .items
                .into_iter()
                .map(|run| RunAuditSummarySnapshot {
                    id: run.id.to_string(),
                    provider: run.provider.into(),
                    status: run.status.into(),
                    reason: run.reason.map(Into::into),
                    routing_truncated: run.routing_truncated,
                    has_handoff: run.has_handoff,
                })
                .collect(),
            next_cursor: value.next_cursor,
        }
    }
}

impl From<prompting_time_core::store::RunAuditDetailRecord> for RunAuditDetailSnapshot {
    fn from(value: prompting_time_core::store::RunAuditDetailRecord) -> Self {
        Self {
            thinking_decision: value.thinking_decision.into(),
            thinking_configuration: value.thinking_configuration.map(Into::into),
            id: value.id.to_string(),
            provider: value.provider.into(),
            status: value.status.into(),
            routing: value.routing.map(routing_snapshot),
            reason: value.reason.map(Into::into),
            routing_truncated: value.routing_truncated,
            handoff: value.handoff,
            handoff_truncated: value.handoff_truncated,
        }
    }
}

impl From<ContextBudget> for prompting_time_core::context_budget::ContextBudget {
    fn from(value: ContextBudget) -> Self {
        match value {
            ContextBudget::ProviderDefault => Self::ProviderDefault,
            ContextBudget::Tokens { tokens } => Self::Tokens { tokens },
        }
    }
}

impl From<prompting_time_core::context_budget::ContextBudget> for ContextBudget {
    fn from(value: prompting_time_core::context_budget::ContextBudget) -> Self {
        match value {
            prompting_time_core::context_budget::ContextBudget::ProviderDefault => {
                Self::ProviderDefault
            }
            prompting_time_core::context_budget::ContextBudget::Tokens { tokens } => {
                Self::Tokens { tokens }
            }
        }
    }
}

impl From<ThinkingPreference> for prompting_time_core::thinking::ThinkingPreference {
    fn from(value: ThinkingPreference) -> Self {
        match value {
            ThinkingPreference::Auto => Self::Auto,
            ThinkingPreference::ProviderDefault => Self::ProviderDefault,
            ThinkingPreference::Manual { level } => Self::Manual { level },
        }
    }
}

impl From<prompting_time_core::thinking::ThinkingPreference> for ThinkingPreference {
    fn from(value: prompting_time_core::thinking::ThinkingPreference) -> Self {
        match value {
            prompting_time_core::thinking::ThinkingPreference::Auto => Self::Auto,
            prompting_time_core::thinking::ThinkingPreference::ProviderDefault => {
                Self::ProviderDefault
            }
            prompting_time_core::thinking::ThinkingPreference::Manual { level } => {
                Self::Manual { level }
            }
        }
    }
}

impl From<prompting_time_core::thinking::ThinkingDecision> for ThinkingDecision {
    fn from(value: prompting_time_core::thinking::ThinkingDecision) -> Self {
        Self {
            preference: value.preference.into(),
            requested_effort: value.requested_effort,
            reason: value.reason,
        }
    }
}

impl From<prompting_time_core::thinking::ThinkingConfiguration> for ThinkingConfiguration {
    fn from(value: prompting_time_core::thinking::ThinkingConfiguration) -> Self {
        Self {
            model: value.model,
            supported_efforts: value.supported_efforts,
            configured_effort: value.configured_effort,
        }
    }
}

fn routing_snapshot(routing: prompting_time_core::router::RoutingDecision) -> RoutingSnapshot {
    let capabilities = provider_capabilities(&routing.required_capabilities);
    RoutingSnapshot {
        provider: routing.provider.into(),
        profile: match routing.profile {
            CoreRoutingProfile::Balanced => RoutingProfile::Balanced,
            CoreRoutingProfile::BestFit => RoutingProfile::BestFit,
            CoreRoutingProfile::UsageBalance => RoutingProfile::UsageBalance,
        },
        reason: routing.reason.into(),
        task_kind: routing.task_kind.into(),
        override_provider: routing.override_provider.map(Into::into),
        eligible_providers: routing
            .eligible_providers
            .into_iter()
            .map(Into::into)
            .collect(),
        required_capabilities: capabilities,
        evaluations: routing.evaluations.into_iter().map(Into::into).collect(),
        rationale: routing.rationale.into_iter().map(Into::into).collect(),
        explanation: routing.explanation,
    }
}

impl From<CoreWorkspaceBlocker> for CleanupBlocker {
    fn from(value: CoreWorkspaceBlocker) -> Self {
        match value {
            CoreWorkspaceBlocker::NotOwned => Self::NotOwned,
            CoreWorkspaceBlocker::MissingWorktree => Self::MissingWorktree,
            CoreWorkspaceBlocker::ModifiedTrackedFiles => Self::ModifiedTrackedFiles,
            CoreWorkspaceBlocker::UntrackedFiles => Self::UntrackedFiles,
            CoreWorkspaceBlocker::UniqueCommits => Self::UniqueCommits,
            CoreWorkspaceBlocker::ActiveProcess => Self::ActiveProcess,
        }
    }
}

impl From<CoreRoutingReason> for RoutingReason {
    fn from(value: CoreRoutingReason) -> Self {
        match value {
            CoreRoutingReason::ManualOverride => Self::ManualOverride,
            CoreRoutingReason::ConfiguredDefault => Self::ConfiguredDefault,
            CoreRoutingReason::RequiredCapabilities => Self::RequiredCapabilities,
            CoreRoutingReason::Continuity => Self::Continuity,
            CoreRoutingReason::OnlyEligibleProvider => Self::OnlyEligibleProvider,
            CoreRoutingReason::LeastUsed => Self::LeastUsed,
            CoreRoutingReason::DeterministicTieBreak => Self::DeterministicTieBreak,
            CoreRoutingReason::SafeFallback => Self::SafeFallback,
        }
    }
}

impl From<CoreTaskKind> for TaskKind {
    fn from(value: CoreTaskKind) -> Self {
        match value {
            CoreTaskKind::Implementation => Self::Implementation,
            CoreTaskKind::Review => Self::Review,
            CoreTaskKind::Research => Self::Research,
            CoreTaskKind::General => Self::General,
        }
    }
}

impl From<CoreProviderCapability> for ProviderCapability {
    fn from(value: CoreProviderCapability) -> Self {
        match value {
            CoreProviderCapability::Streaming => Self::Streaming,
            CoreProviderCapability::Steering => Self::Steering,
            CoreProviderCapability::DeferredApproval => Self::DeferredApproval,
            CoreProviderCapability::Interruption => Self::Interruption,
            CoreProviderCapability::Resume => Self::Resume,
            CoreProviderCapability::ChildAgents => Self::ChildAgents,
        }
    }
}

impl From<CoreProviderEvaluation> for ProviderEvaluation {
    fn from(value: CoreProviderEvaluation) -> Self {
        Self {
            provider: value.provider.into(),
            eligible: value.eligible,
            blockers: value.blockers.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<CoreRoutingBlocker> for RoutingBlocker {
    fn from(value: CoreRoutingBlocker) -> Self {
        match value {
            CoreRoutingBlocker::Unavailable(reason) => Self::Unavailable(reason.into()),
            CoreRoutingBlocker::MissingCapability(capability) => {
                Self::MissingCapability(capability.into())
            }
            CoreRoutingBlocker::NotReported => Self::NotReported,
        }
    }
}

impl From<CoreProviderUnavailability> for ProviderUnavailability {
    fn from(value: CoreProviderUnavailability) -> Self {
        match value {
            CoreProviderUnavailability::NotInstalled => Self::NotInstalled,
            CoreProviderUnavailability::UnsupportedVersion => Self::UnsupportedVersion,
            CoreProviderUnavailability::Unauthenticated => Self::Unauthenticated,
            CoreProviderUnavailability::Unhealthy => Self::Unhealthy,
            CoreProviderUnavailability::QuotaBlocked => Self::QuotaBlocked,
        }
    }
}

impl From<CoreProviderRank> for ProviderRank {
    fn from(value: CoreProviderRank) -> Self {
        Self {
            provider: value.provider.into(),
            recent_root_runs: value.recent_root_runs.to_string(),
            stable_order: value.stable_order,
        }
    }
}

impl From<CoreRoutingCriterion> for RoutingCriterion {
    fn from(value: CoreRoutingCriterion) -> Self {
        match value {
            CoreRoutingCriterion::ManualOverride { provider } => Self::ManualOverride {
                provider: provider.into(),
            },
            CoreRoutingCriterion::EligibleProviders { providers } => Self::EligibleProviders {
                providers: providers.into_iter().map(Into::into).collect(),
            },
            CoreRoutingCriterion::RequiredCapabilities { capabilities } => {
                Self::RequiredCapabilities {
                    capabilities: provider_capabilities(&capabilities),
                }
            }
            CoreRoutingCriterion::Continuity { provider } => Self::Continuity {
                provider: provider.into(),
            },
            CoreRoutingCriterion::RankedCandidates { candidates } => Self::RankedCandidates {
                candidates: candidates.into_iter().map(Into::into).collect(),
            },
            CoreRoutingCriterion::SafeFallback { from, to } => Self::SafeFallback {
                from: from.into(),
                to: to.into(),
            },
        }
    }
}

impl From<StateError> for CommandError {
    fn from(error: StateError) -> Self {
        match error {
            StateError::Unavailable => Self {
                code: "startup-unavailable".into(),
                message: "Prompting Time application services are unavailable.".to_owned(),
                action: Some(
                    "Resolve the startup diagnostic and restart Prompting Time.".to_owned(),
                ),
            },
            StateError::PluginsUnavailable => Self {
                code: "plugins-unavailable".into(),
                message: "Plugins are unavailable in this session.".to_owned(),
                action: Some(
                    "Resolve any startup diagnostic and restart Prompting Time.".to_owned(),
                ),
            },
            StateError::ExecutionUnavailable { variable } => Self {
                code: "execution-unavailable".into(),
                message: format!(
                    "Prompting Time can't find eevee's config: {variable} isn't an absolute path."
                ),
                action: None,
            },
        }
    }
}

impl From<PluginSource> for CorePluginSource {
    fn from(source: PluginSource) -> Self {
        match source {
            PluginSource::Release { url, sha256 } => Self::Release { url, sha256 },
            PluginSource::Archive { path, sha256 } => Self::Archive {
                path: PathBuf::from(path),
                sha256,
            },
            PluginSource::Folder { path } => Self::Folder {
                path: PathBuf::from(path),
            },
        }
    }
}

impl From<CorePluginSource> for PluginSource {
    fn from(source: CorePluginSource) -> Self {
        match source {
            CorePluginSource::Release { url, sha256 } => Self::Release { url, sha256 },
            CorePluginSource::Archive { path, sha256 } => Self::Archive {
                path: path.display().to_string(),
                sha256,
            },
            CorePluginSource::Folder { path } => Self::Folder {
                path: path.display().to_string(),
            },
        }
    }
}

impl From<CoreNeed> for PluginNeed {
    fn from(need: CoreNeed) -> Self {
        match need {
            CoreNeed::MachineStorage => Self::MachineStorage,
            CoreNeed::ForgeKey => Self::ForgeKey,
        }
    }
}

impl From<PluginNeed> for CoreNeed {
    fn from(need: PluginNeed) -> Self {
        match need {
            PluginNeed::MachineStorage => Self::MachineStorage,
            PluginNeed::ForgeKey => Self::ForgeKey,
        }
    }
}

/// An install's `access`, as the plugin host takes it: None to ask the user.
pub(crate) fn access(
    access: Option<&[PluginNeed]>,
) -> Option<std::collections::BTreeSet<CoreNeed>> {
    access.map(|needs| needs.iter().copied().map(CoreNeed::from).collect())
}

impl From<CoreAccessQuestion> for PluginAccessQuestion {
    fn from(question: CoreAccessQuestion) -> Self {
        Self {
            name: question.name,
            title: question.title,
            version: question.version,
            replaces: question.replaces,
            asks: question.asks.into_iter().map(Into::into).collect(),
            own_user: question.own_user,
        }
    }
}

impl From<CorePluginSnapshot> for PluginSnapshot {
    fn from(snapshot: CorePluginSnapshot) -> Self {
        let manifest = snapshot.manifest;
        let needs = manifest.needs();
        let grants = snapshot
            .grants
            .into_iter()
            .map(|grant| PluginGrant {
                need: grant.need.into(),
                granted_at: grant.granted_at.to_string(),
                last_used: grant.last_used.map(|at| at.to_string()),
            })
            .collect();
        Self {
            needs: needs.into_iter().map(Into::into).collect(),
            grants,
            own_user: snapshot.own_user,
            held: (snapshot.held.0 > 0).then(|| PluginHeld {
                count: u32::try_from(snapshot.held.0).unwrap_or(u32::MAX),
                bytes: snapshot.held.1.to_string(),
            }),
            page_url: crate::plugin_pages::page_url(&manifest.name, manifest.page.file_name()),
            open_urls: manifest.page.open_urls,
            name: manifest.name,
            title: manifest.title,
            version: manifest.version,
            description: manifest.description,
            source: snapshot.source.into(),
            folder: snapshot.folder.display().to_string(),
            state_folder: snapshot.state_folder.display().to_string(),
            settings_schema: snapshot.settings_schema,
            actions: manifest
                .actions
                .into_iter()
                .map(|action| PluginAction {
                    name: action.name,
                    title: action.title,
                    description: action.description,
                    confirm: action.confirm,
                })
                .collect(),
            prerequisites: snapshot
                .prerequisites
                .into_iter()
                .map(|prerequisite| PluginPrerequisite {
                    command: prerequisite.command,
                    purpose: prerequisite.purpose,
                    needed: prerequisite.needed,
                    path: prerequisite.path.map(|path| path.display().to_string()),
                })
                .collect(),
            settings_error: snapshot.settings_error,
            process: match snapshot.process {
                CorePluginProcess::Started { pid } => PluginProcess::Started { pid },
                CorePluginProcess::RunningElsewhere { pid } => {
                    PluginProcess::RunningElsewhere { pid }
                }
                CorePluginProcess::NotRunning { exit } => PluginProcess::NotRunning {
                    exit: exit.map(|exit| PluginExit {
                        code: exit.code,
                        output: exit.output,
                    }),
                },
            },
            status: manifest.status.map(|status| PluginStatusConfig {
                format: status.format,
                groups: status
                    .groups
                    .into_iter()
                    .map(|group| PluginStatusGroup {
                        id: group.id,
                        title: group.title,
                        needs_you: group.needs_you,
                        order: group.order,
                    })
                    .collect(),
                item_actions: status.item_actions,
            }),
        }
    }
}

impl From<PluginActionRequest> for CoreActionRequest {
    fn from(request: PluginActionRequest) -> Self {
        Self {
            plugin: request.plugin,
            action: request.action,
            args: request.args,
            confirmed_fingerprint: request.confirmed_fingerprint,
        }
    }
}

impl From<CoreActionOutput> for PluginActionResult {
    fn from(output: CoreActionOutput) -> Self {
        Self {
            exit_code: output.exit_code,
            stdout: output.stdout,
            stdout_truncated: output.stdout_truncated,
            stderr: output.stderr,
            fingerprint: output.fingerprint,
            preview: output.preview,
        }
    }
}

impl From<CorePluginLog> for PluginLog {
    fn from(log: CorePluginLog) -> Self {
        Self {
            path: log.path.display().to_string(),
            text: log.text,
            truncated: log.truncated,
        }
    }
}

impl From<PluginError> for CommandError {
    fn from(error: PluginError) -> Self {
        let (code, message, action) = match error {
            PluginError::InvalidRequest(message) => ("invalid-request", message, None),
            PluginError::Download(detail) => (
                "plugin-download-failed",
                format!("The plugin could not be downloaded: {detail}"),
                Some("Check the release URL and the network, then retry."),
            ),
            PluginError::ChecksumMismatch { expected, actual } => (
                "plugin-checksum-mismatch",
                format!(
                    "The archive's SHA-256 is {actual}, not the expected {expected}, so nothing was installed."
                ),
                Some("Check the SHA-256 published with the release."),
            ),
            PluginError::Archive(detail) => (
                "plugin-archive-invalid",
                format!("The plugin archive could not be unpacked: {detail}"),
                None,
            ),
            PluginError::Manifest(error) => (
                "plugin-manifest-invalid",
                format!("The plugin's manifest is invalid: {error}"),
                None,
            ),
            PluginError::UnknownPlugin(name) => (
                "not-found",
                format!("No plugin named {name} is installed."),
                Some("Refresh the plugin list."),
            ),
            PluginError::UnknownAction { plugin, action } => (
                "not-found",
                format!("{plugin} has no action named {action}."),
                None,
            ),
            PluginError::MissingFingerprint(action) => (
                "plugin-protocol-error",
                format!("{action} printed no fingerprint, so there is nothing to confirm."),
                None,
            ),
            PluginError::PreviewTooLarge(action) => (
                "plugin-protocol-error",
                format!(
                    "{action} printed more than Prompting Time reads, so there is nothing to confirm."
                ),
                None,
            ),
            PluginError::MissingPreview(action) => (
                "plugin-protocol-error",
                format!(
                    "{action} saved no request Prompting Time can show, so there is nothing to confirm."
                ),
                None,
            ),
            PluginError::StartedElsewhere { plugin, pid } => (
                "plugin-started-elsewhere",
                format!(
                    "{plugin} runs as process {pid}, which Prompting Time did not start, so Prompting Time leaves it running."
                ),
                Some("Stop it where it was started, such as in its terminal."),
            ),
            PluginError::Quitting => (
                "shutting-down",
                "Prompting Time is quitting.".to_owned(),
                None,
            ),
            PluginError::UnlimitedActionRuns { plugin, action } => (
                "plugin-busy",
                format!(
                    "{plugin}'s {action} is running with no time limit, so Prompting Time won't wait for it to end before installing."
                ),
                Some("Install it again once that action ends."),
            ),
            PluginError::TimedOut { action, seconds } => (
                "plugin-timed-out",
                format!("{action} took longer than {seconds} s and was stopped."),
                None,
            ),
            PluginError::UserRefused { plugin, reason } => (
                "plugin-user-refused",
                format!(
                    "{plugin} runs as a user of its own here, which isn't ready, so Prompting Time ran nothing: {reason}"
                ),
                None,
            ),
            PluginError::Io { context, source } => (
                "plugin-io-error",
                format!("Prompting Time {context}: {source}"),
                None,
            ),
        };
        Self {
            code: code.into(),
            message,
            action: action.map(str::to_owned),
        }
    }
}

impl From<PageFileError> for CommandError {
    fn from(error: PageFileError) -> Self {
        let code = match error {
            PageFileError::Outside(_) => crate::plugin_pages::OUTSIDE_PAGE_FOLDER,
            _ => "not-found",
        };
        Self {
            code: code.into(),
            message: error.to_string(),
            action: None,
        }
    }
}

impl From<AppError> for CommandError {
    fn from(error: AppError) -> Self {
        match error {
            AppError::UnsupportedConversationControl { .. } => Self {
                code: "conversation-control-unavailable".into(),
                message: "This provider exposes recorded child activity, not an independently controllable chat.".to_owned(),
                action: None,
            },
            AppError::Thinking(error) => invalid_request(&error.to_string()),
            AppError::ContextBudget(error) => invalid_request(&error.to_string()),
            AppError::RunConversationMismatch { .. } => invalid_request(
                "The run does not belong to the selected conversation.",
            ),
            AppError::EmptySubmission => invalid_request("The message and command identifier are required."),
            AppError::MessageTooLarge { .. } => invalid_request("The message is too large."),
            AppError::InvalidApprovalQuestion => {
                invalid_request("The approval response contains an unknown question.")
            }
            AppError::StaleApproval { .. } => Self {
                code: "stale-approval".into(),
                message: "This approval request is no longer pending.".to_owned(),
                action: Some("Refresh the conversation before responding again.".to_owned()),
            },
            AppError::Store(error) => store_error(error),
            AppError::Routing(error) => routing_error(error),
            AppError::Runtime(error) => runtime_error(error),
            AppError::Workspace(error) => workspace_error(error),
            AppError::Handoff(error) => handoff_error(error),
            AppError::WorktreeNotRebuilt(_) => Self {
                code: "worktree-not-rebuilt".into(),
                message: error.to_string(),
                action: None,
            },
            AppError::FolderTasksRefused => Self {
                code: "folder-tasks-refused".into(),
                message: error.to_string(),
                action: Some("Start the task on a repo, or with no folder.".to_owned()),
            },
            AppError::RepoTasksOnCloud => Self {
                code: "repo-tasks-on-cloud".into(),
                message: error.to_string(),
                action: Some("Start it on the cloud instance.".to_owned()),
            },
            AppError::InvalidRemote(_) => Self {
                code: "invalid-repo".into(),
                message: error.to_string(),
                action: Some("Name the repo as owner/name, and a branch or none.".to_owned()),
            },
            AppError::EnvironmentProposal(_) => Self {
                code: "environment-proposal".into(),
                message: error.to_string(),
                action: Some("Look at the task again.".to_owned()),
            },
            AppError::EnvironmentSync(_) => Self {
                code: "environment-sync".into(),
                message: error.to_string(),
                action: None,
            },
            AppError::InvalidModelChoice => invalid_request(&error.to_string()),
            AppError::ModelChoices(_) => Self {
                code: "model-choices".into(),
                message: error.to_string(),
                action: Some("Check that the CLI is installed and signed in, then refresh.".to_owned()),
            },
            AppError::ConversationPersistence { .. } => Self {
                code: "storage-error".into(),
                message: "The conversation could not be saved; its prepared workspace was retained or safely rolled back.".to_owned(),
                action: Some("Inspect the workspace before retrying.".to_owned()),
            },
        }
    }
}

fn invalid_request(message: &str) -> CommandError {
    CommandError {
        code: "invalid-request".into(),
        message: message.to_owned(),
        action: None,
    }
}

fn store_error(error: StoreError) -> CommandError {
    match error {
        StoreError::InvalidPageLimit(_) | StoreError::InvalidCursor => {
            invalid_request("The requested page is invalid.")
        }
        StoreError::NotFound { entity, .. } => CommandError {
            code: "not-found".into(),
            message: format!("The requested {entity} was not found."),
            action: Some("Refresh the conversation and retry.".to_owned()),
        },
        StoreError::ConversationArchived(_) => CommandError {
            code: "conversation-archived".into(),
            message: "The conversation is archived.".to_owned(),
            action: None,
        },
        StoreError::ConversationBusy(_) => CommandError {
            code: "conversation-busy".into(),
            message: "The conversation already has an active turn.".to_owned(),
            action: Some("Wait for or interrupt the active turn before submitting.".to_owned()),
        },
        StoreError::CommandConflict { .. } => CommandError {
            code: "command-conflict".into(),
            message: "That command identifier belongs to a different request.".to_owned(),
            action: Some("Retry with a new command identifier.".to_owned()),
        },
        StoreError::MoveRefused(refusal) => move_refused(refusal),
        _ => CommandError {
            code: "storage-error".into(),
            message: "Prompting Time could not update its local conversation data.".to_owned(),
            action: Some("Retry once; if the problem persists, restart Prompting Time.".to_owned()),
        },
    }
}

/// Why a chat can't move, or takes no turn while it moves or after it moved.
fn move_refused(refusal: MoveRefusal) -> CommandError {
    let place = |place: Place| match place {
        Place::Cloud => "the cloud",
        Place::Mac => "the Mac",
    };
    let (code, message, action) = match refusal {
        MoveRefusal::Moving(to) => (
            "conversation-moving",
            format!(
                "This chat is moving to {}, so it takes nothing new until the move ends.",
                place(to)
            ),
            None,
        ),
        MoveRefusal::Moved(to) => (
            "conversation-moved",
            format!("This chat moved to {}.", place(to)),
            Some("Continue it there."),
        ),
        MoveRefusal::NotStarted => (
            "move-refused",
            "This chat hasn't run in its folder or on its repo yet, so there's nothing of it to \
             move."
                .to_owned(),
            Some("Start it where you want it to run."),
        ),
        MoveRefusal::NotMovable => (
            "move-refused",
            "Only a chat that isn't archived or a sub-agent's can move.".to_owned(),
            None,
        ),
        MoveRefusal::TurnRunning => (
            "move-refused",
            "This chat has a turn running, so it can't move yet.".to_owned(),
            Some("Wait for the turn to end, or stop it, then move the chat."),
        ),
        MoveRefusal::Devin => (
            "move-refused",
            "Devin chats can't move: Devin keeps every chat in one shared database, so one chat \
             can't be packed alone."
                .to_owned(),
            None,
        ),
        MoveRefusal::AlreadyHere => (
            "move-refused",
            "This chat is already on the instance it would move to.".to_owned(),
            None,
        ),
    };
    CommandError {
        code: code.into(),
        message,
        action: action.map(str::to_owned),
    }
}

/// A turn no provider could take. When a provider it could have gone to isn't signed in, the
/// message says which to sign in to, as the Slack bot's "sign in to <cli>" does.
fn routing_error(error: RoutingError) -> CommandError {
    let blocked = match &error {
        RoutingError::RequestedProviderUnavailable { provider, blockers } => {
            vec![(*provider, blockers)]
        }
        RoutingError::NoEligibleProviders { evaluations } => evaluations
            .iter()
            .map(|evaluation| (evaluation.provider, &evaluation.blockers))
            .collect(),
        _ => Vec::new(),
    };
    let signed_out = blocked
        .into_iter()
        .filter(|(_, blockers)| {
            blockers.contains(&CoreRoutingBlocker::Unavailable(
                CoreProviderUnavailability::Unauthenticated,
            ))
        })
        .map(|(provider, _)| provider.display_name().to_lowercase())
        .collect::<Vec<_>>();
    let message = if signed_out.is_empty() {
        "No eligible provider is currently available for this request.".to_owned()
    } else {
        format!("Sign in to {}, then try again.", signed_out.join(" or "))
    };
    CommandError {
        code: "provider-unavailable".into(),
        message,
        action: Some("Check provider diagnostics or choose another provider.".to_owned()),
    }
}

fn runtime_error(error: RuntimeError) -> CommandError {
    match error {
        RuntimeError::Store(error) => store_error(error),
        RuntimeError::RunQueueFull { .. } | RuntimeError::CommandQueueFull { .. } => CommandError {
            code: "queue-full".into(),
            message: "The local run queue is full.".to_owned(),
            action: Some("Wait for or interrupt an active run, then retry.".to_owned()),
        },
        RuntimeError::ApprovalResponseTooLarge { .. } => {
            invalid_request("The approval response is too large.")
        }
        RuntimeError::UnknownRun(_) | RuntimeError::UnknownApproval { .. } => CommandError {
            code: "not-found".into(),
            message: "The requested active operation was not found.".to_owned(),
            action: Some("Refresh the conversation and retry.".to_owned()),
        },
        RuntimeError::MissingAdapter(_) => routing_error(RoutingError::NoEligibleProviders {
            evaluations: Vec::new(),
        }),
        _ => CommandError {
            code: "runtime-error".into(),
            message: "The provider operation could not be completed.".to_owned(),
            action: Some("Inspect provider diagnostics and the conversation timeline.".to_owned()),
        },
    }
}

fn workspace_error(_: WorkspaceError) -> CommandError {
    CommandError {
        code: "workspace-error".into(),
        message: "The workspace operation could not be completed safely.".to_owned(),
        action: Some(
            "Inspect the selected directory and its Git state before retrying.".to_owned(),
        ),
    }
}

fn handoff_error(_: HandoffError) -> CommandError {
    CommandError {
        code: "handoff-error".into(),
        message: "A bounded provider handoff could not be prepared.".to_owned(),
        action: Some("Shorten the request or conversation objective, then retry.".to_owned()),
    }
}

impl From<CoreExecutionSettings> for ExecutionSettings {
    fn from(settings: CoreExecutionSettings) -> Self {
        Self {
            default: settings.default,
            products: settings
                .products
                .into_iter()
                .map(|product| ExecutionProductSettings {
                    section: product.section,
                    title: product.title,
                    default: product.default,
                    jobs: product
                        .jobs
                        .into_iter()
                        .map(|job| ExecutionJob {
                            key: job.key,
                            label: job.label,
                            provider: job.provider,
                            editable: job.editable,
                        })
                        .collect(),
                    settings: product
                        .settings
                        .into_iter()
                        .map(|setting| ExecutionTextSetting {
                            key: setting.key,
                            label: setting.label,
                            value: setting.value,
                        })
                        .collect(),
                    shares_with: product.shares_with,
                })
                .collect(),
            providers: settings.providers.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<CoreProviderEntry> for ExecutionProvider {
    fn from(provider: CoreProviderEntry) -> Self {
        Self {
            name: provider.name,
            title: provider.title,
            version: provider.version,
            needs_key: provider.needs_key,
            installed: provider.installed,
            configured: provider.configured,
            runs_other_program: provider.runs_other_program,
            forge_key_set: provider.forge_key_set,
        }
    }
}

impl From<SaveExecutionSettingsRequest> for CoreExecutionSettingsChange {
    fn from(request: SaveExecutionSettingsRequest) -> Self {
        Self {
            changes: request
                .changes
                .into_iter()
                .map(|change| match change {
                    ExecutionSettingChange::Default { provider } => {
                        CoreSettingChange::Default(provider)
                    }
                    ExecutionSettingChange::Job {
                        section,
                        job,
                        provider,
                    } => CoreSettingChange::Job {
                        section,
                        job,
                        provider,
                    },
                    ExecutionSettingChange::ProductDefault { section, provider } => {
                        CoreSettingChange::ProductDefault { section, provider }
                    }
                    ExecutionSettingChange::Setting {
                        section,
                        key,
                        value,
                    } => CoreSettingChange::Setting {
                        section,
                        key,
                        value,
                    },
                })
                .collect(),
        }
    }
}

impl From<ProviderSource> for CorePluginSource {
    fn from(source: ProviderSource) -> Self {
        match source {
            ProviderSource::Release { url, sha256 } => Self::Release { url, sha256 },
            ProviderSource::Archive { path, sha256 } => Self::Archive {
                path: PathBuf::from(path),
                sha256,
            },
        }
    }
}

impl From<ExecutionError> for CommandError {
    fn from(error: ExecutionError) -> Self {
        let (code, action) = match &error {
            ExecutionError::Invalid(_) => ("execution-invalid-request", None),
            ExecutionError::Config(_) => (
                "execution-config-error",
                Some("Fix the eevee config file, then try again."),
            ),
            ExecutionError::Download(_) => (
                "execution-download-failed",
                Some("Check the release URL and the network, then retry."),
            ),
            ExecutionError::ChecksumMismatch { .. } => (
                "execution-checksum-mismatch",
                Some("Check the SHA-256 published with the release."),
            ),
            ExecutionError::Archive(_) => ("execution-archive-invalid", None),
            ExecutionError::Manifest(_) => ("execution-manifest-invalid", None),
            ExecutionError::NotInstalled(_) => (
                "execution-not-installed",
                Some("Install the provider, or choose another for its jobs."),
            ),
            ExecutionError::NoAnswer { .. } => ("execution-no-answer", None),
            ExecutionError::Failed { .. } => ("execution-provider-failed", None),
            ExecutionError::Quitting => ("shutting-down", None),
            ExecutionError::Io { .. } => ("execution-io-error", None),
        };
        let message = match error {
            ExecutionError::ChecksumMismatch { expected, actual } => format!(
                "The archive's SHA-256 is {actual}, not the expected {expected}, so nothing was installed."
            ),
            ExecutionError::Io { context, source } => format!("Prompting Time {context}: {source}"),
            other => sentence(&other.to_string()),
        };
        Self {
            code: code.into(),
            message,
            action: action.map(str::to_owned),
        }
    }
}

/// `text` with a capital first letter and a closing period, as the window shows messages.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let mut sentence: String = chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default();
    if !sentence.ends_with(['.', '!', '?']) {
        sentence.push('.');
    }
    sentence
}
