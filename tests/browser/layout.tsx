import { render } from "@solidjs/web";
import "solid-ditto/styles.css";
import { App } from "../../src/app/App";
import { createAppStore, type AppApi } from "../../src/app/store";
import { BridgeError } from "../../src/bridge/api";
import type { AgentChoices, CloudStatus, ConversationSummary, ExecutionSettings, ProviderId, RoutingProfile } from "../../src/bridge/types";
import { chatApproval, chatDiagnostics, chatScenario, chatTimeline, listenToChatEvents } from "./chat-fixture";
import { composerMessages, composerScenario, steerComposerRun, submitComposerMessage } from "./composer-fixture";
import { listenToToolEvents, toolEventDetail, toolProvider, toolScenario, toolTimeline } from "./tool-operations-fixture";
import { archiveSyntheticRoot, listenToTreeEvents, treeConversationPath, treeIds, treeListChildren, treeListConversations, treeLoadConversation, treeScenario, treeTimeline } from "./conversation-tree-fixture";
import { thinkingScenario, withThinkingFixture } from "./thinking-fixture";
import { contextBudgetScenario, withContextBudgetFixture } from "./context-budget-fixture";
import { workConversations, workScenario } from "./work-fixture";
import { AgentsConfirmation, agentsScenario, withAgentsFixture } from "./agents-fixture";
import "../../src/styles/app.css";

// Invented data only. This entry point never uses the native bridge or providers.
const chatMode = new URLSearchParams(location.search).get("chat");
const longLabels = new URLSearchParams(location.search).get("labels") === "long";
// ?profile=usageBalance gives every conversation the routing profile with the longest label.
const syntheticProfile = (new URLSearchParams(location.search).get("profile") ?? "bestFit") as RoutingProfile;
// With ?labels=long, an unavailable provider's diagnostic as long as a real one, which an option label carries.
const syntheticLongDiagnostic = "Synthetic unavailable provider: its CLI is not installed or not signed in; install it, sign in from a terminal, and check again";
const syntheticProvider = toolScenario ? toolProvider : "codex";
const emptyRing = new URLSearchParams(location.search).get("ring") === "empty";
// ?cloud=connected or unreachable: a cloud instance config.json names by its tag, as the list finds it.
const syntheticCloud = (new URLSearchParams(location.search).get("cloud") ?? "off") as CloudStatus;
const syntheticConfigPath = "/synthetic/Application Support/com.promptingtime.desktop/config.json";
/** An invented turn Auto ran on Codex, with the context it left. */
const syntheticLastTurn: Partial<ConversationSummary> = {
  thinkingDecision: { preference: { kind: "auto" }, requestedEffort: "high", reason: "Synthetic routing decision." },
  thinkingConfiguration: { model: "synthetic-codex-large", supportedEfforts: ["low", "medium", "high"], configuredEffort: "medium" },
  context: {
    used: 245000, window: 1000000, compacts_at: 300000,
    last_turn: { input: 4000, cache_read: 230000, cache_write: 9000, output: 2000 },
    turns_total: { input: 21000, cache_read: 910000, cache_write: 40000, output: 9000 },
  },
};
const syntheticStatus = composerScenario === "send" || composerScenario === "failure" || composerScenario === "pending" ? "completed"
  : chatMode === "failure" ? "failed"
  : chatMode === "approval" ? "waiting"
  : chatMode === "reading" || chatMode === "density" ? "completed" : "running";
