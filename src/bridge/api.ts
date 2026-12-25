import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open, type OpenDialogOptions } from "@tauri-apps/plugin-dialog";
import type {
  AppEvent,
  ApprovalDetailSnapshot,
  ApprovalPage,
  ApprovalQuestionPage,
  ArchiveConversationRequest,
  ArchivedConversationPage,
  BootstrapSnapshot,
  CommandError,
  ConversationPage,
  ConversationPath,
  ConversationSummary,
  CreateConversationRequest,
  InspectWorkspaceRequest,
  Instance,
  InspectProjectRequest,
  ProjectPathSnapshot,
  InspectorSnapshot,
  InterruptRunRequest,
  ListConversationsRequest,
  LoadConversationRequest,
  ListChildConversationsRequest,
  LoadApprovalDetailRequest,
  LoadApprovalQuestionsRequest,
  LoadApprovalsRequest,
  LoadEventDetailRequest,
  LoadTimelineRequest,
  ListRunAuditsRequest,
  LoadRunAuditRequest,
  EventDetailSnapshot,
  RespondToApprovalRequest,
  RestoreConversationRequest,
  RebuildWorktreeRequest,
  AnswerEnvironmentProposalRequest,
  RestoredConversation,
  RestoredWorktree,
  SteerRunRequest,
  SubmissionSnapshot,
  SubmitMessageRequest,
  SetThinkingPreferenceRequest,
  SetContextBudgetRequest,
  SetModelChoiceRequest,
  SetRoutingProfileRequest,
  ListModelChoicesRequest,
  AgentChoices,
  TimelinePage,
  DiagnosticsPage,
  RunAuditPage,
  RunAuditDetailSnapshot,
  InstallPluginRequest,
  PluginInstall,
  PluginAccessRequest,
  UploadPluginRequest,
  MenuBarCommand,
  Appearance,
  CloudLocation,
  CloudSetup,
  OpenPluginFileRequest,
  PluginActionRequest,
  PluginActionResult,
  PluginLog,
  PluginNameRequest,
  PluginSnapshot,
  SavePluginSettingsRequest,
  UpdateMenuBarRequest,
  ExecutionSettings,
  SaveExecutionSettingsRequest,
  InstallExecutionProviderRequest,
  ExecutionProvider,
  ExecutionProviderRequest,
  SetExecutionProviderKeyRequest,
  BackupSummary,
  BackupContents,
  LoadBackupRequest,
  RestoreBackupRequest,
  MoveConversationRequest,
  RestoreOutcome,
  EnvironmentFileCopy,
  EnvironmentSyncReport,
  SecretsView,
  SaveSecretSourceRequest,
  SetSecretValueRequest,
  SecretNameRequest,
  DeleteSecretRequest,
  SecretApproval,
} from "./types";

const APP_EVENT_NAME = "prompting-time://app-event";
const MENU_BAR_EVENT_NAME = "prompting-time://menu-bar";

export class BridgeError extends Error {
  readonly code: string;
  readonly action: string | null;

  constructor(code: string, message: string, action: string | null) {
    super(message);
    this.name = "BridgeError";
    this.code = code;
    this.action = action;
  }
}

function isCommandError(value: unknown): value is CommandError {
  if (typeof value !== "object" || value === null) return false;
  const error = value as Record<string, unknown>;
  return typeof error.code === "string"
    && typeof error.message === "string"
    && (typeof error.action === "string" || error.action === null);
}

function decodeError(error: unknown): BridgeError {
  if (isCommandError(error)) {
    return new BridgeError(error.code, error.message, error.action);
  }
  return new BridgeError(
    "internal",
    "Prompting Time could not complete the request.",
    null,
  );
}

async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return args === undefined
      ? await invoke<T>(command)
      : await invoke<T>(command, args);
  } catch (error) {
    throw decodeError(error);
  }
}

/** A request to the instance that owns its task, which the shell sends it to. */
export type Routed<T> = T & { instance: Instance };

function routedCall<T>(command: string, { instance, ...request }: Routed<object>): Promise<T> {
  return call(command, { instance, request });
}

async function submitCall<T>(command: string, args: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (error) {
    // The shell's code for a call the cloud instance took but never answered.
    if (isCommandError(error) && error.code !== "outcome-unknown") throw decodeError(error);
    throw new BridgeError(
      "outcome-unknown",
      "Prompting Time could not confirm whether the message was accepted.",
      "Retry this logical send.",
    );
  }
}

export function getBootstrap(): Promise<BootstrapSnapshot> {
  return call("bootstrap");
}

