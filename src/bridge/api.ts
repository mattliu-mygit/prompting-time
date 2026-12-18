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
  RestoredConversation,
  RestoredWorktree,
  SteerRunRequest,
  SubmissionSnapshot,
  SubmitMessageRequest,
  SetThinkingPreferenceRequest,
  SetContextBudgetRequest,
  TimelinePage,
  DiagnosticsPage,
  RunAuditPage,
  RunAuditDetailSnapshot,
  InstallPluginRequest,
  MenuBarCommand,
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

async function submitCall<T>(command: string, args: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (error) {
    if (isCommandError(error)) throw decodeError(error);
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

export function listConversations(request: ListConversationsRequest): Promise<ConversationPage> {
  return call("list_conversations", { request });
}

export function loadConversation(request: LoadConversationRequest): Promise<ConversationSummary> {
  return call("load_conversation", { request });
}

export function loadTimeline(request: LoadTimelineRequest): Promise<TimelinePage> {
  return call("load_timeline", { request });
}

export function loadDiagnostics(request: LoadTimelineRequest): Promise<DiagnosticsPage> {
  return call("load_diagnostics", { request });
}

export function listChildConversations(request: ListChildConversationsRequest): Promise<ConversationPage> {
  return call("list_child_conversations", { request });
}

export function loadConversationPath(request: LoadConversationRequest): Promise<ConversationPath> {
  return call("load_conversation_path", { request });
}

export function loadEventDetail(request: LoadEventDetailRequest): Promise<EventDetailSnapshot> {
  return call("load_event_detail", { request });
}

export function loadApprovals(request: LoadApprovalsRequest): Promise<ApprovalPage> {
  return call("load_approvals", { request });
}

export function loadApprovalDetail(
  request: LoadApprovalDetailRequest,
): Promise<ApprovalDetailSnapshot> {
  return call("load_approval_detail", { request });
}

export function loadApprovalQuestions(
  request: LoadApprovalQuestionsRequest,
): Promise<ApprovalQuestionPage> {
  return call("load_approval_questions", { request });
}

export function createConversation(request: CreateConversationRequest): Promise<ConversationSummary> {
  return call("create_conversation", { request });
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

export function submitMessage(request: SubmitMessageRequest): Promise<SubmissionSnapshot> {
  return submitCall("submit_message", { request });
}

export function setThinkingPreference(request: SetThinkingPreferenceRequest): Promise<void> {
  return call("set_thinking_preference", { request });
}

export function setContextBudget(request: SetContextBudgetRequest): Promise<void> {
  return call("set_context_budget", { request });
}

export function steerRun(request: SteerRunRequest): Promise<void> {
  return call("steer_run", { request });
}

export function respondToApproval(request: RespondToApprovalRequest): Promise<void> {
  return call("respond_to_approval", { request });
}

export function interruptRun(request: InterruptRunRequest): Promise<void> {
  return call("interrupt_run", { request });
}

export function archiveConversation(request: ArchiveConversationRequest): Promise<void> {
  return call("archive_conversation", { request });
}

export function listArchivedConversations(request: ListConversationsRequest): Promise<ArchivedConversationPage> {
  return call("list_archived_conversations", { request });
}

export function restoreConversation(request: RestoreConversationRequest): Promise<RestoredConversation> {
  return call("restore_conversation", { request });
}

export function rebuildWorktree(request: RebuildWorktreeRequest): Promise<RestoredWorktree> {
  return call("rebuild_worktree", { request });
}

export function inspectWorkspace(request: InspectWorkspaceRequest): Promise<InspectorSnapshot> {
  return call("inspect_workspace", { request });
}

export function inspectProject(request: InspectProjectRequest): Promise<ProjectPathSnapshot> {
  return call("inspect_project", { request });
}

export function listRunAudits(request: ListRunAuditsRequest): Promise<RunAuditPage> {
  return call("list_run_audits", { request });
}

export function loadRunAudit(request: LoadRunAuditRequest): Promise<RunAuditDetailSnapshot> {
  return call("load_run_audit", { request });
}

export function listPlugins(): Promise<PluginSnapshot[]> {
  return call("list_plugins");
}

export function installPlugin(request: InstallPluginRequest): Promise<PluginSnapshot> {
  return call("install_plugin", { request });
}

/** Runs a plugin's action; `onProgress` gets each step the action writes to its progress file while it runs. */
export function pluginRequest(request: PluginActionRequest, onProgress?: (step: string) => void): Promise<PluginActionResult> {
  return call("plugin_request", { request, progress: new Channel<string>(onProgress) });
}

export function savePluginSettings(request: SavePluginSettingsRequest): Promise<PluginActionResult> {
  return call("save_plugin_settings", { request });
}

/** Opens the URL in the user's browser with Tauri's opener, which the app's capability allows for https. */
export function openUrl(url: string): Promise<void> {
  return call("plugin:opener|open_url", { url });
}

/**
 * Opens an image or PDF in a plugin's state folder in the Mac's default app for it, such as
 * Preview; the command refuses a file outside the folders the manifest's page.open_files names.
 */
export function openPluginFile(request: OpenPluginFileRequest): Promise<void> {
  return call("open_plugin_file", { request });
}

export function stopPlugin(request: PluginNameRequest): Promise<PluginSnapshot> {
  return call("stop_plugin", { request });
}

export function startPlugin(request: PluginNameRequest): Promise<PluginSnapshot> {
  return call("start_plugin", { request });
}

export function readPluginLog(request: PluginNameRequest): Promise<PluginLog> {
  return call("read_plugin_log", { request });
}

/** Where agent work runs, as eevee's config and providers folder say now. */
export function loadExecutionSettings(): Promise<ExecutionSettings> {
  return call("load_execution_settings");
}

/** Makes every change or none, and returns the settings as saved. */
export function saveExecutionSettings(request: SaveExecutionSettingsRequest): Promise<ExecutionSettings> {
  return call("save_execution_settings", { request });
}

export function installExecutionProvider(request: InstallExecutionProviderRequest): Promise<ExecutionProvider> {
  return call("install_execution_provider", { request });
}

/** Resolves when the provider's check passes; rejects with its reason, or after 60 seconds without an answer. */
export function checkExecutionProvider(request: ExecutionProviderRequest): Promise<void> {
  return call("check_execution_provider", { request });
}

/** Sends the key once to the provider's set-key; Prompting Time keeps no copy, so clear the field after. */
export function setExecutionProviderKey(request: SetExecutionProviderKeyRequest): Promise<void> {
  return call("set_execution_provider_key", { request });
}

export async function listenToAppEvents(handler: (event: AppEvent) => void): Promise<() => void> {
  return listen<AppEvent>(APP_EVENT_NAME, ({ payload }) => handler(payload));
}

export function updateMenuBar(request: UpdateMenuBarRequest): Promise<void> {
  return call("update_menu_bar", { request });
}

/** Calls the handler with each choice in the menu bar extra that the window carries out. */
export async function listenToMenuBar(handler: (command: MenuBarCommand) => void): Promise<() => void> {
  return listen<MenuBarCommand>(MENU_BAR_EVENT_NAME, ({ payload }) => handler(payload));
}