const conversations: ConversationSummary[] = Array.from({ length: 60 }, (_, index) => ({
  instance: "local", updatedAt: "0",
  id: `conversation-${index}`,
  parentId: null, hasChildren: true, summary: null,
  capabilities: { canSend: true, canInterrupt: true, canArchive: true, canRoute: true, canRebuildWorktree: false, unavailableReason: null },
  title: longLabels && index === 0 ? "Synthetic conversation with an intentionally long title for checking the compact header" : `Synthetic conversation ${index}`,
  routingProfile: syntheticProfile,
  thinkingPreference: { kind: "auto" }, thinkingDecision: null, thinkingConfiguration: null,
  contextBudget: { kind: "tokens", tokens: 300000 }, runContextBudget: null,
  // With ?labels=long, the longest Auto face, what Auto ran last turn, and the context ring by Send.
  ...(longLabels ? syntheticLastTurn : {}),
  // With ?ring=empty, no turn has reported the context: the ring by Send is empty.
  ...(emptyRing ? { context: null } : {}),
  workspaceId: null,
  archived: false,
  projectRoot: null,
  remote: null,
  currentRunId: `run-${index}`,
  provider: syntheticProvider,
  runStatus: syntheticStatus,
  rollupStatus: syntheticStatus === "failed" ? "failed" : syntheticStatus === "waiting" ? "needsAttention" : syntheticStatus === "completed" ? "completed" : "active",
  newestPendingApprovalId: null,
  restoredFrom: null,
  handoff: null,
}));
if (workScenario) conversations.splice(0, conversations.length, ...workConversations(conversations[0]!));

const children: ConversationSummary[] = conversations.flatMap((root, index) => {
  const child: ConversationSummary = {
    ...root, id: `child-${index}`, parentId: root.id, hasChildren: chatScenario,
    title: longLabels && index === 0 ? `Synthetic child ${"reviewing a long description of invented work ".repeat(12)}` : `Synthetic child ${index}`,
    summary: "Reviewing invented work",
    capabilities: { canSend: false, canInterrupt: false, canArchive: false, canRoute: false, canRebuildWorktree: false, unavailableReason: "This provider exposes recorded child activity, not an independently controllable chat." },
  };
  return [child, ...(chatScenario ? [{ ...child, id: `grandchild-${index}`, parentId: child.id, hasChildren: false, title: "Synthetic test conversation" }] : [])];
});

function loadSyntheticConversation(conversationId: string) {
  const found = [...conversations, ...children].find(({ id }) => id === conversationId);
  if (!found) throw new Error("Synthetic conversation is unavailable.");
  return found;
}

async function unsupported(): Promise<never> {
  throw new Error("This synthetic layout fixture does not support that action.");
}

const folderScenario = new URLSearchParams(location.search).get("folder");
// With ?archived=1, two invented archived chats, one whose worktree was removed; Restore moves one back.
const archivedChats = new URLSearchParams(location.search).has("archived") ? [
  { instance: "local" as const, id: "archived-0", title: "Synthetic archived chat", projectRoot: "/synthetic/project", remote: null, worktreeRemoved: false, worktreeKeptReason: null },
  { instance: "local" as const, id: "archived-1", title: "Synthetic chat whose worktree was removed", projectRoot: "/synthetic/project", remote: null, worktreeRemoved: true, worktreeKeptReason: null },
] : [];

