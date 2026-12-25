import { createSignal, onSettled, type Accessor } from "solid-js";
import { PLUGIN_ACTION_OUTPUT_LIMIT } from "../bridge/types";
import type { Routed } from "../bridge/api";
import { readRunInCloud, saveRunInCloud } from "./preferences";
import type {
  EnvironmentProposal,
  ArchivedConversationPage,
  BackupContents,
  BackupSummary,
  EnvironmentFileCopy,
  EnvironmentSyncReport,
  DeleteSecretRequest,
  SaveSecretSourceRequest,
  SecretApproval,
  SecretNameRequest,
  SecretsView,
  SetSecretValueRequest,
  LoadBackupRequest,
  RestoreBackupRequest,
  MoveDirection,
  RestoreOutcome,
  ConversationPath,
  RunStatus,
  AppEvent,
  ApprovalDetailSnapshot,
  ApprovalPage,
  ApprovalQuestionPage,
  BootstrapSnapshot,
  CloudStatus,
  ConversationPage,
  ConversationSummary,
  CreateConversationRequest,
  EventDetailSnapshot,
  InspectorSnapshot,
  Instance,
  ProviderId,
  RoutingProfile,
  AgentChoices,
  RunAuditDetailSnapshot,
  RunAuditPage,
  ProjectPathSnapshot,
  RespondToApprovalRequest,
  RestoredConversation,
  RestoredWorktree,
  SubmissionSnapshot,
  TimelinePage,
  DiagnosticsPage,
  ThinkingPreference,
  ContextBudget,
  InstallPluginRequest,
  PluginInstall,
  PluginNeed,
  UploadPluginRequest,
  PluginActionRequest,
  PluginActionResult,
  PluginLog,
  PluginSnapshot,
  PluginSource,
  MenuBarCommand,
  Appearance,
  CloudLocation,
  CloudSetup,
  SavePluginSettingsRequest,
  UpdateMenuBarRequest,
  ExecutionSettings,
  SaveExecutionSettingsRequest,
  InstallExecutionProviderRequest,
  ExecutionProvider,
  ExecutionProviderRequest,
  SetExecutionProviderKeyRequest,
} from "../bridge/types";

const PAGE_SIZE = 200;
const REFRESH_BATCH_SIZE = 8;
const CHILD_PAGE_SIZE = 20;
const ARCHIVED_PAGE_SIZE = 50;
const MAX_RETAINED_CHILDREN = 80;
const MAX_PAGES = 10_000;
const MAX_SEQUENCE = (1n << 64n) - 1n;
/** The action a plugin, such as Wooper, names `status`: it prints its status as JSON. */
const STATUS_ACTION = "status";
/**
 * While plugins keep changing, the plugin list, and each plugin's status, are read again at most
 * this often. A review writes its transcript several times a second, and each status read runs the
 * status action as a process; if that costs too much, read again only for changes to the files the
 * status reads.
 */
const PLUGIN_REFRESH_INTERVAL_MS = 2000;
/** The folder in a plugin's state folder whose `pid` says its start command runs (docs/plugin-contract.md). */
const RUN_LOCK = "run.lock";

export type EffectiveStatus = "idle" | RunStatus;
export type StatusFilter = "all" | EffectiveStatus;

export type AppApi = {
  getBootstrap(): Promise<BootstrapSnapshot>;
  listConversations(request: Routed<{ cursor: string | null; limit: number }>): Promise<ConversationPage>;
  loadConversation(request: Routed<{ conversationId: string }>): Promise<ConversationSummary>;
  listChildConversations(request: Routed<{ parentId: string; cursor: string | null; limit: number }>): Promise<ConversationPage>;
  loadConversationPath(request: Routed<{ conversationId: string }>): Promise<ConversationPath>;
  listenToAppEvents(handler: (event: AppEvent) => void): Promise<() => void>;
  loadTimeline(request: Routed<{ conversationId: string; cursor: string | null; limit: number }>): Promise<TimelinePage>;
  loadDiagnostics(request: Routed<{ conversationId: string; cursor: string | null; limit: number }>): Promise<DiagnosticsPage>;
  loadEventDetail(request: Routed<{ eventId: string }>): Promise<EventDetailSnapshot>;
  loadApprovals(request: Routed<{ conversationId: string; cursor: string | null; limit: number; kind: "pending" | "history" }>): Promise<ApprovalPage>;
  loadApprovalDetail(request: Routed<{ approvalId: string }>): Promise<ApprovalDetailSnapshot>;
  loadApprovalQuestions(request: Routed<{ approvalId: string; cursor: string | null; limit: number }>): Promise<ApprovalQuestionPage>;
  submitMessage(request: Routed<{ conversationId: string; text: string; providerOverride: ProviderId | null; commandId: string; thinking: ThinkingPreference; contextBudget: ContextBudget }>): Promise<SubmissionSnapshot>;
  setThinkingPreference(request: Routed<{ conversationId: string; preference: ThinkingPreference }>): Promise<void>;
  setContextBudget(request: Routed<{ conversationId: string; preference: ContextBudget }>): Promise<void>;
  setModelChoice(request: Routed<{ conversationId: string; provider: ProviderId; model: string | null }>): Promise<void>;
  setRoutingProfile(request: Routed<{ conversationId: string; routingProfile: RoutingProfile }>): Promise<void>;
  listModelChoices(request: Routed<{ provider: ProviderId; refresh: boolean }>): Promise<AgentChoices>;
  steerRun(request: Routed<{ conversationId: string; runId: string; text: string }>): Promise<void>;
  respondToApproval(request: Routed<RespondToApprovalRequest>): Promise<void>;
  interruptRun(request: Routed<{ conversationId: string; runId: string }>): Promise<void>;
  inspectWorkspace(request: Routed<{ conversationId: string }>): Promise<InspectorSnapshot>;
  inspectProject(request: { path: string }): Promise<ProjectPathSnapshot>;
  pickProjectDirectory(): Promise<string | null>;
  createConversation(request: Routed<CreateConversationRequest>): Promise<ConversationSummary>;
  archiveConversation(request: Routed<{ conversationId: string }>): Promise<void>;
  listArchivedConversations(request: Routed<{ cursor: string | null; limit: number }>): Promise<ArchivedConversationPage>;
  restoreConversation(request: Routed<{ conversationId: string }>): Promise<RestoredConversation>;
  rebuildWorktree(request: Routed<{ conversationId: string }>): Promise<RestoredWorktree>;
  answerEnvironmentProposal(request: Routed<{ repository: string; sha256: string; approve: boolean }>): Promise<void>;
  listRunAudits(request: Routed<{ conversationId: string; cursor: string | null; limit: number }>): Promise<RunAuditPage>;
  loadRunAudit(request: Routed<{ conversationId: string; runId: string }>): Promise<RunAuditDetailSnapshot>;
  listPlugins(request: { instance: Instance }): Promise<PluginSnapshot[]>;
  /** Installs a plugin, or, with `access` null, returns the question about its needs the user answers first. */
  installPlugin(request: Routed<InstallPluginRequest>): Promise<PluginInstall>;
  /** Takes back one of a plugin's needs the user allowed. */
  removePluginAccess(request: Routed<{ plugin: string; need: PluginNeed }>): Promise<PluginSnapshot>;
  allowPluginAccess(request: Routed<{ plugin: string; need: PluginNeed }>): Promise<PluginSnapshot>;
  /** Uploads an archive on this Mac to the cloud instance and installs it there, or returns its question as `installPlugin` does; `onProgress` gets each step, such as "Sent 2 of 5 parts". */
  uploadPlugin(request: UploadPluginRequest, onProgress?: (step: string) => void): Promise<PluginInstall>;
  /** Runs a plugin's action; `onProgress` gets each step the action reports while it runs, such as "Committing fix 2 of 4". */
  pluginRequest(request: Routed<PluginActionRequest>, onProgress?: (step: string) => void): Promise<PluginActionResult>;
  savePluginSettings(request: Routed<SavePluginSettingsRequest>): Promise<PluginActionResult>;
  /** Opens an https URL in the user's browser, for a plugin's page that may open it. */
  openUrl(url: string): Promise<void>;
  /** Opens an image or PDF in a plugin's state folder in the Mac's default app, for a plugin's page that may open it. */
  openPluginFile(request: Routed<{ plugin: string; path: string }>): Promise<void>;
  pickPluginFolder(): Promise<string | null>;
  pickPluginArchive(): Promise<string | null>;
  stopPlugin(request: Routed<{ plugin: string }>): Promise<PluginSnapshot>;
  startPlugin(request: Routed<{ plugin: string }>): Promise<PluginSnapshot>;
  readPluginLog(request: Routed<{ plugin: string }>): Promise<PluginLog>;
  updateMenuBar(request: UpdateMenuBarRequest): Promise<void>;
  showAppearance(choice: Appearance): Promise<void>;
  loadCloudSetup(): Promise<CloudSetup>;
  saveCloudSetup(location: CloudLocation): Promise<CloudSetup>;
  listenToMenuBar(handler: (command: MenuBarCommand) => void): Promise<() => void>;
  loadExecutionSettings(request: { instance: Instance }): Promise<ExecutionSettings>;
  saveExecutionSettings(request: Routed<SaveExecutionSettingsRequest>): Promise<ExecutionSettings>;
  installExecutionProvider(request: Routed<InstallExecutionProviderRequest>): Promise<ExecutionProvider>;
  checkExecutionProvider(request: Routed<ExecutionProviderRequest>): Promise<void>;
  setExecutionProviderKey(request: Routed<SetExecutionProviderKeyRequest>): Promise<void>;
  pickProviderArchive(): Promise<string | null>;
  syncWithCloud(): Promise<BackupSummary | null>;
  syncEnvironmentFiles(): Promise<EnvironmentSyncReport>;
  replaceEnvironmentFiles(files: EnvironmentFileCopy[]): Promise<EnvironmentSyncReport>;
  manageEnvironmentSecrets(file: EnvironmentFileCopy, names: string[]): Promise<EnvironmentSyncReport>;
  listSecrets(): Promise<SecretsView>;
  saveSecretSource(request: SaveSecretSourceRequest): Promise<void>;
  setSecretValue(request: SetSecretValueRequest): Promise<void>;
  refreshSecret(request: SecretNameRequest): Promise<void>;
  deleteSecret(request: DeleteSecretRequest): Promise<void>;
  approveSecret(request: SecretApproval): Promise<void>;
  listBackups(): Promise<BackupSummary[]>;
  loadBackup(request: LoadBackupRequest): Promise<BackupContents>;
  restoreBackup(request: RestoreBackupRequest): Promise<RestoreOutcome>;
  moveConversation(request: { conversationId: string; direction: MoveDirection; repoFolder?: string }): Promise<ConversationSummary>;
  cancelMove(request: { conversationId: string }): Promise<void>;
};