/** The root chats of the instance the app is in: on the Mac, both instances' in one list; in the cloud, the cloud's only. */
export function listConversations(request: Routed<ListConversationsRequest>): Promise<ConversationPage> {
  return routedCall("list_conversations", request);
}

export function loadConversation(request: Routed<LoadConversationRequest>): Promise<ConversationSummary> {
  return routedCall("load_conversation", request);
}

export function loadTimeline(request: Routed<LoadTimelineRequest>): Promise<TimelinePage> {
  return routedCall("load_timeline", request);
}

export function loadDiagnostics(request: Routed<LoadTimelineRequest>): Promise<DiagnosticsPage> {
  return routedCall("load_diagnostics", request);
}

export function listChildConversations(request: Routed<ListChildConversationsRequest>): Promise<ConversationPage> {
  return routedCall("list_child_conversations", request);
}

export function loadConversationPath(request: Routed<LoadConversationRequest>): Promise<ConversationPath> {
  return routedCall("load_conversation_path", request);
}

export function loadEventDetail(request: Routed<LoadEventDetailRequest>): Promise<EventDetailSnapshot> {
  return routedCall("load_event_detail", request);
}

export function loadApprovals(request: Routed<LoadApprovalsRequest>): Promise<ApprovalPage> {
  return routedCall("load_approvals", request);
}

export function loadApprovalDetail(request: Routed<LoadApprovalDetailRequest>): Promise<ApprovalDetailSnapshot> {
  return routedCall("load_approval_detail", request);
}

export function loadApprovalQuestions(request: Routed<LoadApprovalQuestionsRequest>): Promise<ApprovalQuestionPage> {
  return routedCall("load_approval_questions", request);
}

export function createConversation(request: Routed<CreateConversationRequest>): Promise<ConversationSummary> {
  return routedCall("create_conversation", request);
}

/** Opens the native picker for one file or folder; null when the user cancels. */
async function pickPath(options: OpenDialogOptions & { multiple: false }, what: "folder" | "archive"): Promise<string | null> {
  try {
    return await open(options);
  } catch {
    throw new BridgeError(
      "folder-picker",
      `Prompting Time could not open the ${what} picker.`,
      `Try choosing the ${what} again.`,
    );
  }
}

export function pickProjectDirectory(): Promise<string | null> {
  return pickPath({ directory: true, multiple: false, title: "Choose a project folder" }, "folder");
}

export function pickPluginFolder(): Promise<string | null> {
  return pickPath({ directory: true, multiple: false, title: "Choose a plugin folder" }, "folder");
}

export function pickPluginArchive(): Promise<string | null> {
  return pickPath({
    directory: false,
    multiple: false,
    title: "Choose a plugin release archive",
    filters: [{ name: "Release archive", extensions: ["gz", "tgz"] }],
  }, "archive");
}

export function pickProviderArchive(): Promise<string | null> {
  return pickPath({
    directory: false,
    multiple: false,
    title: "Choose a provider release archive",
    filters: [{ name: "Release archive", extensions: ["gz", "tgz"] }],
  }, "archive");
}

export function submitMessage({ instance, ...request }: Routed<SubmitMessageRequest>): Promise<SubmissionSnapshot> {
  return submitCall("submit_message", { instance, request });
}

export function setThinkingPreference(request: Routed<SetThinkingPreferenceRequest>): Promise<void> {
  return routedCall("set_thinking_preference", request);
}

export function setContextBudget(request: Routed<SetContextBudgetRequest>): Promise<void> {
  return routedCall("set_context_budget", request);
}

export function setModelChoice(request: Routed<SetModelChoiceRequest>): Promise<void> {
  return routedCall("set_model_choice", request);
}

export function setRoutingProfile(request: Routed<SetRoutingProfileRequest>): Promise<void> {
  return routedCall("set_routing_profile", request);
}

/** The models and efforts `provider` offers on the instance named, whose CLIs its chats run. */
export function listModelChoices(request: Routed<ListModelChoicesRequest>): Promise<AgentChoices> {
  return routedCall("list_model_choices", request);
}

export function steerRun(request: Routed<SteerRunRequest>): Promise<void> {
  return routedCall("steer_run", request);
}

export function respondToApproval(request: Routed<RespondToApprovalRequest>): Promise<void> {
  return routedCall("respond_to_approval", request);
}

export function interruptRun(request: Routed<InterruptRunRequest>): Promise<void> {
  return routedCall("interrupt_run", request);
}

export function archiveConversation(request: Routed<ArchiveConversationRequest>): Promise<void> {
  return routedCall("archive_conversation", request);
}