const api: AppApi = {
  getBootstrap: async () => ({
    providers: [
      { id: "codex", installed: true, available: true, version: "synthetic", diagnostic: null, capabilities: ["steering", "interruption"] },
      { id: "claude", installed: toolScenario, available: toolScenario, version: toolScenario ? "synthetic" : null, diagnostic: toolScenario ? null : longLabels ? syntheticLongDiagnostic : "Synthetic unavailable provider", capabilities: [] },
    ],
  }),
  listConversations: async () => ({ items: conversations, nextCursor: null, cloud: syntheticCloud }),
  loadConversation: async ({ conversationId }) => loadSyntheticConversation(conversationId),
  listChildConversations: async ({ parentId }) => ({ items: children.filter((child) => child.parentId === parentId), nextCursor: null, cloud: "off" }),
  loadConversationPath: async ({ conversationId }) => {
    const items = [loadSyntheticConversation(conversationId)];
    while (items[0].parentId) items.unshift(loadSyntheticConversation(items[0].parentId));
    return { items, truncated: false, ownerConversationId: items[0].id };
  },
  listenToAppEvents: async (handler) => toolScenario ? listenToToolEvents(handler) : listenToChatEvents(handler),
  loadTimeline: async ({ conversationId, cursor, limit }) => loadSyntheticConversation(conversationId).parentId !== null ? ({
    items: [{
      id: `${conversationId}-activity`, conversationId, runId: loadSyntheticConversation(conversationId).currentRunId!,
      agentId: conversationId, sequence: "1", kind: "message", role: "assistant", provider: syntheticProvider,
      presentation: "normal", content: "Captured synthetic child activity.", operation: null, contentBytes: "34", truncated: false,
    }],
    nextCursor: null, approvals: [], approvalsTruncated: false, approvalsNextCursor: null, activeCompaction: null,
  }) : composerScenario ? ({
    items: composerMessages(conversationId), nextCursor: null, approvals: [], approvalsTruncated: false, approvalsNextCursor: null, activeCompaction: null,
  }) : toolScenario && !conversationId.startsWith("created-") ? toolTimeline(conversationId, cursor, limit)
    : chatScenario && !conversationId.startsWith("created-") ? chatTimeline(conversationId, cursor, limit) : ({
    items: Array.from({ length: conversationId.startsWith("created-") ? 0 : 80 }, (_, index) => ({
      id: `event-${index}`, conversationId, runId: "run-0", agentId: "root-0",
      sequence: String(index + 1), kind: "message", role: "assistant", provider: "codex",
      presentation: "normal",
      content: `Synthetic message ${index}. This is invented layout content.`, operation: null, contentBytes: "60", truncated: false,
    })),
    nextCursor: null, approvals: [], approvalsTruncated: false, approvalsNextCursor: null, activeCompaction: null,
  }),
  loadDiagnostics: async ({ conversationId, cursor, limit }) => chatScenario && loadSyntheticConversation(conversationId).parentId === null
    ? chatDiagnostics(conversationId, cursor, limit) : { items: [], nextCursor: null },
  loadApprovals: async () => ({ items: [], nextCursor: null }),
  inspectWorkspace: async () => ({
    workspace: {
      mode: "projectless",
      changes: Array.from({ length: 60 }, (_, index) => ({ kind: "present", relativePath: `synthetic-file-${index}.txt` })),
      truncated: false,
    },
    executionPath: "/synthetic/layout", ownedWorktree: false,
    cleanup: { eligible: false, blocker: "notOwned" }, currentRun: null,
    routing: null, handoff: null,
    activeDescendantCount: syntheticStatus === "running" || syntheticStatus === "waiting" ? (chatScenario ? 2 : 1) : 0,
  }),
  listRunAudits: async () => ({ items: [], nextCursor: null }),
  loadEventDetail: async ({ eventId }) => toolScenario ? toolEventDetail(eventId) : unsupported(),
  loadApprovalDetail: async ({ approvalId }) => {
    if (!chatScenario) return unsupported();
    const conversationId = approvalId.replace(/-approval$/, "");
    const approval = chatApproval(conversationId);
    return { ...approval, input: null, details: null, questionCount: 0, truncated: false };
  },
  loadApprovalQuestions: unsupported,
  submitMessage: composerScenario ? submitComposerMessage : unsupported,
  setThinkingPreference: unsupported,
  setContextBudget: unsupported,
  setModelChoice: unsupported,
  setRoutingProfile: unsupported,
  listModelChoices: async ({ provider }) => syntheticModelChoices(provider),
  steerRun: composerScenario ? steerComposerRun : unsupported,
  respondToApproval: unsupported,
  interruptRun: unsupported,
  pickProjectDirectory: async () => {
    if (folderScenario === "cancel") return null;
    if (folderScenario === "error") throw new Error("Synthetic picker failure. Try again or continue without a folder.");
    return folderScenario === "non-git" ? "/synthetic/plain-folder" : "/synthetic/project";
  },
  inspectProject: async () => ({ isGit: folderScenario !== "non-git" }),
  createConversation: async (request) => {
    const conversation: ConversationSummary = {
      instance: request.instance, updatedAt: "0",
      id: `created-${conversations.length}`, title: request.title,
      parentId: null, hasChildren: false, summary: null,
      capabilities: { canSend: true, canInterrupt: true, canArchive: true, canRoute: true, canRebuildWorktree: false, unavailableReason: null },
      routingProfile: request.routingProfile, workspaceId: `synthetic-workspace-${conversations.length}`,
      thinkingPreference: { kind: "auto" }, thinkingDecision: null, thinkingConfiguration: null,
      contextBudget: { kind: "tokens", tokens: 300000 }, runContextBudget: null,
      projectRoot: "path" in request.workspace ? request.workspace.path : null,
      remote: request.workspace.kind === "remote" ? { repository: request.workspace.repository, gitRef: request.workspace.gitRef } : null,
      archived: false, currentRunId: null, provider: null, runStatus: null,
      rollupStatus: null,
      newestPendingApprovalId: null,
      restoredFrom: null,
      handoff: null,
    };
    conversations.unshift(conversation);
    return conversation;
  },
  archiveConversation: unsupported,
  listArchivedConversations: async () => ({ items: archivedChats, nextCursor: null }),
  rebuildWorktree: async () => ({ kind: "kept" }),
  answerEnvironmentProposal: unsupported,
  restoreConversation: async ({ conversationId }) => {
    const index = archivedChats.findIndex(({ id }) => id === conversationId);
    if (index === -1) return unsupported();
    const [chat] = archivedChats.splice(index, 1);
    conversations.unshift({ ...conversations[0]!, id: chat!.id, title: chat!.title, projectRoot: chat!.projectRoot, hasChildren: false, currentRunId: null, provider: null, runStatus: null, rollupStatus: null });
    return { worktree: chat!.worktreeRemoved ? { kind: "rebuilt" } : { kind: "kept" } };
  },
  loadRunAudit: unsupported,
  listPlugins: async () => [],
  installPlugin: unsupported,
  removePluginAccess: unsupported,
  allowPluginAccess: unsupported,
  uploadPlugin: unsupported,
  pluginRequest: unsupported,
  savePluginSettings: unsupported,
  openUrl: unsupported,
  openPluginFile: unsupported,
  pickPluginFolder: async () => null,
  pickPluginArchive: async () => null,
  stopPlugin: unsupported,
  startPlugin: unsupported,
  readPluginLog: unsupported,
  // The browser has no menu bar extra.
  updateMenuBar: async () => {},
  showAppearance: async () => {},
  loadCloudSetup: async () => ({ configPath: syntheticConfigPath, location: syntheticCloud === "off" ? null : { kind: "tag", tag: "prompting-time" } }),
  saveCloudSetup: async (location) => ({ configPath: syntheticConfigPath, location }),
  listenToMenuBar: async () => () => {},
  // ⌘, opens the Settings screen over these invented jobs and providers; nothing is saved or run.
  loadExecutionSettings: async () => fixtureExecution,
  saveExecutionSettings: async () => fixtureExecution,
  installExecutionProvider: unsupported,
  // ?signin=needed: Check says the provider needs sign-in, as one does when eevee's check fails with `auth`.
  checkExecutionProvider: async () => {
    if (new URLSearchParams(location.search).get("signin") !== "needed") return;
    throw new BridgeError("execution-needs-sign-in", "Fake Sandboxes needs sign-in: run `fake login`, then check again.", "Sign in to the provider, then Check again.");
  },
  setExecutionProviderKey: async () => {},
  pickProviderArchive: async () => null,
  syncWithCloud: async () => null,
  syncEnvironmentFiles: async () => ({ files: [], images: { defaultImage: null, imagesByOwner: {} } }),
  replaceEnvironmentFiles: async () => ({ files: [], images: { defaultImage: null, imagesByOwner: {} } }),
  manageEnvironmentSecrets: unsupported,
  listBackups: async () => [],
  loadBackup: unsupported,
  restoreBackup: unsupported,
  moveConversation: unsupported,
  cancelMove: unsupported,
  listSecrets: async () => ({ rows: [], unmanaged: [] }),
  saveSecretSource: unsupported,
  setSecretValue: unsupported,
  refreshSecret: unsupported,
  deleteSecret: unsupported,
  approveSecret: unsupported,
};