/** `AppApi`'s calls without `instance`, which the store fills in from the conversation they name, or with the instance the app is in. */
type Unrouted<T> = { [K in keyof T]: T[K] extends (request: Routed<infer R>, ...rest: infer A) => infer O ? (request: R, ...rest: A) => O : T[K] };

export type ConversationActions = Unrouted<Pick<
  AppApi,
  | "loadTimeline"
  | "loadDiagnostics"
  | "loadEventDetail"
  | "loadApprovals"
  | "loadApprovalDetail"
  | "loadApprovalQuestions"
  | "submitMessage"
  | "steerRun"
  | "respondToApproval"
  | "interruptRun"
  | "inspectWorkspace"
>>;

export type AppActions = ConversationActions & Unrouted<Pick<AppApi, "listRunAudits" | "loadRunAudit">>
  & Pick<AppStore, "moveConversation" | "cancelMove" | "pickProjectDirectory">;

/** What a plugin's screens run: its actions, saving its settings, opening a URL or file its page may open, and starting it for its page. */
export type PluginActions = Unrouted<Pick<AppApi, "pluginRequest" | "savePluginSettings" | "openUrl" | "openPluginFile" | "startPlugin">>;

/** What the Settings screen runs: reading and saving where agent work runs, and installing, checking, and keying providers. */
export type ExecutionActions = Unrouted<Pick<AppApi, "saveExecutionSettings" | "installExecutionProvider" | "checkExecutionProvider" | "setExecutionProviderKey">>
  & Pick<AppApi, "pickProviderArchive"> & { loadExecutionSettings(): Promise<ExecutionSettings> };

/** What Settings' Backups run: "Sync with cloud", and listing, opening and restoring the backups on this Mac, whichever instance the app is in. */
export type BackupActions = Pick<AppApi, "syncWithCloud" | "listBackups" | "loadBackup" | "restoreBackup">;

/** What Settings' Cloud reads and writes: where config.json says the cloud instance is. */
export type CloudSetupActions = Pick<AppApi, "loadCloudSetup" | "saveCloudSetup">;

/** What Settings' "Sync environment files" runs: sending this Mac's eevee environment files to the cloud, and replacing those that differ there, or syncing one without the setup secrets the cloud can't have, once confirmed. */
export type EnvironmentActions = Pick<AppApi, "syncEnvironmentFiles" | "replaceEnvironmentFiles" | "manageEnvironmentSecrets">;

/** What Settings' Secrets runs on the cloud's secrets, and approving a source on this Mac; and hearing when they change. */
export type SecretActions = Pick<AppApi, "listSecrets" | "saveSecretSource" | "setSecretValue" | "refreshSecret" | "deleteSecret" | "approveSecret">
  & Pick<AppStore, "onSecretsChange">;

/** What a background agent's controls run besides its actions: stop, start, its log, and its access. */
export type AgentControls = Pick<AppStore, "stopPlugin" | "startPlugin" | "readPluginLog" | "removePluginAccess" | "allowPluginAccess">;

/** Files changed in a plugin's state folder: their paths relative to it, or null for any of them. */
export type PluginFilesChange = Readonly<{ plugin: string; files: readonly string[] | null }>;

/** What a plugin's status action printed, read as JSON, or why it could not be read. */
export type PluginStatusRead = Readonly<{ value: unknown; error: null } | { value: null; error: string }>;

export type PluginsSnapshot = Readonly<{
  /** False until Prompting Time has listed its plugins once. */
  loaded: boolean;
  /** Why the plugins could not be listed, such as plugins being unavailable in this session. */
  error: string | null;
  /** Installed plugins by name, as list_plugins returns them. */
  items: readonly PluginSnapshot[];
  /** The status of each plugin that has a status action and can run it, by plugin name. */
  statuses: Readonly<Record<string, PluginStatusRead>>;
}>;

type DraftSubmission = Readonly<{
  pending: boolean;
  providerOverride: ProviderId | null;
  command: Readonly<{ id: string; text: string; provider: ProviderId | null; thinking: ThinkingPreference; contextBudget: ContextBudget }> | null;
  error: string | null;
}>;

export type ChildPageSnapshot = Readonly<{
  pages: readonly Readonly<{ cursor: string | null; ids: readonly string[]; order: number }>[];
  nextCursor: string | null;
  loading: boolean;
  error: string | null;
  evicted: boolean;
}>;

export type ComposerView = Readonly<{ choice: "auto" | ProviderId; preview: boolean }>;
export type SelectedPath = Readonly<{ ids: readonly string[]; truncated: boolean }>;

export type AppSnapshot = Readonly<{
  phase: "idle" | "loading" | "ready" | "error";
  error: string | null;
  bootstrap: BootstrapSnapshot | null;
  conversationsById: Readonly<Record<string, ConversationSummary>>;
  conversationIds: readonly string[];
  childPagesById: Readonly<Record<string, ChildPageSnapshot>>;
  expandedById: Readonly<Record<string, boolean>>;
  executionOwners: Readonly<Record<string, string>>;
  selectedPath: SelectedPath | null;
  selectedConversationId: string | null;
  statusFilter: StatusFilter;
  lastSequence: string | null;
  /** Whether the last list of chats included the cloud instance's, as the shell reported it. */
  cloud: CloudStatus;
  /**
   * The instance the app is in, which the left bar's "Run tasks in the cloud" switches: on the
   * Mac, the list has both instances' chats; in the cloud, the cloud's only. Plugins and where
   * their jobs run are always this instance's.
   */
  instance: Instance;
  /** Where this instance's jobs run, read with its plugins; null until read, or when it can't be. */
  execution: ExecutionSettings | null;
  conversationVersions: Readonly<Record<string, number>>;
  draftsById: Readonly<Record<string, Readonly<{ text: string }>>>;
  composerViewsById: Readonly<Record<string, ComposerView>>;
  submissionsById: Readonly<Record<string, DraftSubmission>>;
  thinkingSavesById: Readonly<Record<string, Readonly<{ pending: boolean; preference: ThinkingPreference | null; error: string | null }>>>;
  contextBudgetSavesById: Readonly<Record<string, Readonly<{ pending: boolean; preference: ContextBudget | null; error: string | null }>>>;
  /** Each provider's models and efforts as `loadModelChoices` last read them from the app's instance. */
  modelChoicesByProvider: Readonly<Partial<Record<ProviderId, AgentChoices>>>;
  plugins: PluginsSnapshot;
}>;