export function listArchivedConversations(request: Routed<ListConversationsRequest>): Promise<ArchivedConversationPage> {
  return routedCall("list_archived_conversations", request);
}

export function restoreConversation(request: Routed<RestoreConversationRequest>): Promise<RestoredConversation> {
  return routedCall("restore_conversation", request);
}

export function rebuildWorktree(request: Routed<RebuildWorktreeRequest>): Promise<RestoredWorktree> {
  return routedCall("rebuild_worktree", request);
}

export function answerEnvironmentProposal(request: Routed<AnswerEnvironmentProposalRequest>): Promise<void> {
  return routedCall("answer_environment_proposal", request);
}

export function inspectWorkspace(request: Routed<InspectWorkspaceRequest>): Promise<InspectorSnapshot> {
  return routedCall("inspect_workspace", request);
}

export function inspectProject(request: InspectProjectRequest): Promise<ProjectPathSnapshot> {
  return call("inspect_project", { request });
}

export function listRunAudits(request: Routed<ListRunAuditsRequest>): Promise<RunAuditPage> {
  return routedCall("list_run_audits", request);
}

export function loadRunAudit(request: Routed<LoadRunAuditRequest>): Promise<RunAuditDetailSnapshot> {
  return routedCall("load_run_audit", request);
}

export function listPlugins({ instance }: { instance: Instance }): Promise<PluginSnapshot[]> {
  return call("list_plugins", { instance });
}

/** Installs a plugin, or, with `access` null, returns the question about its needs the user answers first. */
export function installPlugin(request: Routed<InstallPluginRequest>): Promise<PluginInstall> {
  return routedCall("install_plugin", request);
}

/** Gives a plugin one of the needs its manifest declares, from Settings → the plugin → Access. */
export function allowPluginAccess(request: Routed<PluginAccessRequest>): Promise<PluginSnapshot> {
  return routedCall("allow_plugin_access", request);
}

/** Takes back one of a plugin's needs the user allowed. */
export function removePluginAccess(request: Routed<PluginAccessRequest>): Promise<PluginSnapshot> {
  return routedCall("remove_plugin_access", request);
}

/** Uploads a release archive on this Mac to the cloud instance and installs it there, or returns its question as `installPlugin` does; `onProgress` gets each step, such as "Sent 2 of 5 parts". */
export function uploadPlugin(request: UploadPluginRequest, onProgress?: (step: string) => void): Promise<PluginInstall> {
  return call("upload_plugin", { request, progress: new Channel<string>(onProgress) });
}

/** Runs a plugin's action; `onProgress` gets each step the action writes to its progress file while it runs. */
export function pluginRequest({ instance, ...request }: Routed<PluginActionRequest>, onProgress?: (step: string) => void): Promise<PluginActionResult> {
  return call("plugin_request", { instance, request, progress: new Channel<string>(onProgress) });
}

export function savePluginSettings(request: Routed<SavePluginSettingsRequest>): Promise<PluginActionResult> {
  return routedCall("save_plugin_settings", request);
}

/** Opens the URL in the user's browser with Tauri's opener, which the app's capability allows for https. */
export function openUrl(url: string): Promise<void> {
  return call("plugin:opener|open_url", { url });
}

/**
 * Opens an image or PDF in a plugin's state folder in the Mac's default app for it, such as
 * Preview; the command refuses a file outside the folders the manifest's page.open_files names.
 */
export function openPluginFile(request: Routed<OpenPluginFileRequest>): Promise<void> {
  return routedCall("open_plugin_file", request);
}

export function stopPlugin(request: Routed<PluginNameRequest>): Promise<PluginSnapshot> {
  return routedCall("stop_plugin", request);
}

export function startPlugin(request: Routed<PluginNameRequest>): Promise<PluginSnapshot> {
  return routedCall("start_plugin", request);
}

export function readPluginLog(request: Routed<PluginNameRequest>): Promise<PluginLog> {
  return routedCall("read_plugin_log", request);
}

/** Where agent work runs, as eevee's config and providers folder say now. */
export function loadExecutionSettings({ instance }: { instance: Instance }): Promise<ExecutionSettings> {
  return call("load_execution_settings", { instance });
}

/** Makes every change or none, and returns the settings as saved. */
export function saveExecutionSettings(request: Routed<SaveExecutionSettingsRequest>): Promise<ExecutionSettings> {
  return routedCall("save_execution_settings", request);
}

export function installExecutionProvider(request: Routed<InstallExecutionProviderRequest>): Promise<ExecutionProvider> {
  return routedCall("install_execution_provider", request);
}

/** Resolves when the provider's check passes; rejects with its reason, or after 60 seconds without an answer. */
export function checkExecutionProvider(request: Routed<ExecutionProviderRequest>): Promise<void> {
  return routedCall("check_execution_provider", request);
}