const fixtureExecution: ExecutionSettings = {
  default: null,
  products: [
    { section: "prompting-time", title: "Prompting Time", default: null, jobs: [{ key: "chats", label: "Chats", provider: null, editable: false }], settings: [], sharesWith: null },
    {
      section: "wooper",
      title: "Wooper",
      default: null,
      jobs: [
        { key: "review", label: "Reviews", provider: "local", editable: true },
        { key: "ask", label: "Asks", provider: null, editable: false },
      ],
      settings: [],
      sharesWith: null,
    },
    {
      section: "golem",
      title: "Golem",
      default: null,
      jobs: [{ key: "draft_calls", label: "Draft calls", provider: "fake", editable: true }],
      settings: [{ key: "calls_image", label: "Image for draft and judge calls", value: "registry.example/calls:1" }],
      sharesWith: null,
    },
  ],
  // ?keys=missing: the cloud instance keeps this provider's key and has none, so Golem's job is marked.
  providers: [{ name: "fake", title: "Fake Sandboxes", version: "0.1.0", needsKey: true, installed: true, configured: false, runsOtherProgram: false,
    forgeKeySet: new URLSearchParams(location.search).get("keys") === "missing" ? false : null }],
};

const fixtureApi = treeScenario ? {
  ...api,
  listConversations: async () => treeListConversations(),
  loadConversation: async (request: { conversationId: string }) => treeLoadConversation(request),
  listChildConversations: async (request: Parameters<typeof treeListChildren>[0]) => treeListChildren(request),
  loadConversationPath: async (request: { conversationId: string }) => treeConversationPath(request),
  loadTimeline: async ({ conversationId, cursor, limit }: Parameters<AppApi["loadTimeline"]>[0]) => treeTimeline(conversationId, cursor, limit),
  loadDiagnostics: async () => ({ items: [], nextCursor: null }),
  listenToAppEvents: async (handler: Parameters<AppApi["listenToAppEvents"]>[0]) => listenToTreeEvents(handler),
  createConversation: unsupported,
  archiveConversation: async ({ conversationId }: { conversationId: string }) => {
    if (conversationId !== treeIds.root) return unsupported();
    archiveSyntheticRoot();
  },
} : api;