export type AppStore = {
  getSnapshot(): AppSnapshot;
  subscribe(listener: () => void): () => void;
  initialize(): Promise<void>;
  retry(): Promise<void>;
  dispose(): void;
  loadChildPage(parentId: string, restart?: boolean): Promise<void>;
  toggleConversation(conversationId: string): void;
  /** Creates the chat on the instance the request names, where it runs. */
  createConversation(request: Routed<CreateConversationRequest>): Promise<void>;
  archiveConversation(conversationId: string): Promise<void>;
  /** A page of archived chats, most recently archived first: on the Mac, the Mac's, then the cloud instance's while it is connected; in the cloud, the cloud's. The list starts in `instance`, the one the app is in unless named. */
  listArchivedConversations(cursor: string | null, instance?: Instance): Promise<ArchivedConversationPage>;
  /** Puts an archived chat back in the list, at its top, and says whether its worktree was removed while it was archived. */
  restoreConversation(conversationId: string, instance: Instance): Promise<RestoredConversation>;
  /** Switches the instance the app is in and remembers it on this device, then lists that instance's chats and plugins. */
  setInstance(instance: Instance): void;
  /** "Move to cloud" or "Move to Mac": the chat is read-only while it moves, then shows where it moved. A task on a repo moving to the Mac lands in a worktree of `repoFolder`, Matt's clone, when given. */
  moveConversation(conversationId: string, direction: MoveDirection, repoFolder?: string): Promise<void>;
  /** Calls off the chat's move, unless the other instance already took it, then reads the chat again. */
  cancelMove(conversationId: string): Promise<void>;
  /** Tries again to rebuild a restored chat's worktree, as the read-only composer's Try again does, then reads the chat again. */
  rebuildWorktree(conversationId: string): Promise<RestoredWorktree>;
  /** Approves or cancels the environment file proposed for a cloud task's repo, as the task shows it, then reads the task again. */
  answerEnvironmentProposal(conversationId: string, proposal: EnvironmentProposal, approve: boolean): Promise<void>;
  inspectProject(path: string): Promise<ProjectPathSnapshot>;
  pickProjectDirectory(): Promise<string | null>;
  selectConversation(conversationId: string): Promise<void>;
  setComposerView(conversationId: string, patch: Partial<ComposerView>): void;
  setStatusFilter(filter: StatusFilter): void;
  refreshConversation(conversationId: string): void;
  setDraft(conversationId: string, text: string): void;
  resetDraftCommand(conversationId: string): void;
  setThinkingPreference(conversationId: string, preference: ThinkingPreference): Promise<void>;
  setContextBudget(conversationId: string, preference: ContextBudget): Promise<void>;
  /** Saves the model the conversation runs on `provider` from its next turn there, a running turn keeping its own; null takes the provider back to its configured model. A refusal is thrown. */
  setModelChoice(conversationId: string, provider: ProviderId, model: string | null): Promise<void>;
  /** Saves how Auto picks the provider for the conversation's next turns. A refusal is thrown. */
  setRoutingProfile(conversationId: string, profile: RoutingProfile): Promise<void>;
  /** Reads `provider`'s models and efforts from the app's instance, with `refresh` from its CLI now, and keeps them in `modelChoicesByProvider`; a list that can't be read is thrown and the kept one stays. */
  loadModelChoices(provider: ProviderId, refresh: boolean): Promise<AgentChoices>;
  submitDraft(conversationId: string, providerOverride: ProviderId | null, runId: string | null): Promise<boolean>;
  /**
   * Installs a plugin and adds it to the list, with `access`, the needs the user allowed; null, before
   * the user is asked, returns the question about the plugin's needs instead when it has one. The
   * error of a refused install is thrown.
   */
  installPlugin(source: PluginSource, access: PluginNeed[] | null): Promise<PluginInstall>;
  /** Uploads an archive on this Mac to the cloud instance and installs it there, as `installPlugin` does; the error of a refused upload is thrown. */
  uploadPlugin(request: UploadPluginRequest, onProgress: (step: string) => void): Promise<PluginInstall>;
  pickPluginFolder(): Promise<string | null>;
  pickPluginArchive(): Promise<string | null>;
  /** Calls the listener with each change to a plugin's state folder, until the returned function is called. */
  onPluginFilesChange(listener: (change: PluginFilesChange) => void): () => void;
  /** Calls the listener each time the cloud's secrets may have changed, until the returned function is called. */
  onSecretsChange(listener: () => void): () => void;
  /** Stops the copy of a plugin Prompting Time started; a refusal, such as for a copy started elsewhere, is thrown. */
  stopPlugin(name: string): Promise<void>;
  /** Starts a stopped or exited plugin unless something keeps it from starting, which its snapshot then shows. */
  startPlugin(name: string): Promise<void>;
  /** The end of what a plugin's start command printed since Prompting Time last started it. */
  readPluginLog(name: string): Promise<PluginLog>;
  /** Takes back one of a plugin's needs the user allowed, from its Access list; a refusal is thrown. */
  removePluginAccess(name: string, need: PluginNeed): Promise<void>;
  /** Gives plugin `name` one of the needs its manifest declares, from Settings → the plugin → Access. */
  allowPluginAccess(name: string, need: PluginNeed): Promise<void>;
  /** Reads plugin `name`'s status again, as after a change in its state folder, after one of its actions ran: an action changes only its plugin's status, not the list. */
  refreshPluginStatus(name: string): void;
  /** Shows the request in the menu bar extra once a listener hears its choices (`onMenuBarCommand`); until then the latest request waits. An unchanged request sends nothing, and a failure leaves the extra as it was. */
  updateMenuBar(request: UpdateMenuBarRequest): void;
  /** Checks the View menu's Appearance item for `choice`; a failure leaves the menu as it was. */
  showAppearance(choice: Appearance): void;
  /** Calls the listener with each choice in the menu bar extra that the window carries out, until the returned function is called. */
  onMenuBarCommand(listener: (command: MenuBarCommand) => void): () => void;
  readonly actions: AppActions;
  readonly pluginActions: PluginActions;
  readonly executionActions: ExecutionActions;
  readonly backupActions: BackupActions;
  readonly cloudSetupActions: CloudSetupActions;
  readonly environmentActions: EnvironmentActions;
  readonly secretActions: SecretActions;
};

const emptySnapshot: AppSnapshot = freezeSnapshot({
  phase: "idle",
  error: null,
  bootstrap: null,
  conversationsById: {},
  conversationIds: [],
  childPagesById: {},
  expandedById: {},
  executionOwners: {},
  selectedPath: null,
  selectedConversationId: null,
  statusFilter: "all",
  lastSequence: null,
  cloud: "off",
  instance: "local",
  execution: null,
  conversationVersions: {},
  draftsById: {},
  composerViewsById: {},
  submissionsById: {},
  thinkingSavesById: {},
  contextBudgetSavesById: {},
  modelChoicesByProvider: {},
  plugins: { loaded: false, error: null, items: [], statuses: {} },
});