/** Sends the key once to the provider's set-key; Prompting Time keeps no copy, so clear the field after. */
export function setExecutionProviderKey(request: Routed<SetExecutionProviderKeyRequest>): Promise<void> {
  return routedCall("set_execution_provider_key", request);
}

/** Downloads the cloud's tasks that finished since the last sync as a new backup on this Mac; null when none finished since. */
export function syncWithCloud(): Promise<BackupSummary | null> {
  return call("sync_with_cloud");
}

/** "Sync environment files": sends this Mac's eevee environment files to the cloud, which reports what it did with each. */
export function syncEnvironmentFiles(): Promise<EnvironmentSyncReport> {
  return call("sync_environment_files");
}

/** Replaces the cloud's files that differ from this Mac's, each naming the cloud's file it replaces, as the report showed it, or syncs a refused file without the setup secrets it names. */
export function replaceEnvironmentFiles(files: EnvironmentFileCopy[]): Promise<EnvironmentSyncReport> {
  return call("replace_environment_files", { files });
}

/** The cloud's secrets, each with whether this Mac approved its source; never a value. */
export function listSecrets(): Promise<SecretsView> {
  return call("list_secrets");
}

/** Adds a cloud secret, or changes its source and schedule; a source this Mac runs is approved here too. */
export function saveSecretSource(request: SaveSecretSourceRequest): Promise<void> {
  return call("save_secret_source", { request });
}

/** Saves a pasted value to Forge, through the cloud, which keeps no copy. */
export function setSecretValue(request: SetSecretValueRequest): Promise<void> {
  return call("set_secret_value", { request });
}

/** Runs a cloud refresher now, or makes a Mac's source due. */
export function refreshSecret(request: SecretNameRequest): Promise<void> {
  return call("refresh_secret", { request });
}

export function deleteSecret(request: DeleteSecretRequest): Promise<void> {
  return call("delete_secret", { request });
}

/** Approves a secret's source on this Mac, which then refreshes it when it's due. */
export function approveSecret(request: SecretApproval): Promise<void> {
  return call("approve_secret", { request });
}

/** "Manage it here": saves each of the file's setup secrets `names` as a cloud secret this Mac makes, approved here, makes it once, and syncs the cloud's copy naming each by its Forge name. */
export function manageEnvironmentSecrets(file: EnvironmentFileCopy, names: string[]): Promise<EnvironmentSyncReport> {
  return call("manage_environment_secrets", { file, names });
}

/** The backups on this Mac, newest first. */
export function listBackups(): Promise<BackupSummary[]> {
  return call("list_backups");
}

export function loadBackup(request: LoadBackupRequest): Promise<BackupContents> {
  return call("load_backup", { request });
}

/** Restores a backup's tasks as new tasks on this Mac; the cloud's stay as they are. */
export function restoreBackup(request: RestoreBackupRequest): Promise<RestoreOutcome> {
  return call("restore_backup", { request });
}

/** "Move to cloud" or "Move to Mac": the chat's copy where it moved, which owns it from then on. */
export function moveConversation(request: MoveConversationRequest): Promise<ConversationSummary> {
  return call("move_conversation", { request });
}

/** Calls off a chat's move that hasn't finished, unless the other instance already took it. */
export function cancelMove(request: { conversationId: string }): Promise<void> {
  return call("cancel_move", { request });
}

export async function listenToAppEvents(handler: (event: AppEvent) => void): Promise<() => void> {
  return listen<AppEvent>(APP_EVENT_NAME, ({ payload }) => handler(payload));
}

export function updateMenuBar(request: UpdateMenuBarRequest): Promise<void> {
  return call("update_menu_bar", { request });
}

/** The config file the Mac app reads the cloud instance from, and the instance it names. */
export function loadCloudSetup(): Promise<CloudSetup> {
  return call("load_cloud_setup");
}

/** Saves where the cloud instance is in the config file, for Prompting Time's next start. */
export function saveCloudSetup(location: CloudLocation): Promise<CloudSetup> {
  return call("save_cloud_setup", { location });
}

/** Checks the View menu's Appearance item the window shows. */
export function showAppearance(choice: Appearance): Promise<void> {
  return call("show_appearance", { choice });
}

/** Calls the handler with each choice in the menu bar extra that the window carries out. */
export async function listenToMenuBar(handler: (command: MenuBarCommand) => void): Promise<() => void> {
  return listen<MenuBarCommand>(MENU_BAR_EVENT_NAME, ({ payload }) => handler(payload));
}