/** Invented model lists for the composer's picker; no CLI is asked. */
function syntheticModelChoices(provider: ProviderId): AgentChoices {
  const family = (id: string, label: string, efforts: string[]) => ({
    id, label, options: efforts.map(effort => ({ model: id, effort, fast: false, label: `${label} ${effort}`, window: null })),
  });
  return {
    ai: provider, fetchedAt: "2026-01-01T00:00:00Z", stale: false,
    families: provider === "devin"
      ? [{ id: "synthetic-swe", label: "Synthetic SWE", options: [{ model: "synthetic-swe", effort: null, fast: false, label: "Synthetic SWE", window: null }] }]
      : [family(`synthetic-${provider}-large`, `Synthetic ${provider} Large`, ["low", "medium", "high"]), family(`synthetic-${provider}-small`, `Synthetic ${provider} Small`, ["low", "high"])],
  };
}

const thinkingApi = thinkingScenario ? withThinkingFixture(fixtureApi) : fixtureApi;
const budgetApi = contextBudgetScenario ? withContextBudgetFixture(thinkingApi) : thinkingApi;
const scenarioApi = agentsScenario ? withAgentsFixture(budgetApi) : budgetApi;
const store = createAppStore(scenarioApi);
render(() => (
  <>
    <App store={store} />
    <AgentsConfirmation store={store} />
  </>
), document.getElementById("root")!);