export function createAppStore(api: AppApi): AppStore {
  let snapshot = freezeSnapshot({ ...emptySnapshot, instance: readRunInCloud() ? "cloud" : "local" });
  const listeners = new Set<() => void>();
  let initializePromise: Promise<void> | null = null;
  let refreshPromise: Promise<void> | null = null;
  let refreshRequested = false;
  let fullRefreshEpoch = 0;
  let successfulSynchronizations = 0;
  let eventRevision = 0;
  let rolloverExpected = false;
  let targetedRefreshScheduled = false;
  let targetedRefreshPromise: Promise<void> | null = null;
  const targetedConversationVersions = new Map<string, number>();
  // The chats to read again, each with the instance that owns it.
  const pendingConversationRefreshes = new Map<string, Instance>();
  let childLoadPromise: Promise<void> | null = null;
  const pendingChildLoads = new Map<string, boolean>();
  const childGenerations = new Map<string, number>();
  let pageOrder = 0;
  let selectionGeneration = 0;
  let inspectPromise: Promise<InspectorSnapshot> | null = null;
  let queuedInspectRequest: { conversationId: string } | null = null;
  let queuedInspectWaiters: Array<{
    resolve(value: InspectorSnapshot): void;
    reject(reason: unknown): void;
  }> = [];
  let pluginRefreshPromise: Promise<void> | null = null;
  const pluginFilesListeners = new Set<(change: PluginFilesChange) => void>();
  const secretsListeners = new Set<() => void>();
  let pluginRefreshRequested = false;
  // Whether the next plugin refresh reads every plugin's status, not only those of plugins it newly lists.
  let pluginRefreshReadsAll = false;
  // Each plugin's status read in progress, and whether a refresh asked for another once it ends, so
  // a status that hangs until Prompting Time stops it holds up neither the list nor another plugin.
  const pluginStatusReads = new Map<string, { again: boolean }>();
  // The plugins whose status the last list said to read.
  let pluginStatusesWanted = new Set<string>();
  // The menu bar request last sent, as JSON: the window recomputes it on every change of the store.
  let menuBarSent: string | null = null;
  // The menu bar extra shows only once the window listens for its choices, so no click goes unheard;
  // until then the latest request waits here.
  let menuBarListening = false;
  let menuBarWaiting: UpdateMenuBarRequest | null = null;
  let disposed = false;
  let unlisten: (() => void) | null = null;

  /** The instance that owns a chat the store knows; one it doesn't know yet is the Mac's. */
  function instanceOf(conversationId: string | null): Instance {
    return (conversationId && snapshot.conversationsById[conversationId]?.instance) || "local";
  }

  /** `call` with `instance` filled in by `pick`, for the calls a screen makes without naming one. */
  function routed<R extends { instance: Instance }, A extends unknown[], O>(call: (request: R, ...rest: A) => O, pick: (request: Omit<R, "instance">) => Instance) {
    return (request: Omit<R, "instance">, ...rest: A) => call({ ...request, instance: pick(request) } as R, ...rest);
  }

  function publish(next: AppSnapshot) {
    if (next === snapshot) return;
    snapshot = freezeSnapshot(next);
    listeners.forEach((listener) => listener());
  }

  function update(changes: Partial<AppSnapshot>) {
    publish({ ...snapshot, ...changes });
  }

  function setDraft(conversationId: string, text: string) {
    if (disposed || (snapshot.draftsById[conversationId]?.text ?? "") === text) return;
    const draftsById = { ...snapshot.draftsById };
    if (text) draftsById[conversationId] = Object.freeze({ text });
    else delete draftsById[conversationId];
    update({ draftsById });
    resetDraftCommand(conversationId);
  }

  function setSubmission(conversationId: string, submission: DraftSubmission | null) {
    if (disposed) return;
    const submissionsById = { ...snapshot.submissionsById };
    if (submission) submissionsById[conversationId] = Object.freeze(submission);
    else delete submissionsById[conversationId];
    update({ submissionsById });
  }

  function resetDraftCommand(conversationId: string) {
    const submission = snapshot.submissionsById[conversationId];
    if (submission?.command && !submission.pending) {
      setSubmission(conversationId, { ...submission, command: null });
    }
  }

  async function setThinkingPreference(conversationId: string, preference: ThinkingPreference) {
    if (disposed || snapshot.thinkingSavesById[conversationId]?.pending) return;
    const setSave = (pending: boolean, error: string | null) => {
      if (!disposed) update({ thinkingSavesById: { ...snapshot.thinkingSavesById,
        [conversationId]: Object.freeze({ pending, preference: pending ? preference : null, error }) } });
    };
    const conversation = snapshot.conversationsById[conversationId];
    if (!conversation?.capabilities.canSend || conversation.archived || conversation.parentId !== null) {
      setSave(false, "This conversation is read-only.");
      return;
    }
    setSave(true, null);
    try {
      await api.setThinkingPreference({ instance: conversation.instance, conversationId, preference });
      if (disposed) return;
      // Only patch the acknowledged preference into the current summary, never a captured run.
      const current = snapshot.conversationsById[conversationId];
      if (current) {
        eventRevision += 1;
        requestConversationRefresh(conversationId);
        update({ conversationsById: { ...snapshot.conversationsById,
          [conversationId]: Object.freeze({ ...current, thinkingPreference: Object.freeze({ ...preference }) }) } });
      }
      setSave(false, null);
    } catch (reason) {
      setSave(false, reason instanceof Error ? reason.message : "Thinking could not be saved.");
    }
  }

  async function setContextBudget(conversationId: string, preference: ContextBudget) {
    if (disposed || snapshot.contextBudgetSavesById[conversationId]?.pending) return;
    const setSave = (pending: boolean, error: string | null) => {
      if (!disposed) update({ contextBudgetSavesById: { ...snapshot.contextBudgetSavesById,
        [conversationId]: Object.freeze({ pending, preference: pending ? preference : null, error }) } });
    };
    const conversation = snapshot.conversationsById[conversationId];
    if (!conversation?.capabilities.canSend || conversation.archived || conversation.parentId !== null) {
      setSave(false, "This conversation is read-only.");
      return;
    }
    setSave(true, null);
    try {
      await api.setContextBudget({ instance: conversation.instance, conversationId, preference });
      if (disposed) return;
      const current = snapshot.conversationsById[conversationId];
      if (current) {
        eventRevision += 1;
        requestConversationRefresh(conversationId);
        update({ conversationsById: { ...snapshot.conversationsById,
          [conversationId]: Object.freeze({ ...current, contextBudget: Object.freeze({ ...preference }) }) } });
      }
      setSave(false, null);
    } catch (reason) {
      setSave(false, reason instanceof Error ? reason.message : "Context budget could not be saved.");
    }
  }

  /** Saves a setting the conversation takes only while it can send, then patches the acknowledged value into its current summary. */
  async function saveSetting(conversationId: string, save: (instance: Instance) => Promise<void>, patch: (current: ConversationSummary) => ConversationSummary) {
    const conversation = snapshot.conversationsById[conversationId];
    if (disposed || !conversation?.capabilities.canSend || conversation.archived || conversation.parentId !== null) {
      throw new Error("This conversation is read-only.");
    }
    await save(conversation.instance);
    const current = snapshot.conversationsById[conversationId];
    if (disposed || !current) return;
    eventRevision += 1;
    requestConversationRefresh(conversationId);
    update({ conversationsById: { ...snapshot.conversationsById, [conversationId]: Object.freeze(patch(current)) } });
  }

  function setModelChoice(conversationId: string, provider: ProviderId, model: string | null) {
    return saveSetting(conversationId, instance => api.setModelChoice({ instance, conversationId, provider, model }), current => {
      const modelChoices = { ...current.modelChoices };
      if (model === null) delete modelChoices[provider];
      else modelChoices[provider] = model;
      return { ...current, modelChoices: Object.freeze(modelChoices) };
    });
  }

  function setRoutingProfile(conversationId: string, routingProfile: RoutingProfile) {
    return saveSetting(conversationId, instance => api.setRoutingProfile({ instance, conversationId, routingProfile }),
      current => ({ ...current, routingProfile }));
  }

  async function loadModelChoices(provider: ProviderId, refresh: boolean) {
    const instance = snapshot.instance;
    const choices = await api.listModelChoices({ instance, provider, refresh });
    // A list read for the instance the app has since left is the other instance's.
    if (!disposed && instance === snapshot.instance) {
      update({ modelChoicesByProvider: { ...snapshot.modelChoicesByProvider, [provider]: choices } });
    }
    return choices;
  }

  async function submitDraft(conversationId: string, providerOverride: ProviderId | null, runId: string | null) {
    const draft = snapshot.draftsById[conversationId];
    const previous = snapshot.submissionsById[conversationId];
    const conversation = snapshot.conversationsById[conversationId];
    if (disposed || !conversation?.capabilities.canSend || !draft?.text.trim() || previous?.pending
      || snapshot.thinkingSavesById[conversationId]?.pending || snapshot.contextBudgetSavesById[conversationId]?.pending) return false;
    const command = runId ? null : previous?.command
      && previous.command.text === draft.text
      && previous.command.provider === providerOverride
      ? previous.command
      : Object.freeze({ id: globalThis.crypto.randomUUID(), text: draft.text, provider: providerOverride,
        thinking: Object.freeze({ ...conversation.thinkingPreference }),
        contextBudget: Object.freeze({ ...conversation.contextBudget }) });
    setSubmission(conversationId, { pending: true, providerOverride, command, error: null });
    try {
      if (runId) await api.steerRun({ instance: conversation.instance, conversationId, runId, text: draft.text });
      else if (command) await api.submitMessage({
        instance: conversation.instance,
        conversationId,
        text: command.text,
        providerOverride: command.provider,
        commandId: command.id,
        thinking: command.thinking,
        contextBudget: command.contextBudget,
      });
      if (disposed) return false;
      // Identity protects even an edit away from and back to the submitted text.
      if (snapshot.draftsById[conversationId] === draft) setDraft(conversationId, "");
      setSubmission(conversationId, null);
      return true;
    } catch (reason) {
      if (disposed) return false;
      const ambiguous = reason instanceof Error && "code" in reason && reason.code === "outcome-unknown";
      setSubmission(conversationId, snapshot.draftsById[conversationId] === draft ? {
        pending: false,
        providerOverride,
        command: ambiguous ? command : null,
        error: reason instanceof Error ? reason.message : "Prompting Time could not submit this request.",
      } : null);
      return false;
    }
  }

  /**
   * Reads the plugins again, and the status of each, or with "new" only of each plugin the last list
   * didn't say to read; requests during a read wait for the next one.
   */
  function requestPluginRefresh(statuses: "all" | "new" = "all"): Promise<void> {
    pluginRefreshRequested = true;
    if (statuses === "all") pluginRefreshReadsAll = true;
    if (pluginRefreshPromise) return pluginRefreshPromise;
    pluginRefreshPromise = (async () => {
      try {
        while (pluginRefreshRequested && !disposed) {
          pluginRefreshRequested = false;
          const readAll = pluginRefreshReadsAll;
          pluginRefreshReadsAll = false;
          await refreshPlugins(readAll);
          if (pluginRefreshRequested && !disposed) {
            await new Promise((resolve) => setTimeout(resolve, PLUGIN_REFRESH_INTERVAL_MS));
          }
        }
      } finally {
        // Here, not in a .finally() after the loop: a request in the turns before that would find
        // this refresh still set, though its loop had ended, and be lost.
        pluginRefreshPromise = null;
      }
    })();
    return pluginRefreshPromise;
  }

  async function refreshPlugins(readAll: boolean) {
    const { instance } = snapshot;
    // Where the plugins' jobs run, for their cloud marks; a plugin's install or removal changes the jobs.
    void api.loadExecutionSettings({ instance }).catch(() => null).then((execution) => {
      if (!disposed && instance === snapshot.instance) update({ execution });
    });
    let items: PluginSnapshot[];
    try {
      items = await api.listPlugins({ instance });
    } catch (reason) {
      if (!disposed && instance === snapshot.instance) {
        update({ plugins: { ...snapshot.plugins, loaded: true,
          error: reason instanceof Error ? reason.message : "Prompting Time could not list its background agents." } });
      }
      return;
    }
    // The status action reads the plugin's files, so a stopped plugin still lists its reviews; one
    // that cannot start may lack a program its status command needs, so it is not asked.
    const readable = items.filter((plugin) => plugin.actions.some((action) => action.name === STATUS_ACTION && !action.confirm)
      && (plugin.process.kind !== "notRunning" || (!plugin.settingsError && !plugin.prerequisites.some((program) => program.needed && program.path === null))));
    if (disposed || instance !== snapshot.instance) return;
    const wanted = pluginStatusesWanted;
    pluginStatusesWanted = new Set(readable.map(({ name }) => name));
    const statuses = Object.fromEntries(Object.entries(snapshot.plugins.statuses).filter(([name]) => pluginStatusesWanted.has(name)));
    update({ plugins: { loaded: true, error: null, items, statuses } });
    for (const name of pluginStatusesWanted) if (readAll || !wanted.has(name)) requestPluginStatus(name);
  }

  /**
   * Reads a plugin's status and shows it; a request while a read runs gets one more read after it,
   * at most PLUGIN_REFRESH_INTERVAL_MS after the last one started.
   */
  function requestPluginStatus(plugin: string) {
    // A plugin the list doesn't say to read, such as one just installed, is read once the list says so.
    if (!pluginStatusesWanted.has(plugin)) return;
    const running = pluginStatusReads.get(plugin);
    if (running) {
      running.again = true;
      return;
    }
    const read = { again: true };
    pluginStatusReads.set(plugin, read);
    void (async () => {
      try {
        while (read.again && !disposed && pluginStatusesWanted.has(plugin)) {
          read.again = false;
          const { instance } = snapshot;
          const started = Date.now();
          const status = await readPluginStatus(plugin);
          if (!disposed && pluginStatusesWanted.has(plugin) && instance === snapshot.instance) {
            update({ plugins: { ...snapshot.plugins, statuses: { ...snapshot.plugins.statuses, [plugin]: status } } });
          }
          if (read.again && !disposed) {
            await new Promise((resolve) => setTimeout(resolve, started + PLUGIN_REFRESH_INTERVAL_MS - Date.now()));
          }
        }
      } finally {
        // As the loop ends, so a request just after it starts a new read rather than marking this one.
        pluginStatusReads.delete(plugin);
      }
    })();
  }

  async function readPluginStatus(plugin: string): Promise<PluginStatusRead> {
    try {
      const result = await api.pluginRequest({ instance: snapshot.instance, plugin, action: STATUS_ACTION, args: [], confirmedFingerprint: null });
      if (result.exitCode !== 0) {
        return { value: null, error: result.stderr.trim() || `The status action exited with ${result.exitCode ?? "a signal"}.` };
      }
      if (result.stdoutTruncated) {
        return { value: null, error: `The status action's output was larger than ${PLUGIN_ACTION_OUTPUT_LIMIT / 1024 / 1024} MiB, the most Prompting Time reads.` };
      }
      return { value: JSON.parse(result.stdout) as unknown, error: null };
    } catch (reason) {
      if (reason instanceof SyntaxError) return { value: null, error: "The status action did not print JSON." };
      return { value: null, error: reason instanceof Error ? reason.message : "Prompting Time could not read the status." };
    }
  }

  /** Puts a plugin's new snapshot in the list, then reads the plugins and the plugin's status again. */
  function replacePlugin(plugin: PluginSnapshot) {
    if (disposed) return;
    const items = [...snapshot.plugins.items.filter(({ name }) => name !== plugin.name), plugin]
      .sort((left, right) => left.name.localeCompare(right.name));
    update({ plugins: { ...snapshot.plugins, items } });
    void requestPluginRefresh("new");
    requestPluginStatus(plugin.name);
  }

  function updateMenuBar(request: UpdateMenuBarRequest) {
    if (!menuBarListening) {
      menuBarWaiting = request;
      return;
    }
    const sent = JSON.stringify(request);
    if (disposed || sent === menuBarSent) return;
    menuBarSent = sent;
    api.updateMenuBar(request).catch((reason: unknown) => {
      // The extra is optional: it keeps what it showed, and the next change sends again.
      if (menuBarSent === sent) menuBarSent = null;
      console.warn("Could not update the menu bar icon.", reason);
    });
  }

  function showAppearance(choice: Appearance) {
    if (disposed) return;
    api.showAppearance(choice).catch((reason: unknown) => console.warn("Could not check the Appearance menu item.", reason));
  }

  function onMenuBarCommand(listener: (command: MenuBarCommand) => void) {
    let stopped = false;
    let stopListening: (() => void) | null = null;
    api.listenToMenuBar((command) => {
      if (!stopped && !disposed) listener(command);
    }).then((unlisten) => {
      if (stopped) return unlisten();
      stopListening = unlisten;
      menuBarListening = true;
      if (menuBarWaiting) updateMenuBar(menuBarWaiting);
      menuBarWaiting = null;
    }, (reason: unknown) => console.warn("Could not listen to the menu bar icon, so it does not show.", reason));
    return () => {
      stopped = true;
      stopListening?.();
    };
  }

  /** Starts the plugin's start command unless it runs, from Start or the plugin's page, and shows the new snapshot. */
  async function startPlugin(request: { plugin: string }): Promise<PluginSnapshot> {
    const started = await api.startPlugin({ ...request, instance: snapshot.instance });
    replacePlugin(started);
    return started;
  }

  async function installPlugin(source: PluginSource, access: PluginNeed[] | null): Promise<PluginInstall> {
    const installed = await api.installPlugin({ instance: snapshot.instance, source, access });
    if (installed.kind === "installed") replacePlugin(installed.plugin);
    return installed;
  }

  async function uploadPlugin(request: UploadPluginRequest, onProgress: (step: string) => void): Promise<PluginInstall> {
    const installed = await api.uploadPlugin(request, onProgress);
    if (installed.kind === "installed") replacePlugin(installed.plugin);
    return installed;
  }



  async function synchronize() {
    void requestPluginRefresh();
    fullRefreshEpoch += 1;
    const epoch = fullRefreshEpoch;
    const revisionAtStart = eventRevision;
    const [bootstrap, listed] = await Promise.all([
      api.getBootstrap().then((bootstrap) => {
        // Startup diagnostics remain useful even if conversation loading fails.
        if (!disposed && epoch === fullRefreshEpoch && revisionAtStart === eventRevision) {
          update({ bootstrap });
        }
        return bootstrap;
      }),
      loadAllConversations(api, snapshot.instance),
    ]);
    const { conversations, cloud } = listed;
    const activeConversations = conversations.filter(({ archived, parentId }) => !archived && parentId === null);
    if (disposed) return;
    if (revisionAtStart !== eventRevision) {
      refreshRequested = true;
      return;
    }

    const conversationIds = activeConversations.map(({ id }) => id);
    const rootIds = new Set(conversationIds);
    const normalized = normalizeConversations(activeConversations);
    const executionOwners = Object.fromEntries(conversationIds.map(id => [id, id]));
    for (const conversation of Object.values(snapshot.conversationsById)) {
      const owner = snapshot.executionOwners[conversation.id];
      if (conversation.parentId !== null && owner && rootIds.has(owner)) {
        normalized[conversation.id] = conversation;
        executionOwners[conversation.id] = owner;
      }
    }
    const selectedConversationId = snapshot.selectedConversationId && normalized[snapshot.selectedConversationId]
      ? snapshot.selectedConversationId : conversationIds[0] ?? null;
    const conversationVersions = successfulSynchronizations === 0
      ? snapshot.conversationVersions
      : incrementAllConversationVersions(snapshot);
    successfulSynchronizations += 1;
    publish({
      ...snapshot,
      phase: "ready",
      error: null,
      bootstrap,
      cloud,
      conversationsById: normalized,
      conversationIds,
      executionOwners,
      selectedConversationId,
      selectedPath: selectedConversationId === snapshot.selectedConversationId ? snapshot.selectedPath : null,
      conversationVersions,
    });
    pruneNavigation();
    if (snapshot.selectedConversationId && snapshot.conversationsById[snapshot.selectedConversationId]?.parentId !== null) {
      requestConversationRefresh(snapshot.selectedConversationId);
    }
    for (const id of Object.keys(snapshot.childPagesById)) {
      if (snapshot.expandedById[id] && isVisibleConversation(snapshot, id)) void loadChildPage(id, true);
    }
    revealSelectedRoot();
  }

  function requestRefresh(): Promise<void> {
    refreshRequested = true;
    if (refreshPromise) return refreshPromise;
    refreshPromise = (async () => {
      while (refreshRequested && !disposed) {
        refreshRequested = false;
        try {
          await synchronize();
        } catch (reason) {
          if (!disposed) {
            update({
              phase: "error",
              error: reason instanceof Error ? reason.message : "Prompting Time could not load.",
            });
          }
        }
      }
    })().finally(() => {
      refreshPromise = null;
    });
    return refreshPromise;
  }

  function requestConversationRefresh(conversationId: string, instance = instanceOf(conversationId)) {
    targetedConversationVersions.set(
      conversationId,
      (targetedConversationVersions.get(conversationId) ?? 0) + 1,
    );
    pendingConversationRefreshes.set(conversationId, instance);
    scheduleTargetedRefresh();
  }

  function scheduleTargetedRefresh() {
    if (targetedRefreshScheduled || targetedRefreshPromise || disposed) return;
    targetedRefreshScheduled = true;
    queueMicrotask(() => {
      targetedRefreshScheduled = false;
      if (disposed || targetedRefreshPromise) return;
      targetedRefreshPromise = drainTargetedRefreshes().finally(() => {
        targetedRefreshPromise = null;
        if (pendingConversationRefreshes.size > 0) scheduleTargetedRefresh();
      });
    });
  }

  async function drainTargetedRefreshes() {
    while (pendingConversationRefreshes.size > 0 && !disposed) {
      const pending = [...pendingConversationRefreshes].slice(0, REFRESH_BATCH_SIZE);
      const ids = pending.map(([id]) => id);
      const versions = new Map(ids.map((id) => [id, targetedConversationVersions.get(id) ?? 0]));
      ids.forEach((id) => pendingConversationRefreshes.delete(id));
      const epoch = fullRefreshEpoch;
      let refreshed: Array<{ id: string; conversation: ConversationSummary }>;
      try {
        refreshed = await Promise.all(pending.map(async ([id, instance]) => {
          const conversation = await api.loadConversation({ instance, conversationId: id });
          return { id, conversation };
        }));
      } catch {
        void requestRefresh();
        return;
      }
      if (disposed || epoch !== fullRefreshEpoch) continue;
      refreshed.forEach((result) => {
        if (versions.get(result.id) !== targetedConversationVersions.get(result.id)) return;
        mergeConversation(result.conversation);
      });
    }
  }

  function mergeConversation(conversation: ConversationSummary) {
    if (conversation.archived) {
      removeConversation(conversation.id);
      return;
    }
    // A chat that moved shows where it is now: the marker it left where it was never replaces it.
    const current = snapshot.conversationsById[conversation.id];
    if (conversation.handoff?.moved && current && current.instance !== conversation.instance && current.handoff === null) return;
    const owner = conversation.parentId === null ? conversation.id : snapshot.executionOwners[conversation.id];
    if (!owner || (conversation.parentId !== null && !snapshot.conversationsById[owner])) return;
    const conversationsById = { ...snapshot.conversationsById, [conversation.id]: Object.freeze(conversation) };
    publish({
      ...snapshot,
      conversationsById,
      executionOwners: { ...snapshot.executionOwners, [conversation.id]: owner },
      conversationIds: conversation.parentId === null
        ? [conversation.id, ...snapshot.conversationIds.filter(id => id !== conversation.id)] : snapshot.conversationIds,
      selectedConversationId: snapshot.selectedConversationId ?? conversation.id,
      conversationVersions: {
        ...snapshot.conversationVersions,
        [conversation.id]: (snapshot.conversationVersions[conversation.id] ?? 0) + 1,
      },
    });
    if (snapshot.expandedById[conversation.id] && isVisibleConversation(snapshot, conversation.id)
      && (conversation.hasChildren || snapshot.childPagesById[conversation.id])) {
      void loadChildPage(conversation.id, true);
    }
    revealSelectedRoot();
  }

  function removeConversation(conversationId: string) {
    const removedIds = new Set(Object.keys(snapshot.conversationsById).filter(id =>
      id === conversationId || snapshot.executionOwners[id] === conversationId));
    if (!removedIds.size) return;
    eventRevision += 1;
    selectionGeneration += 1;
    const conversationsById = { ...snapshot.conversationsById };
    const childPagesById = { ...snapshot.childPagesById };
    const executionOwners = { ...snapshot.executionOwners };
    const expandedById = { ...snapshot.expandedById };
    const conversationVersions = { ...snapshot.conversationVersions };
    for (const id of removedIds) {
      delete conversationsById[id];
      delete childPagesById[id];
      delete executionOwners[id];
      delete expandedById[id];
      delete conversationVersions[id];
      childGenerations.set(id, (childGenerations.get(id) ?? 0) + 1);
      pendingChildLoads.delete(id);
      targetedConversationVersions.delete(id);
      pendingConversationRefreshes.delete(id);
    }
    const conversationIds = snapshot.conversationIds.filter(id => !removedIds.has(id));
    const selectionRemoved = removedIds.has(snapshot.selectedConversationId ?? "");
    publish({
      ...snapshot, conversationsById, conversationIds, childPagesById, executionOwners, expandedById, conversationVersions,
      selectedConversationId: selectionRemoved ? conversationIds[0] ?? null : snapshot.selectedConversationId,
      selectedPath: selectionRemoved ? null : snapshot.selectedPath,
    });
  }

  async function createConversation(request: Routed<CreateConversationRequest>) {
    const conversation = await api.createConversation(request);
    if (disposed) return;
    if (conversation.archived || conversation.parentId !== null) throw new Error("Prompting Time created an unavailable conversation.");
    mergeConversation(conversation);
    await selectConversation(conversation.id);
  }

  async function archiveConversation(conversationId: string) {
    if (!snapshot.conversationsById[conversationId]?.capabilities.canArchive) return;
    await api.archiveConversation({ instance: instanceOf(conversationId), conversationId });
    if (!disposed) removeConversation(conversationId);
  }

  async function restoreConversation(conversationId: string, instance: Instance) {
    const restored = await api.restoreConversation({ instance, conversationId });
    if (!disposed) mergeConversation(await api.loadConversation({ instance, conversationId }));
    return restored;
  }

  async function moveConversation(conversationId: string, direction: MoveDirection, repoFolder?: string) {
    try {
      const moved = await api.moveConversation(repoFolder === undefined ? { conversationId, direction } : { conversationId, direction, repoFolder });
      if (!disposed) mergeConversation(moved);
    } catch (reason) {
      if (!disposed) requestConversationRefresh(conversationId);
      throw reason;
    }
  }

  async function cancelMove(conversationId: string) {
    try {
      await api.cancelMove({ conversationId });
    } finally {
      if (!disposed) requestConversationRefresh(conversationId);
    }
  }

  async function rebuildWorktree(conversationId: string) {
    const instance = instanceOf(conversationId);
    const worktree = await api.rebuildWorktree({ instance, conversationId });
    if (!disposed) mergeConversation(await api.loadConversation({ instance, conversationId }));
    return worktree;
  }

  async function answerEnvironmentProposal(conversationId: string, proposal: EnvironmentProposal, approve: boolean) {
    const instance = instanceOf(conversationId);
    try {
      await api.answerEnvironmentProposal({ instance, repository: proposal.repository, sha256: proposal.sha256, approve });
    } finally {
      if (!disposed) mergeConversation(await api.loadConversation({ instance, conversationId }));
    }
  }

  function receiveEvent(event: AppEvent) {
    if (disposed) return;
    const nextSequence = parseSequence(event.sequence);
    const currentSequence = parseSequence(snapshot.lastSequence);
    if (nextSequence === null) {
      eventRevision += 1;
      update({ lastSequence: null });
      void requestRefresh();
      return;
    }
    const isRolloverReset = rolloverExpected
      && currentSequence === MAX_SEQUENCE
      && nextSequence > 0n
      && nextSequence < MAX_SEQUENCE;
    if (!isRolloverReset && currentSequence !== null && nextSequence <= currentSequence) {
      return;
    }
    const hasGap = isRolloverReset
      ? nextSequence !== 1n
      : currentSequence !== null && nextSequence !== currentSequence + 1n;
    if (isRolloverReset) rolloverExpected = false;
    if (event.kind === "reloadRequired" && nextSequence === MAX_SEQUENCE) {
      rolloverExpected = true;
    }
    eventRevision += 1;
    const fullRefresh = event.kind === "reloadRequired" || hasGap || snapshot.phase !== "ready";
    update({ lastSequence: nextSequence.toString() });
    if (fullRefresh) {
      void requestRefresh();
      // Events may have been missed, so any plugin file may have changed.
      snapshot.plugins.items.forEach(({ name }) => pluginFilesListeners.forEach((listener) => listener({ plugin: name, files: null })));
      secretsListeners.forEach((listener) => listener());
    } else if (event.kind === "secretsChanged") {
      secretsListeners.forEach((listener) => listener());
    } else if (event.kind === "pluginChanged") {
      // Plugins are the instance's the app is in.
      if (event.instance !== snapshot.instance) return;
      // A change of the plugin's files changes only its status, unless it is its run lock, which
      // says whether its start command runs. A change Prompting Time made (no files: an install,
      // a prerequisite check, the start command starting or ending), or one that may be any file
      // (null), can change the list too.
      if (event.files === null || event.files.length === 0 || event.files.some((file) => file === RUN_LOCK || file.startsWith(`${RUN_LOCK}/`))) {
        void requestPluginRefresh("new");
      }
      requestPluginStatus(event.plugin);
      pluginFilesListeners.forEach((listener) => listener({ plugin: event.plugin, files: event.files }));
    } else {
      // In the cloud, the Mac's chats are hidden.
      if (snapshot.instance === "cloud" && event.instance === "local") return;
      requestConversationRefresh(event.conversationId, event.instance);
      for (const conversation of Object.values(snapshot.conversationsById)) {
        if (conversation.id === event.conversationId || snapshot.executionOwners[conversation.id] !== event.conversationId) continue;
        if (event.kind === "runChanged" && conversation.currentRunId !== event.runId) continue;
        if (conversation.id === snapshot.selectedConversationId || isVisibleConversation(snapshot, conversation.id)) {
          requestConversationRefresh(conversation.id);
        }
      }
    }
  }

  async function initialize() {
    if (disposed || snapshot.phase === "ready") return;
    if (initializePromise) return initializePromise;
    initializePromise = (async () => {
      update({ phase: "loading", error: null });
      try {
        if (!unlisten) {
          const stopListening = await api.listenToAppEvents(receiveEvent);
          if (disposed) {
            stopListening();
            return;
          }
          unlisten = stopListening;
        }
        await requestRefresh();
      } catch (reason) {
        if (!disposed) {
          update({
            phase: "error",
            error: reason instanceof Error ? reason.message : "Prompting Time could not start.",
          });
        }
      }
    })().finally(() => {
      initializePromise = null;
    });
    return initializePromise;
  }

  function revealSelectedRoot() {
    const id = snapshot.selectedConversationId;
    const conversation = id ? snapshot.conversationsById[id] : undefined;
    if (!id || !conversation || conversation.parentId !== null || !conversation.hasChildren
      || Object.hasOwn(snapshot.expandedById, id)) return;
    update({ expandedById: { ...snapshot.expandedById, [id]: true } });
    void loadChildPage(id, true);
  }

  function toggleConversation(conversationId: string) {
    const conversation = snapshot.conversationsById[conversationId];
    if (!conversation) return;
    const open = !snapshot.expandedById[conversationId];
    update({ expandedById: { ...snapshot.expandedById, [conversationId]: open } });
    if (open) void loadChildPage(conversationId, true);
  }

  async function selectConversation(conversationId: string) {
    const generation = ++selectionGeneration;
    let path = loadedConversationPath(snapshot, conversationId);
    if (path.truncated || !snapshot.conversationsById[conversationId]) {
      const epoch = fullRefreshEpoch;
      const conversationsAtStart = snapshot.conversationsById;
      try {
        const result = await api.loadConversationPath({ instance: instanceOf(conversationId), conversationId });
        if (disposed || generation !== selectionGeneration || epoch !== fullRefreshEpoch) return;
        if (!result.items.some(item => item.id === conversationId) || !snapshot.conversationsById[result.ownerConversationId]) return;
        const conversationsById = { ...snapshot.conversationsById };
        for (const item of result.items) {
          // Keep summaries acknowledged or refreshed while this ancestry read was in flight.
          const current = conversationsById[item.id];
          if (!current || current === conversationsAtStart[item.id]) conversationsById[item.id] = Object.freeze({ ...item });
        }
        const executionOwners = { ...snapshot.executionOwners };
        result.items.forEach(item => { executionOwners[item.id] = result.ownerConversationId; });
        update({ conversationsById, executionOwners });
        path = { ids: result.items.map(item => item.id), truncated: result.truncated };
      } catch (reason) {
        if (generation === selectionGeneration && epoch === fullRefreshEpoch && !disposed) {
          update({ error: reason instanceof Error ? reason.message : "Conversation unavailable." });
        }
        return;
      }
    }
    const expandedById = { ...snapshot.expandedById };
    path.ids.slice(0, -1).forEach(id => { expandedById[id] = true; });
    update({ selectedConversationId: conversationId, selectedPath: path, expandedById, error: null });
    pruneNavigation();
    revealSelectedRoot();
    for (const id of path.ids.slice(0, -1)) {
      if (snapshot.conversationsById[id]?.hasChildren && !snapshot.childPagesById[id]
        && isVisibleConversation(snapshot, id)) void loadChildPage(id, true);
    }
  }

  function setComposerView(conversationId: string, patch: Partial<ComposerView>) {
    if (disposed) return;
    const current = snapshot.composerViewsById[conversationId] ?? { choice: "auto", preview: false };
    const next = { ...current, ...patch };
    if (next.choice === current.choice && next.preview === current.preview) return;
    update({ composerViewsById: { ...snapshot.composerViewsById, [conversationId]: Object.freeze(next) } });
  }

  function loadChildPage(parentId: string, restart = false): Promise<void> {
    if (disposed || !snapshot.conversationsById[parentId]) return Promise.resolve();
    if (!pendingChildLoads.has(parentId) || restart) pendingChildLoads.set(parentId, restart);
    if (childLoadPromise) return childLoadPromise;
    childLoadPromise = (async () => {
      while (pendingChildLoads.size > 0 && !disposed) {
        const [id, resets] = pendingChildLoads.entries().next().value!;
        pendingChildLoads.delete(id);
        await performChildPage(id, resets);
      }
    })().finally(() => { childLoadPromise = null; });
    return childLoadPromise;
  }

  async function performChildPage(parentId: string, restart: boolean) {
    const parent = snapshot.conversationsById[parentId];
    if (!parent || parent.archived) return;
    const previous = snapshot.childPagesById[parentId];
    if (!restart && previous && (previous.loading || previous.nextCursor === null)) return;
    let cursor = restart ? null : previous?.nextCursor ?? null;
    const generation = (childGenerations.get(parentId) ?? 0) + 1;
    childGenerations.set(parentId, generation);
    const epoch = fullRefreshEpoch;
    const window: ChildPageSnapshot = {
      pages: previous?.pages ?? [], nextCursor: previous?.nextCursor ?? null,
      loading: true, error: null, evicted: previous?.evicted ?? false,
    };
    update({ childPagesById: { ...snapshot.childPagesById, [parentId]: window } });
    try {
      const previousIds = new Set(previous?.pages.flatMap(page => page.ids));
      const targetCount = restart ? Math.min(previousIds.size, MAX_RETAINED_CHILDREN) : 0;
      const items: ConversationSummary[] = [];
      const refreshedPages: ChildPageSnapshot["pages"][number][] = [];
      const seenCursors = new Set<string>();
      // Refresh the visible window atomically from the newest cursor. Reusing an old
      // later-page cursor after discovering new children would leave a silent gap.
      do {
        const page = await api.listChildConversations({ instance: parent.instance, parentId, cursor, limit: CHILD_PAGE_SIZE });
        if (disposed || epoch !== fullRefreshEpoch || generation !== childGenerations.get(parentId)
          || !snapshot.conversationsById[parentId]) return;
        if (page.items.some(item => item.parentId !== parentId || item.archived)) throw new Error("Child conversation ownership changed while loading.");
        if (page.nextCursor !== null && (page.nextCursor === cursor || seenCursors.has(page.nextCursor))) {
          throw new Error("Conversation pagination did not advance.");
        }
        if (page.nextCursor !== null) seenCursors.add(page.nextCursor);
        items.push(...page.items);
        refreshedPages.push({ cursor, ids: page.items.map(item => item.id), order: ++pageOrder });
        cursor = page.nextCursor;
        if (refreshedPages.length >= MAX_RETAINED_CHILDREN && cursor !== null && items.length < targetCount) {
          throw new Error("Conversation pagination exceeded its safety bound.");
        }
      } while (cursor !== null && items.length < targetCount);
      const latest = snapshot.childPagesById[parentId]!;
      const pages = restart ? refreshedPages : [...latest.pages, ...refreshedPages];
      const executionOwners = { ...snapshot.executionOwners };
      items.forEach(item => { executionOwners[item.id] = snapshot.executionOwners[parentId] ?? parentId; });
      const refreshedIds = new Set(items.map(item => item.id));
      const displaced = restart && [...previousIds].some(id => !refreshedIds.has(id));
      // Only a fresh scan through the end proves there are no earlier cache gaps.
      const recovered = restart && cursor === null;
      update({
        conversationsById: { ...snapshot.conversationsById, ...normalizeConversations(items) },
        executionOwners,
        childPagesById: { ...snapshot.childPagesById, [parentId]: {
          pages, nextCursor: cursor, loading: false, error: null, evicted: !recovered && (latest.evicted || displaced),
        } },
      });
      pruneNavigation();
    } catch (reason) {
      if (disposed || epoch !== fullRefreshEpoch || generation !== childGenerations.get(parentId)
        || !snapshot.childPagesById[parentId]) return;
      update({ childPagesById: { ...snapshot.childPagesById, [parentId]: {
        ...snapshot.childPagesById[parentId]!, loading: false,
        error: reason instanceof Error ? reason.message : "Prompting Time could not load conversations.",
      } } });
    }
  }

  function pruneNavigation() {
    const childPagesById = { ...snapshot.childPagesById };
    const pinned = new Set(snapshot.selectedPath?.ids ?? []);
    if (snapshot.selectedConversationId) pinned.add(snapshot.selectedConversationId);
    const retained = () => {
      const ids = new Set([...snapshot.conversationIds, ...pinned]);
      const addPath = (id: string) => {
        const seen = new Set<string>();
        let current: string | null = id;
        while (current && !seen.has(current) && snapshot.conversationsById[current]) {
          seen.add(current); ids.add(current);
          current = snapshot.conversationsById[current]!.parentId;
        }
      };
      Object.entries(childPagesById).forEach(([id, window]) => {
        if (!snapshot.conversationsById[id] || !snapshot.conversationsById[snapshot.executionOwners[id] ?? id]) return;
        if (window.pages.length) addPath(id);
        window.pages.forEach(page => page.ids.forEach(addPath));
      });
      return ids;
    };
    let ids = retained();
    const candidates = Object.entries(childPagesById).flatMap(([parentId, window]) =>
      window.pages.map(page => ({ parentId, page }))).sort((left, right) =>
      Number(Boolean(snapshot.expandedById[left.parentId])) - Number(Boolean(snapshot.expandedById[right.parentId]))
      || left.page.order - right.page.order);
    for (const { parentId, page } of candidates) {
      if ([...ids].filter(id => snapshot.conversationsById[id]?.parentId !== null).length <= MAX_RETAINED_CHILDREN) break;
      const window = childPagesById[parentId]!;
      childPagesById[parentId] = { ...window, pages: window.pages.filter(item => item !== page), evicted: true };
      ids = retained();
    }
    const conversationsById = Object.fromEntries([...ids].flatMap(id => {
      const conversation = snapshot.conversationsById[id];
      return conversation ? [[id, conversation]] : [];
    }));
    const executionOwners = Object.fromEntries([...ids].map(id => [id, snapshot.executionOwners[id] ?? id]));
    const expandedById = Object.fromEntries(Object.entries(snapshot.expandedById).filter(([id]) => ids.has(id)));
    for (const id of Object.keys(childPagesById)) {
      if (ids.has(id)) continue;
      delete childPagesById[id];
      childGenerations.set(id, (childGenerations.get(id) ?? 0) + 1);
      pendingChildLoads.delete(id);
    }
    update({ conversationsById, childPagesById, executionOwners, expandedById });
  }

  /**
   * A page of archived chats from the store's cursor, `{ instance, cursor }` as JSON: the Mac's,
   * then, while the cloud instance is connected, its own. A cloud page that fails ends the list.
   * In the cloud, only the cloud instance's.
   */
  async function listArchivedConversations(cursor: string | null, instance = snapshot.instance): Promise<ArchivedConversationPage> {
    const from = cursor === null ? { instance, cursor: null } : JSON.parse(cursor) as { instance: Instance; cursor: string | null };
    const page = await api.listArchivedConversations({ ...from, limit: ARCHIVED_PAGE_SIZE });
    if (page.nextCursor !== null) return { items: page.items, nextCursor: JSON.stringify({ instance: from.instance, cursor: page.nextCursor }) };
    if (from.instance === "cloud" || snapshot.cloud !== "connected") return page;
    try {
      const cloud = await api.listArchivedConversations({ instance: "cloud", cursor: null, limit: ARCHIVED_PAGE_SIZE });
      return {
        items: [...page.items, ...cloud.items],
        nextCursor: cloud.nextCursor === null ? null : JSON.stringify({ instance: "cloud", cursor: cloud.nextCursor }),
      };
    } catch {
      return page;
    }
  }

  function setInstance(instance: Instance) {
    if (disposed || instance === snapshot.instance) return;
    saveRunInCloud(instance === "cloud");
    // A list or plugin read under way is the other instance's.
    eventRevision += 1;
    pluginStatusesWanted = new Set();
    update({ instance, plugins: emptySnapshot.plugins, execution: null, modelChoicesByProvider: {} });
    void requestRefresh();
  }

  function inspectWorkspace(request: { conversationId: string }): Promise<InspectorSnapshot> {
    if (inspectPromise) {
      queuedInspectRequest = request;
      return new Promise((resolve, reject) => queuedInspectWaiters.push({ resolve, reject }));
    }
    inspectPromise = api.inspectWorkspace({ ...request, instance: instanceOf(request.conversationId) }).finally(() => {
      inspectPromise = null;
      const next = queuedInspectRequest;
      const waiters = queuedInspectWaiters;
      queuedInspectRequest = null;
      queuedInspectWaiters = [];
      if (!next) return;
      void inspectWorkspace(next).then(
        (value) => waiters.forEach(({ resolve }) => resolve(value)),
        (reason) => waiters.forEach(({ reject }) => reject(reason)),
      );
    });
    return inspectPromise;
  }

  return {
    getSnapshot: () => snapshot,
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    initialize,
    setDraft,
    resetDraftCommand,
    setThinkingPreference,
    setContextBudget,
    setModelChoice,
    setRoutingProfile,
    loadModelChoices,
    submitDraft,
    loadChildPage,
    toggleConversation,
    selectConversation,
    setComposerView,
    createConversation,
    archiveConversation,
    listArchivedConversations,
    restoreConversation,
    setInstance,
    rebuildWorktree,
    answerEnvironmentProposal,
    moveConversation,
    cancelMove,
    inspectProject: (path) => api.inspectProject({ path }),
    pickProjectDirectory: () => api.pickProjectDirectory(),
    installPlugin,
    uploadPlugin,
    pickPluginFolder: () => api.pickPluginFolder(),
    pickPluginArchive: () => api.pickPluginArchive(),
    onPluginFilesChange(listener) {
      pluginFilesListeners.add(listener);
      return () => pluginFilesListeners.delete(listener);
    },
    onSecretsChange(listener) {
      secretsListeners.add(listener);
      return () => secretsListeners.delete(listener);
    },
    stopPlugin: async (plugin) => replacePlugin(await api.stopPlugin({ instance: snapshot.instance, plugin })),
    startPlugin: async (plugin) => {
      await startPlugin({ plugin });
    },
    readPluginLog: (plugin) => api.readPluginLog({ instance: snapshot.instance, plugin }),
    removePluginAccess: async (plugin, need) => replacePlugin(await api.removePluginAccess({ instance: snapshot.instance, plugin, need })),
    allowPluginAccess: async (plugin, need) => replacePlugin(await api.allowPluginAccess({ instance: snapshot.instance, plugin, need })),
    refreshPluginStatus: requestPluginStatus,
    updateMenuBar,
    showAppearance,
    onMenuBarCommand,
    retry: async () => {
      if (disposed) return;
      if (!unlisten) {
        update({ phase: "idle", error: null });
        await initialize();
      } else {
        update({ phase: "loading", error: null });
        await requestRefresh();
      }
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      unlisten?.();
      unlisten = null;
      listeners.clear();
      pluginFilesListeners.clear();
      secretsListeners.clear();
      update({ draftsById: {}, composerViewsById: {}, submissionsById: {}, thinkingSavesById: {}, contextBudgetSavesById: {} });
    },
    setStatusFilter(statusFilter) {
      if (snapshot.statusFilter !== statusFilter) update({ statusFilter });
    },
    refreshConversation(conversationId) {
      if (!snapshot.conversationsById[conversationId]) return;
      requestConversationRefresh(conversationId);
    },
    // A call naming a chat goes to the instance that owns it. Events and approvals show only in
    // the selected chat's timeline and inspector, so theirs go to the selected chat's instance.
    actions: {
      loadTimeline: routed(api.loadTimeline, ({ conversationId }) => instanceOf(conversationId)),
      loadDiagnostics: routed(api.loadDiagnostics, ({ conversationId }) => instanceOf(conversationId)),
      loadEventDetail: routed(api.loadEventDetail, () => instanceOf(snapshot.selectedConversationId)),
      loadApprovals: routed(api.loadApprovals, ({ conversationId }) => instanceOf(conversationId)),
      loadApprovalDetail: routed(api.loadApprovalDetail, () => instanceOf(snapshot.selectedConversationId)),
      loadApprovalQuestions: routed(api.loadApprovalQuestions, () => instanceOf(snapshot.selectedConversationId)),
      submitMessage: routed(api.submitMessage, ({ conversationId }) => instanceOf(conversationId)),
      steerRun: routed(api.steerRun, ({ conversationId }) => instanceOf(conversationId)),
      respondToApproval: routed(api.respondToApproval, () => instanceOf(snapshot.selectedConversationId)),
      interruptRun: routed(api.interruptRun, ({ conversationId }) => instanceOf(conversationId)),
      inspectWorkspace,
      listRunAudits: routed(api.listRunAudits, ({ conversationId }) => instanceOf(conversationId)),
      loadRunAudit: routed(api.loadRunAudit, ({ conversationId }) => instanceOf(conversationId)),
      moveConversation,
      cancelMove,
      pickProjectDirectory: () => api.pickProjectDirectory(),
    },
    // Plugins and where jobs run are the instance's the app is in.
    pluginActions: {
      pluginRequest: routed(api.pluginRequest, () => snapshot.instance),
      savePluginSettings: routed(api.savePluginSettings, () => snapshot.instance),
      openUrl: api.openUrl,
      openPluginFile: routed(api.openPluginFile, () => snapshot.instance),
      startPlugin,
    },
    executionActions: {
      loadExecutionSettings: () => api.loadExecutionSettings({ instance: snapshot.instance }),
      saveExecutionSettings: async (request) => {
        const { instance } = snapshot;
        const saved = await api.saveExecutionSettings({ ...request, instance });
        if (!disposed && instance === snapshot.instance) update({ execution: saved });
        return saved;
      },
      installExecutionProvider: routed(api.installExecutionProvider, () => snapshot.instance),
      checkExecutionProvider: routed(api.checkExecutionProvider, () => snapshot.instance),
      setExecutionProviderKey: routed(api.setExecutionProviderKey, () => snapshot.instance),
      pickProviderArchive: () => api.pickProviderArchive(),
    },
    cloudSetupActions: {
      loadCloudSetup: () => api.loadCloudSetup(),
      saveCloudSetup: (location) => api.saveCloudSetup(location),
    },
    backupActions: {
      syncWithCloud: () => api.syncWithCloud(),
      listBackups: () => api.listBackups(),
      loadBackup: (request) => api.loadBackup(request),
      restoreBackup: (request) => api.restoreBackup(request),
    },
    environmentActions: {
      syncEnvironmentFiles: () => api.syncEnvironmentFiles(),
      replaceEnvironmentFiles: (files) => api.replaceEnvironmentFiles(files),
      manageEnvironmentSecrets: (file, names) => api.manageEnvironmentSecrets(file, names),
    },
    secretActions: {
      listSecrets: () => api.listSecrets(),
      saveSecretSource: (request) => api.saveSecretSource(request),
      setSecretValue: (request) => api.setSecretValue(request),
      refreshSecret: (request) => api.refreshSecret(request),
      deleteSecret: (request) => api.deleteSecret(request),
      approveSecret: (request) => api.approveSecret(request),
      onSecretsChange(listener) {
        secretsListeners.add(listener);
        return () => secretsListeners.delete(listener);
      },
    },
  };
}

function incrementAllConversationVersions(snapshot: AppSnapshot): Record<string, number> {
  return Object.fromEntries(
    Object.keys(snapshot.conversationsById).map((id) => [id, (snapshot.conversationVersions[id] ?? 0) + 1]),
  );
}

/** Every root chat of the instance the app is in, and whether the cloud instance's were all there. */
async function loadAllConversations(api: AppApi, instance: Instance): Promise<{ conversations: ConversationSummary[]; cloud: CloudStatus }> {
  const conversations: ConversationSummary[] = [];
  const seenCursors = new Set<string>();
  let cursor: string | null = null;
  let cloud: CloudStatus = "off";
  for (let pageCount = 0; pageCount < MAX_PAGES; pageCount += 1) {
    const page = await api.listConversations({ instance, cursor, limit: PAGE_SIZE });
    conversations.push(...page.items);
    if (pageCount === 0 || page.cloud === "unreachable") cloud = page.cloud;
    if (page.nextCursor === null) return { conversations, cloud };
    if (seenCursors.has(page.nextCursor)) throw new Error("Conversation pagination did not advance.");
    seenCursors.add(page.nextCursor);
    cursor = page.nextCursor;
  }
  throw new Error("Conversation pagination exceeded its safety bound.");
}

function normalizeConversations(conversations: readonly ConversationSummary[]): Record<string, ConversationSummary> {
  return Object.fromEntries(conversations.map(conversation => [conversation.id, Object.freeze({ ...conversation })]));
}

export function loadedConversationPath(snapshot: AppSnapshot, id: string): SelectedPath {
  const ids: string[] = [];
  const seen = new Set<string>();
  let current: string | null = id;
  while (current !== null) {
    if (ids.length === 64) return { ids: ids.reverse(), truncated: true };
    const conversation: ConversationSummary | undefined = snapshot.conversationsById[current];
    if (!conversation || seen.has(current)) return { ids: ids.reverse(), truncated: true };
    seen.add(current);
    ids.push(current);
    current = conversation.parentId;
  }
  return { ids: ids.reverse(), truncated: false };
}

function isVisibleConversation(snapshot: AppSnapshot, id: string): boolean {
  const path = loadedConversationPath(snapshot, id);
  return !path.truncated && path.ids.slice(0, -1).every(parentId => snapshot.expandedById[parentId]);
}

function parseSequence(sequence: string | null): bigint | null {
  if (sequence === null || !/^\d+$/.test(sequence)) return null;
  try {
    const parsed = BigInt(sequence);
    return parsed <= MAX_SEQUENCE ? parsed : null;
  } catch {
    return null;
  }
}

function freezeSnapshot(snapshot: AppSnapshot): AppSnapshot {
  return Object.freeze({
    ...snapshot,
    conversationIds: Object.freeze([...snapshot.conversationIds]),
    conversationsById: Object.freeze(snapshot.conversationsById),
    childPagesById: Object.freeze(Object.fromEntries(Object.entries(snapshot.childPagesById).map(([id, window]) => [id, Object.freeze({
      ...window, pages: Object.freeze(window.pages.map(page => Object.freeze({ ...page, ids: Object.freeze([...page.ids]) }))),
    })]))),
    expandedById: Object.freeze(snapshot.expandedById),
    executionOwners: Object.freeze(snapshot.executionOwners),
    selectedPath: snapshot.selectedPath ? Object.freeze({ ...snapshot.selectedPath, ids: Object.freeze([...snapshot.selectedPath.ids]) }) : null,
    composerViewsById: Object.freeze(snapshot.composerViewsById),
    conversationVersions: Object.freeze(snapshot.conversationVersions),
    draftsById: Object.freeze(snapshot.draftsById),
    submissionsById: Object.freeze(snapshot.submissionsById),
    thinkingSavesById: Object.freeze(snapshot.thinkingSavesById),
    contextBudgetSavesById: Object.freeze(snapshot.contextBudgetSavesById),
    modelChoicesByProvider: Object.freeze(snapshot.modelChoicesByProvider),
    plugins: Object.freeze({ ...snapshot.plugins, items: Object.freeze([...snapshot.plugins.items]), statuses: Object.freeze(snapshot.plugins.statuses) }),
  });
}

/** A chat's status as the list shows it; a cloud task waiting on Matt to approve its repo's proposed environment file waits for him. */
export function effectiveConversationStatus(
  conversation: Pick<ConversationSummary, "runStatus" | "rollupStatus" | "environmentProposal">,
): EffectiveStatus {
  if (conversation.environmentProposal) return "waiting";
  if (conversation.runStatus === "queued") return "queued";
  switch (conversation.rollupStatus) {
    case "needsAttention": return "waiting";
    case "active": return "running";
    case "failed": return "failed";
    case "interrupted": return "interrupted";
    case "completed": return "completed";
    default: return conversation.runStatus ?? "idle";
  }
}

/** The root chats whose message waits for its turn to start, in list order, whatever the status filter shows. */
export function selectQueuedConversations(snapshot: AppSnapshot): ConversationSummary[] {
  return snapshot.conversationIds.flatMap((id) => {
    const conversation = snapshot.conversationsById[id];
    return conversation && !conversation.archived && conversation.parentId === null
      && effectiveConversationStatus(conversation) === "queued" ? [conversation] : [];
  });
}

/** The roots that aren't archived, in list order, whatever the status filter shows. */
export function selectActiveConversations(snapshot: AppSnapshot): ConversationSummary[] {
  return snapshot.conversationIds.flatMap((id) => {
    const conversation = snapshot.conversationsById[id];
    return conversation && !conversation.archived ? [conversation] : [];
  });
}

/** The active roots the status filter shows. */
export function selectVisibleConversations(snapshot: AppSnapshot): ConversationSummary[] {
  return selectActiveConversations(snapshot).filter((conversation) => snapshot.statusFilter === "all"
    || effectiveConversationStatus(conversation) === snapshot.statusFilter);
}

/**
 * The store's latest snapshot as a Solid value, for the component that shows the store. It
 * subscribes once the component has settled and unsubscribes when the component goes away; a
 * snapshot published in between is read at subscription.
 */
export function createSnapshot(store: AppStore): Accessor<AppSnapshot> {
  const [snapshot, setSnapshot] = createSignal(store.getSnapshot());
  onSettled(() => {
    setSnapshot(store.getSnapshot());
    const unsubscribe = store.subscribe(() => setSnapshot(store.getSnapshot()));
    return () => {
      unsubscribe();
    };
  });
  return snapshot;
}
