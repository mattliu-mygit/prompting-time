import { waitFor } from "@testing-library/dom";
import { describe, expect, it, vi } from "vitest";
import type {
  BootstrapSnapshot,
  ConversationPath,
  AppEvent,
  ConversationPage,
  ConversationSummary,
  InspectorSnapshot,
  PluginSnapshot,
} from "../bridge/types";
import { createAppStore, selectQueuedConversations, selectVisibleConversations, type AppApi } from "./store";
import { actionResult, fixturePlugin, fixtureStatus, noPlugins } from "../test/plugins";

describe("in-session drafts", () => {
  it("keeps acknowledged preferences and newer run metadata when an older ancestry load completes", async () => {
    const { api } = createFakeApi();
    let saved = conversation("c1", { runStatus: "completed" });
    const staleRoot = { ...saved, hasChildren: true };
    let acknowledgeSave!: () => void;
    let resolvePath!: (path: ConversationPath) => void;
    api.listConversations = vi.fn(async () => ({ items: [saved], nextCursor: null, cloud: "off" as const }));
    api.loadConversation = vi.fn(async () => saved);
    api.listChildConversations = vi.fn(async () => ({ items: [], nextCursor: null, cloud: "off" as const }));
    api.setContextBudget = vi.fn(({ preference }) => new Promise<void>(resolve => {
      acknowledgeSave = () => {
        saved = { ...saved, contextBudget: preference, hasChildren: true, title: "New root title", currentRunId: "new-run",
          thinkingPreference: { kind: "manual", level: "high" }, runContextBudget: { kind: "tokens", tokens: 400000 } };
        resolve();
      };
    }));
    api.loadConversationPath = vi.fn(() => new Promise<ConversationPath>(resolve => { resolvePath = resolve; }));
    const store = createAppStore(api);
    await store.initialize();
    const saving = store.setContextBudget("c1", { kind: "tokens", tokens: 500000 });
    const selecting = store.selectConversation("missing-child");
    acknowledgeSave();
    await saving;
    await waitFor(() => expect(store.getSnapshot().conversationsById.c1?.currentRunId).toBe("new-run"));
    expect(store.getSnapshot().conversationsById.c1?.contextBudget).toEqual({ kind: "tokens", tokens: 500000 });
    resolvePath({ items: [staleRoot, child("missing-child", "c1")], ownerConversationId: "c1", truncated: false });
    await selecting;
    expect(store.getSnapshot().selectedConversationId).toBe("missing-child");
    expect(store.getSnapshot().selectedPath?.ids).toEqual(["c1", "missing-child"]);
    expect(store.getSnapshot().executionOwners).toMatchObject({ c1: "c1", "missing-child": "c1" });
    expect(store.getSnapshot().conversationsById.c1).toMatchObject({ title: "New root title", contextBudget: { kind: "tokens", tokens: 500000 },
      thinkingPreference: { kind: "manual", level: "high" }, currentRunId: "new-run", runContextBudget: { kind: "tokens", tokens: 400000 } });
    await store.selectConversation("c1");
    store.setDraft("c1", "next turn");
    await store.submitDraft("c1", null, null);
    expect(api.submitMessage).toHaveBeenCalledWith(expect.objectContaining({ contextBudget: { kind: "tokens", tokens: 500000 }, thinking: { kind: "manual", level: "high" } }));
    expect(api.loadConversationPath).toHaveBeenCalledTimes(1);
    store.dispose();
  });

  it("accepts refreshed known ancestors when none changed during the path request", async () => {
    const { api } = createFakeApi();
    api.listChildConversations = vi.fn(async () => ({ items: [], nextCursor: null, cloud: "off" as const }));
    api.loadConversationPath = vi.fn(async () => ({ items: [conversation("c1", { hasChildren: true, title: "Updated ancestor", contextBudget: { kind: "tokens", tokens: 400000 } }), child("missing-child", "c1")], ownerConversationId: "c1", truncated: false }));
    const store = createAppStore(api);
    await store.initialize();
    await store.selectConversation("missing-child");
    expect(store.getSnapshot().conversationsById.c1).toMatchObject({ title: "Updated ancestor", hasChildren: true, contextBudget: { kind: "tokens", tokens: 400000 } });
    expect(store.getSnapshot().selectedPath?.ids).toEqual(["c1", "missing-child"]);
    store.dispose();
  });
  it("acknowledges context saves into current metadata without undoing navigation or another draft", async () => {
    const { api, emit } = createFakeApi();
    let resolve!: () => void;
    api.setContextBudget = vi.fn(() => new Promise<void>(finish => { resolve = finish; }));
    let latest = conversation("c1");
    api.loadConversation = vi.fn(async ({ conversationId }) => conversationId === "c1" ? latest : conversation(conversationId));
    const store = createAppStore(api);
    await store.initialize();
    const saving = store.setContextBudget("c1", { kind: "tokens", tokens: 400000 });
    await store.selectConversation("c2");
    store.setDraft("c2", "keep current draft");
    latest = conversation("c1", { currentRunId: "new-run", runStatus: "running", runContextBudget: { kind: "tokens", tokens: 200000 } });
    emit({ kind: "conversationChanged", sequence: "1", instance: "local", conversationId: "c1" });
    await waitFor(() => expect(store.getSnapshot().conversationsById.c1?.currentRunId).toBe("new-run"));
    latest = { ...latest, contextBudget: { kind: "tokens", tokens: 400000 } };
    resolve();
    await saving;
    expect(store.getSnapshot().selectedConversationId).toBe("c2");
    expect(store.getSnapshot().draftsById.c2?.text).toBe("keep current draft");
    expect(store.getSnapshot().conversationsById.c1).toMatchObject({ currentRunId: "new-run", runStatus: "running", contextBudget: { kind: "tokens", tokens: 400000 }, runContextBudget: { kind: "tokens", tokens: 200000 } });
    store.dispose();
  });
  it("saves context independently across restart and preserves frozen uncertain retries", async () => {
    const { api } = createFakeApi();
    let saved = conversation("c1", { contextBudget: { kind: "tokens", tokens: 300000 }, runContextBudget: { kind: "tokens", tokens: 200000 } });
    api.listConversations = vi.fn(async () => ({ items: [saved], nextCursor: null, cloud: "off" as const }));
    api.loadConversation = vi.fn(async () => saved);
    api.setContextBudget = vi.fn(async ({ preference }) => { saved = { ...saved, contextBudget: preference }; });
    api.submitMessage = vi.fn().mockRejectedValue(Object.assign(new Error("Unknown outcome"), { code: "outcome-unknown" }));
    const store = createAppStore(api);
    await store.initialize();
    store.setDraft("c1", "review this");
    await store.submitDraft("c1", null, null);
    const original = vi.mocked(api.submitMessage).mock.calls[0]![0];
    await store.setContextBudget("c1", { kind: "tokens", tokens: 500000 });
    await store.submitDraft("c1", null, null);
    expect(vi.mocked(api.submitMessage).mock.calls[1]![0]).toEqual(original);
    expect(original.contextBudget).toEqual({ kind: "tokens", tokens: 300000 });
    expect(store.getSnapshot().conversationsById.c1?.runContextBudget).toEqual({ kind: "tokens", tokens: 200000 });
    store.setDraft("c1", "steering");
    await store.submitDraft("c1", null, "run-active");
    expect(api.steerRun).toHaveBeenCalledExactlyOnceWith({ instance: "local", conversationId: "c1", runId: "run-active", text: "steering" });
    const restarted = createAppStore(api);
    await restarted.initialize();
    expect(restarted.getSnapshot().conversationsById.c1?.contextBudget).toEqual({ kind: "tokens", tokens: 500000 });
    store.dispose(); restarted.dispose();
  });

  it("blocks new sends during context save and retains prior value and drafts on failure", async () => {
    const { api } = createFakeApi();
    let reject!: (reason: Error) => void;
    api.setContextBudget = vi.fn(() => new Promise<void>((_, fail) => { reject = fail; }));
    const store = createAppStore(api);
    await store.initialize();
    store.setDraft("c1", "keep draft");
    const saving = store.setContextBudget("c1", { kind: "providerDefault" });
    expect(await store.submitDraft("c1", null, null)).toBe(false);
    await store.setContextBudget("c1", { kind: "tokens", tokens: 200000 });
    expect(api.setContextBudget).toHaveBeenCalledTimes(1);
    await store.selectConversation("c2");
    store.setDraft("c2", "other draft");
    reject(new Error("Context save unavailable"));
    await saving;
    expect(store.getSnapshot().selectedConversationId).toBe("c2");
    expect(store.getSnapshot().contextBudgetSavesById.c1).toMatchObject({ pending: false, error: "Context save unavailable" });
    expect(store.getSnapshot().conversationsById.c1?.contextBudget).toEqual({ kind: "tokens", tokens: 300000 });
    expect(store.getSnapshot().draftsById).toMatchObject({ c1: { text: "keep draft" }, c2: { text: "other draft" } });
    expect(api.submitMessage).not.toHaveBeenCalled();
    store.dispose();
  });
  it("freezes the saved context budget in each new send", async () => {
    const { api } = createFakeApi();
    const store = createAppStore(api);
    await store.initialize();
    store.setDraft("c1", "review this");
    await store.submitDraft("c1", null, null);
    expect(vi.mocked(api.submitMessage).mock.calls[0]![0]).toMatchObject({ contextBudget: { kind: "tokens", tokens: 300000 } });
  });
  it("saves thinking independently and freezes uncertain send retries", async () => {
    const { api } = createFakeApi();
    let saved = conversation("c1", { thinkingPreference: { kind: "manual", level: "high" } });
    api.listConversations = vi.fn(async () => ({ items: [saved], nextCursor: null, cloud: "off" as const }));
    api.loadConversation = vi.fn(async () => saved);
    api.setThinkingPreference = vi.fn(async ({ preference }) => { saved = { ...saved, thinkingPreference: preference }; });
    api.submitMessage = vi.fn().mockRejectedValue(Object.assign(new Error("Unknown outcome"), { code: "outcome-unknown" }));
    const store = createAppStore(api);
    await store.initialize();
    store.setDraft("c1", "review this");
    await store.submitDraft("c1", null, null);
    const original = vi.mocked(api.submitMessage).mock.calls[0]![0];
    expect(original.thinking).toEqual({ kind: "manual", level: "high" });
    await store.setThinkingPreference("c1", { kind: "manual", level: "low" });
    await waitFor(() => expect(store.getSnapshot().conversationsById.c1?.thinkingPreference).toEqual({ kind: "manual", level: "low" }));
    await store.submitDraft("c1", null, null);
    expect(vi.mocked(api.submitMessage).mock.calls[1]![0]).toEqual(original);
    store.setDraft("c1", "different text");
    await store.submitDraft("c1", null, null);
    expect(vi.mocked(api.submitMessage).mock.calls[2]![0].thinking).toEqual({ kind: "manual", level: "low" });
    await store.retry();
    expect(store.getSnapshot().conversationsById.c1?.thinkingPreference).toEqual({ kind: "manual", level: "low" });
  });

  it("blocks sending during a save, preserves drafts and shows save failure", async () => {
    const { api } = createFakeApi();
    let reject!: (reason: Error) => void;
    api.setThinkingPreference = vi.fn(() => new Promise<void>((_, fail) => { reject = fail; }));
    const store = createAppStore(api);
    await store.initialize();
    store.setDraft("c1", "keep draft");
    const saving = store.setThinkingPreference("c1", { kind: "manual", level: "high" });
    expect(store.getSnapshot().thinkingSavesById.c1?.pending).toBe(true);
    expect(await store.submitDraft("c1", null, null)).toBe(false);
    await store.setThinkingPreference("c1", { kind: "manual", level: "low" });
    expect(api.setThinkingPreference).toHaveBeenCalledTimes(1);
    reject(new Error("Save unavailable"));
    await saving;
    expect(store.getSnapshot().thinkingSavesById.c1).toMatchObject({ pending: false, error: "Save unavailable" });
    expect(store.getSnapshot().conversationsById.c1?.thinkingPreference).toEqual({ kind: "auto" });
    expect(store.getSnapshot().draftsById.c1?.text).toBe("keep draft");
    expect(api.submitMessage).not.toHaveBeenCalled();
  });

  it("refuses observed child preference changes locally", async () => {
    const { api } = createFakeApi();
    api.listConversations = vi.fn().mockResolvedValue({ items: [conversation("c1", { capabilities: child("x", "c1").capabilities })], nextCursor: null, cloud: "off" as const });
    api.setThinkingPreference = vi.fn();
    const store = createAppStore(api);
    await store.initialize();
    await store.setThinkingPreference("c1", { kind: "manual", level: "high" });
    expect(api.setThinkingPreference).not.toHaveBeenCalled();
    expect(store.getSnapshot().thinkingSavesById.c1?.error).toMatch(/read-only/i);
  });

  it("keeps newer run metadata on save completion and changes no other conversation", async () => {
    const { api, emit } = createFakeApi();
    let resolve!: () => void;
    api.setThinkingPreference = vi.fn(() => new Promise<void>(finish => { resolve = finish; }));
    let latest = conversation("c1");
    api.loadConversation = vi.fn(async () => latest);
    const store = createAppStore(api);
    await store.initialize();
    const other = store.getSnapshot().conversationsById.c2;
    const listCalls = vi.mocked(api.listConversations).mock.calls.length;
    const saving = store.setThinkingPreference("c1", { kind: "manual", level: "low" });
    latest = conversation("c1", { currentRunId: "new-run", runStatus: "completed",
      thinkingDecision: { preference: { kind: "manual", level: "high" }, requestedEffort: "high", reason: "Frozen high" } });
    emit({ kind: "conversationChanged", sequence: "1", instance: "local", conversationId: "c1" });
    await waitFor(() => expect(store.getSnapshot().conversationsById.c1?.currentRunId).toBe("new-run"));
    latest = { ...latest, thinkingPreference: { kind: "manual", level: "low" } };
    resolve();
    await saving;
    expect(store.getSnapshot().conversationsById.c1).toMatchObject({ currentRunId: "new-run", runStatus: "completed",
      thinkingPreference: { kind: "manual", level: "low" }, thinkingDecision: { requestedEffort: "high" } });
    expect(store.getSnapshot().conversationsById.c2).toBe(other);
    expect(vi.mocked(api.listConversations).mock.calls).toHaveLength(listCalls);
    store.setDraft("c1", "direction");
    await store.submitDraft("c1", null, "new-run");
    expect(api.steerRun).toHaveBeenCalledExactlyOnceWith({ instance: "local", conversationId: "c1", runId: "new-run", text: "direction" });
    expect(api.setThinkingPreference).toHaveBeenCalledTimes(1);
  });

  it("clears pending thinking state on disposal and ignores its late completion", async () => {
    const { api } = createFakeApi();
    let resolve!: () => void;
    api.setThinkingPreference = vi.fn(() => new Promise<void>(finish => { resolve = finish; }));
    const store = createAppStore(api);
    await store.initialize();
    const saving = store.setThinkingPreference("c1", { kind: "manual", level: "high" });
    store.dispose();
    resolve();
    await saving;
    expect(store.getSnapshot().thinkingSavesById).toEqual({});
  });

  it("retains drafts through refresh and archive, removes empty entries, and drops them on disposal", async () => {
    const { api } = createFakeApi();
    const store = createAppStore(api);
    await store.initialize();
    store.setDraft("c1", "    **raw**\n");
    store.setDraft("c2", "second");
    await store.retry();
    expect(store.getSnapshot().draftsById.c1?.text).toBe("    **raw**\n");
    await store.archiveConversation("c1");
    expect(store.getSnapshot().draftsById.c1?.text).toBe("    **raw**\n");
    store.setDraft("c2", "");
    expect(store.getSnapshot().draftsById).not.toHaveProperty("c2");
    store.dispose();
    expect(store.getSnapshot().draftsById).toEqual({});
  });

  it.each([null, "run-c1"])("preserves a newer draft when an older request completes (run %s)", async (runId) => {
    const { api } = createFakeApi();
    let resolve!: () => void;
    const pending = new Promise<void>((finish) => { resolve = finish; });
    api.submitMessage = vi.fn<AppApi["submitMessage"]>(async () => {
      await pending;
      return { runId: "run", status: "queued", provider: "codex", duplicate: false, routingExplanation: "test", thinkingDecision: { preference: { kind: "auto" }, requestedEffort: "high", reason: "fixture" } };
    });
    api.steerRun = vi.fn(() => pending);
    const store = createAppStore(api);
    await store.initialize();
    store.setDraft("c1", "original");
    const sending = store.submitDraft("c1", null, runId);
    store.setDraft("c1", "newer");
    store.setDraft("c1", "original");
    resolve();
    expect(await sending).toBe(true);
    expect(store.getSnapshot().draftsById.c1?.text).toBe("original");
    expect(store.getSnapshot().submissionsById).toEqual({});
  });

  it("does not restore transient state when a request fails after disposal", async () => {
    const { api } = createFakeApi();
    let reject!: (reason: Error) => void;
    api.steerRun = vi.fn(() => new Promise<void>((_resolve, fail) => { reject = fail; }));
    const store = createAppStore(api);
    await store.initialize();
    store.setDraft("c1", "direction");
    const sending = store.submitDraft("c1", null, "run-c1");
    store.dispose();
    reject(new Error("Disconnected"));
    expect(await sending).toBe(false);
    expect(store.getSnapshot().draftsById).toEqual({});
    expect(store.getSnapshot().submissionsById).toEqual({});
  });
});

function child(id: string, parentId: string, status: ConversationSummary["runStatus"] = "running"): ConversationSummary {
  return conversation(id, { parentId, currentRunId: "run-c1", runStatus: status,
    rollupStatus: status === "waiting" ? "needsAttention" : status === "completed" ? "completed" : "active",
    capabilities: { canSend: false, canInterrupt: false, canArchive: false, canRoute: false,
      canRebuildWorktree: false, unavailableReason: "Recorded child activity is read-only." } });
}

function inspectorSnapshot(executionPath: string): InspectorSnapshot {
  return {
    workspace: { mode: "projectless", changes: [], truncated: false },
    executionPath,
    ownedWorktree: false,
    cleanup: { eligible: false, blocker: "notOwned" },
    currentRun: null,
    routing: null,
    handoff: null,
    activeDescendantCount: 0,
  };
}

function conversation(
  id: string,
  overrides: Partial<ConversationSummary> = {},
): ConversationSummary {
  return {
    id,
    title: `Conversation ${id}`,
    parentId: null, hasChildren: false, summary: null,
    capabilities: { canSend: true, canInterrupt: true, canArchive: true, canRoute: true, canRebuildWorktree: false, unavailableReason: null },
    routingProfile: "balanced",
    workspaceId: null,
    archived: false,
    projectRoot: null,
    remote: null,
    currentRunId: `run-${id}`,
    provider: "codex",
    runStatus: "running",
    rollupStatus: "active", newestPendingApprovalId: null, restoredFrom: null, handoff: null,
    instance: "local", updatedAt: "0", contextBudget: { kind: "tokens", tokens: 300000 }, runContextBudget: null, thinkingPreference: { kind: "auto" }, thinkingDecision: null, thinkingConfiguration: null,
    ...overrides,
  };
}

function conversationActions(): Pick<
  AppApi,
  | "setThinkingPreference"
  | "loadTimeline"
  | "loadDiagnostics"
  | "loadEventDetail"
  | "loadApprovals"
  | "loadApprovalDetail"
  | "loadApprovalQuestions"
  | "submitMessage"
  | "setContextBudget"
  | "setModelChoice"
  | "setRoutingProfile"
  | "listModelChoices"
  | "steerRun"
  | "respondToApproval"
  | "interruptRun"
  | "inspectWorkspace"
  | "listRunAudits"
  | "loadRunAudit"
  | "createConversation"
  | "archiveConversation"
  | "listArchivedConversations"
  | "restoreConversation"
  | "rebuildWorktree"
  | "answerEnvironmentProposal"
  | "inspectProject"
  | "pickProjectDirectory"
  | keyof ReturnType<typeof noPlugins>
> {
  return {
    ...noPlugins(),
    setContextBudget: vi.fn(), setThinkingPreference: vi.fn(),
    setModelChoice: vi.fn(), setRoutingProfile: vi.fn(), listModelChoices: vi.fn(),
    loadDiagnostics: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    loadTimeline: vi.fn().mockResolvedValue({ items: [], nextCursor: null, approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null }),
    loadEventDetail: vi.fn(),
    loadApprovals: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    loadApprovalDetail: vi.fn(),
    loadApprovalQuestions: vi.fn(),
    submitMessage: vi.fn(),
    steerRun: vi.fn(),
    respondToApproval: vi.fn(),
    interruptRun: vi.fn(),
    inspectWorkspace: vi.fn(),
    listRunAudits: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    loadRunAudit: vi.fn(),
    createConversation: vi.fn(),
    archiveConversation: vi.fn(),
    listArchivedConversations: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    restoreConversation: vi.fn(), rebuildWorktree: vi.fn(), answerEnvironmentProposal: vi.fn(),
    inspectProject: vi.fn().mockResolvedValue({ isGit: true }),
    pickProjectDirectory: vi.fn().mockResolvedValue(null),
  };
}

describe("models and routing", () => {
  it("saves a provider's model and the routing profile into the conversation", async () => {
    const { api } = createFakeApi();
    const store = createAppStore(api);
    await store.initialize();
    await store.setModelChoice("c1", "claude", "opus");
    expect(api.setModelChoice).toHaveBeenLastCalledWith({ instance: "local", conversationId: "c1", provider: "claude", model: "opus" });
    expect(store.getSnapshot().conversationsById.c1?.modelChoices).toEqual({ claude: "opus" });
    await store.setModelChoice("c1", "devin", "invented-devin-model");
    await store.setModelChoice("c1", "claude", null);
    expect(api.setModelChoice).toHaveBeenLastCalledWith({ instance: "local", conversationId: "c1", provider: "claude", model: null });
    expect(store.getSnapshot().conversationsById.c1?.modelChoices).toEqual({ devin: "invented-devin-model" });
    await store.setRoutingProfile("c1", "usageBalance");
    expect(api.setRoutingProfile).toHaveBeenCalledExactlyOnceWith({ instance: "local", conversationId: "c1", routingProfile: "usageBalance" });
    expect(store.getSnapshot().conversationsById.c1?.routingProfile).toBe("usageBalance");
  });

  it("throws a refused save and leaves the conversation as it was", async () => {
    const { api } = createFakeApi();
    api.setModelChoice = vi.fn().mockRejectedValue(new Error("The conversation is archived."));
    api.setRoutingProfile = vi.fn().mockRejectedValue(new Error("The conversation is archived."));
    const store = createAppStore(api);
    await store.initialize();
    await expect(store.setModelChoice("c1", "claude", "opus")).rejects.toThrow("The conversation is archived.");
    await expect(store.setRoutingProfile("c1", "usageBalance")).rejects.toThrow("The conversation is archived.");
    expect(store.getSnapshot().conversationsById.c1?.modelChoices).toBeUndefined();
    expect(store.getSnapshot().conversationsById.c1?.routingProfile).toBe("balanced");
  });

  it("refuses an observed child's settings without asking the instance", async () => {
    const { api } = createFakeApi();
    api.listConversations = vi.fn(async () => ({ items: [child("reviewer", "c1")], nextCursor: null, cloud: "off" as const }));
    const store = createAppStore(api);
    await store.initialize();
    await expect(store.setModelChoice("reviewer", "claude", "opus")).rejects.toThrow("This conversation is read-only.");
    await expect(store.setRoutingProfile("reviewer", "bestFit")).rejects.toThrow("This conversation is read-only.");
    expect(api.setModelChoice).not.toHaveBeenCalled();
    expect(api.setRoutingProfile).not.toHaveBeenCalled();
  });

  it("keeps each provider's model list, read from the app's instance", async () => {
    const { api } = createFakeApi();
    const list = (ai: "claude" | "devin", stale: boolean) => ({ ai, fetchedAt: "2026-12-25T00:00:00Z", stale, families: [
      { id: `${ai}-family`, label: "Invented", options: [{ model: `${ai}-model`, effort: "high", fast: false, label: "Invented High", window: null }] },
    ] });
    api.listModelChoices = vi.fn(async ({ provider, refresh }) => list(provider === "devin" ? "devin" : "claude", !refresh));
    const store = createAppStore(api);
    await store.initialize();
    expect(store.getSnapshot().modelChoicesByProvider).toEqual({});
    await expect(store.loadModelChoices("devin", false)).resolves.toEqual(list("devin", true));
    expect(api.listModelChoices).toHaveBeenLastCalledWith({ instance: "local", provider: "devin", refresh: false });
    await store.loadModelChoices("claude", false);
    await store.loadModelChoices("devin", true);
    expect(store.getSnapshot().modelChoicesByProvider).toEqual({ devin: list("devin", false), claude: list("claude", true) });
    // A list that can't be read is thrown, and the one kept stays.
    api.listModelChoices = vi.fn().mockRejectedValue(new Error("devin isn't installed"));
    await expect(store.loadModelChoices("devin", true)).rejects.toThrow("devin isn't installed");
    expect(store.getSnapshot().modelChoicesByProvider.devin).toEqual(list("devin", false));
    // Another instance runs other CLIs, so its lists are read again.
    store.setInstance("cloud");
    expect(store.getSnapshot().modelChoicesByProvider).toEqual({});
  });
});

function createFakeApi() {
  let eventHandler: ((event: AppEvent) => void) | null = null;
  let firstTitle = "Project work";
  const calls = {
    listen: 0,
    conversations: 0,
    childCursors: [] as Array<string | null>,
  };

  const api: AppApi = {
    ...noPlugins(),
    setContextBudget: vi.fn(), setThinkingPreference: vi.fn(),
    setModelChoice: vi.fn(), setRoutingProfile: vi.fn(), listModelChoices: vi.fn(),
    getBootstrap: vi.fn().mockResolvedValue({
      providers: [
        {
          id: "codex",
          installed: true,
          available: true,
          version: "1.0.0",
          diagnostic: null,
          capabilities: ["streaming"],
        },
      ],
    }),
    listConversations: vi.fn(async ({ cursor }) => {
      calls.conversations += 1;
      if (cursor === null) {
        return {
          items: [
            conversation("c1", {
              title: firstTitle,
              projectRoot: "/work/alpha",
            }),
          ],
          nextCursor: "conversations-2", cloud: "off" as const,
        };
      }
      return {
        items: [
          conversation("c2", {
            title: "Queued idea",
            runStatus: "queued",
            rollupStatus: "active",
          }),
        ],
        nextCursor: null, cloud: "off" as const,
      };
    }),
    loadConversation: vi.fn(async ({ conversationId }) => {
      if (conversationId === "c1") {
        return conversation("c1", {
          title: firstTitle,
          projectRoot: "/work/alpha",
        });
      }
      if (conversationId === "researcher") return child("researcher", "reviewer", "waiting");
      if (conversationId === "reviewer" || conversationId === "sibling") return child(conversationId, "c1");
      return conversation("c2", {
        title: "Queued idea",
        runStatus: "queued",
        rollupStatus: "active",
      });
    }),
    listChildConversations: vi.fn(async ({ parentId, cursor }) => {
      calls.childCursors.push(cursor);
      if (parentId === "reviewer") return { items: [child("researcher", "reviewer", "waiting")], nextCursor: null, cloud: "off" as const };
      if (parentId !== "c1") return { items: [], nextCursor: null, cloud: "off" as const };
      return cursor === null
        ? { items: [{ ...child("reviewer", "c1"), hasChildren: true }], nextCursor: "children-2", cloud: "off" as const }
        : { items: [child("sibling", "c1")], nextCursor: null, cloud: "off" as const };
    }),
    loadConversationPath: vi.fn(async ({ conversationId }) => ({
      items: [conversation("c1"), child(conversationId, "c1")],
      truncated: false, ownerConversationId: "c1",
    })),
    loadDiagnostics: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    loadTimeline: vi.fn().mockResolvedValue({
      items: [], nextCursor: null, approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null,
    }),
    loadEventDetail: vi.fn(),
    loadApprovals: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    loadApprovalDetail: vi.fn(),
    loadApprovalQuestions: vi.fn(),
    submitMessage: vi.fn(),
    steerRun: vi.fn(),
    respondToApproval: vi.fn(),
    interruptRun: vi.fn(),
    inspectWorkspace: vi.fn(),
    listRunAudits: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    loadRunAudit: vi.fn(),
    createConversation: vi.fn(),
    archiveConversation: vi.fn(),
    listArchivedConversations: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    restoreConversation: vi.fn(), rebuildWorktree: vi.fn(), answerEnvironmentProposal: vi.fn(),
    inspectProject: vi.fn().mockResolvedValue({ isGit: true }),
    pickProjectDirectory: vi.fn().mockResolvedValue(null),
    listenToAppEvents: vi.fn(async (handler) => {
      calls.listen += 1;
      eventHandler = handler;
      return () => {
        eventHandler = null;
      };
    }),
  };

  return {
    api,
    calls,
    emit(event: AppEvent) {
      eventHandler?.(event);
    },
    renameFirst(title: string) {
      firstTitle = title;
    },
  };
}

describe("app store", () => {
  it("delegates folder selection including cancellation and failure", async () => {
    const fake = createFakeApi();
    const failure = new Error("Picker failed");
    fake.api.pickProjectDirectory = vi.fn()
      .mockResolvedValueOnce("/tmp/synthetic-project")
      .mockResolvedValueOnce(null)
      .mockRejectedValueOnce(failure);
    const store = createAppStore(fake.api);
    await expect(store.pickProjectDirectory()).resolves.toBe("/tmp/synthetic-project");
    await expect(store.pickProjectDirectory()).resolves.toBeNull();
    await expect(store.pickProjectDirectory()).rejects.toBe(failure);
    expect(fake.api.pickProjectDirectory).toHaveBeenCalledTimes(3);
    expect(fake.api.inspectProject).not.toHaveBeenCalled();
    expect(fake.api.createConversation).not.toHaveBeenCalled();
  });

  it("retains a late bootstrap diagnostic after a concurrent conversation failure", async () => {
    const fake = createFakeApi();
    let finishBootstrap!: (value: BootstrapSnapshot) => void;
    fake.api.getBootstrap = vi.fn(() => new Promise<BootstrapSnapshot>((resolve) => { finishBootstrap = resolve; }));
    fake.api.listConversations = vi.fn().mockRejectedValue(new Error("Services unavailable"));
    const store = createAppStore(fake.api);
    await store.initialize();
    expect(fake.api.getBootstrap).toHaveBeenCalledOnce();
    expect(fake.api.listConversations).toHaveBeenCalledOnce();
    expect(store.getSnapshot().phase).toBe("error");
    const bootstrap = { providers: [], startupDiagnostic: { code: "storage-error", message: "Cannot open database", action: "Check permissions" } };
    finishBootstrap(bootstrap);
    await waitFor(() => expect(store.getSnapshot().bootstrap).toEqual(bootstrap));
    expect(store.getSnapshot().error).toBe("Services unavailable");
    store.dispose();
  });

  it.each(["retry", "dispose", "event"] as const)("ignores a late bootstrap from before %s", async (transition) => {
    const fake = createFakeApi();
    let finishBootstrap!: (value: BootstrapSnapshot) => void;
    fake.api.getBootstrap = vi.fn()
      .mockImplementationOnce(() => new Promise<BootstrapSnapshot>((resolve) => { finishBootstrap = resolve; }))
      .mockResolvedValue({ providers: [] });
    fake.api.listConversations = vi.fn()
      .mockRejectedValueOnce(new Error("Services unavailable"))
      .mockResolvedValue({ items: [], nextCursor: null, cloud: "off" as const });
    const store = createAppStore(fake.api);
    await store.initialize();
    if (transition === "retry") await store.retry();
    else if (transition === "dispose") store.dispose();
    else {
      fake.emit({ kind: "reloadRequired", sequence: "1" });
      await waitFor(() => expect(store.getSnapshot().phase).toBe("ready"));
    }
    const before = store.getSnapshot();
    finishBootstrap({ providers: [], startupDiagnostic: { code: "storage-error", message: "Obsolete failure", action: null } });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(store.getSnapshot()).toBe(before);
    store.dispose();
  });

  it("reports a failed bootstrap without waiting for the conversation request", async () => {
    const fake = createFakeApi();
    let finishConversations!: (value: ConversationPage) => void;
    fake.api.getBootstrap = vi.fn().mockRejectedValue(new Error("Bootstrap disconnected"));
    fake.api.listConversations = vi.fn(() => new Promise<ConversationPage>((resolve) => { finishConversations = resolve; }));
    const store = createAppStore(fake.api);
    await store.initialize();
    expect(store.getSnapshot()).toMatchObject({ phase: "error", error: "Bootstrap disconnected", bootstrap: null });
    finishConversations({ items: [], nextCursor: null, cloud: "off" as const });
    store.dispose();
  });

  it("adds and selects a newly created projectless conversation on an empty install", async () => {
    const fake = createFakeApi();
    fake.api.listConversations = vi.fn().mockResolvedValue({ items: [], nextCursor: null, cloud: "off" as const });
    fake.api.createConversation = vi.fn().mockResolvedValue(conversation("new", {
      currentRunId: null, provider: null, runStatus: null, rollupStatus: null,
    }));
    const store = createAppStore(fake.api);
    await store.initialize();

    await store.createConversation({
      instance: "local", title: "Fresh work", objective: "Explore", constraints: [],
      workspace: { kind: "projectless" }, routingProfile: "balanced",
    });

    expect(fake.api.createConversation).toHaveBeenCalledWith(expect.objectContaining({
      workspace: { kind: "projectless" },
    }));
    expect(store.getSnapshot().selectedConversationId).toBe("new");
    expect(store.getSnapshot().conversationIds).toEqual(["new"]);
  });

  it("archives the selected conversation and selects the next active conversation", async () => {
    const fake = createFakeApi();
    fake.api.archiveConversation = vi.fn().mockResolvedValue(undefined);
    const store = createAppStore(fake.api);
    await store.initialize();

    await store.archiveConversation("c1");

    expect(fake.api.archiveConversation).toHaveBeenCalledWith({ instance: "local", conversationId: "c1" });
    expect(store.getSnapshot().conversationsById.c1).toBeUndefined();
    expect(store.getSnapshot().selectedConversationId).toBe("c2");
  });

  it("shows a moved chat where it moved, and its marker where it was never replaces it", async () => {
    const fake = createFakeApi();
    const moved = conversation("c1", { instance: "cloud", runStatus: "completed", rollupStatus: "completed" });
    fake.api.moveConversation = vi.fn().mockResolvedValue(moved);
    const marker = conversation("c1", { handoff: { moved: true, to: "cloud" }, capabilities: { canSend: false, canInterrupt: false, canArchive: true, canRoute: false, canRebuildWorktree: false, unavailableReason: "Moved to the cloud. Continue it there." } });
    fake.api.loadConversation = vi.fn(async ({ instance }) => instance === "cloud" ? moved : marker);
    const store = createAppStore(fake.api);
    await store.initialize();

    await store.moveConversation("c1", "to_cloud");

    expect(fake.api.moveConversation).toHaveBeenCalledWith({ conversationId: "c1", direction: "to_cloud" });
    expect(store.getSnapshot().conversationsById.c1?.instance).toBe("cloud");
    fake.emit({ kind: "conversationChanged", sequence: "1", instance: "local", conversationId: "c1" });
    await waitFor(() => expect(fake.api.loadConversation).toHaveBeenCalledWith({ instance: "local", conversationId: "c1" }));
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(store.getSnapshot().conversationsById.c1).toEqual(moved);
  });

  it("reads a chat again after its move fails or is called off", async () => {
    const fake = createFakeApi();
    fake.api.moveConversation = vi.fn().mockRejectedValue(new Error("Devin chats can't move."));
    const store = createAppStore(fake.api);
    await store.initialize();
    const loads = vi.mocked(fake.api.loadConversation).mock.calls.length;

    await expect(store.moveConversation("c1", "to_cloud")).rejects.toThrow("Devin chats can't move.");
    await expect(store.moveConversation("c1", "to_mac", "/invented/widgets")).rejects.toThrow();
    expect(fake.api.moveConversation).toHaveBeenLastCalledWith({ conversationId: "c1", direction: "to_mac", repoFolder: "/invented/widgets" });
    await store.cancelMove("c1");

    expect(fake.api.cancelMove).toHaveBeenCalledWith({ conversationId: "c1" });
    await waitFor(() => expect(vi.mocked(fake.api.loadConversation).mock.calls.length).toBeGreaterThan(loads));
  });

  it("removes and reselects when a targeted refresh reports the selection archived", async () => {
    const fake = createFakeApi();
    fake.api.loadConversation = vi.fn().mockResolvedValue(conversation("c1", { archived: true }));
    const store = createAppStore(fake.api);
    await store.initialize();

    fake.emit({ kind: "conversationChanged", sequence: "1", instance: "local", conversationId: "c1" });

    await waitFor(() => expect(store.getSnapshot().conversationsById.c1).toBeUndefined());
    expect(store.getSnapshot().selectedConversationId).toBe("c2");
  });

  it("globally serializes workspace inspection and coalesces to the latest selection", async () => {
    const fake = createFakeApi();
    const requests: string[] = [];
    const resolvers: Array<(value: InspectorSnapshot) => void> = [];
    let inFlight = 0;
    let maxInFlight = 0;
    fake.api.inspectWorkspace = vi.fn(({ conversationId }) => new Promise<InspectorSnapshot>((resolve) => {
      requests.push(conversationId);
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      resolvers.push((value) => { inFlight -= 1; resolve(value); });
    }));
    const store = createAppStore(fake.api);
    const first = store.actions.inspectWorkspace({ conversationId: "c1" });
    const second = store.actions.inspectWorkspace({ conversationId: "c2" });
    const third = store.actions.inspectWorkspace({ conversationId: "c3" });
    expect(requests).toEqual(["c1"]);
    resolvers.shift()?.(inspectorSnapshot("A"));
    await waitFor(() => expect(requests).toEqual(["c1", "c3"]));
    resolvers.shift()?.(inspectorSnapshot("C"));
    await expect(first).resolves.toMatchObject({ executionPath: "A" });
    await expect(second).resolves.toMatchObject({ executionPath: "C" });
    await expect(third).resolves.toMatchObject({ executionPath: "C" });
    expect(maxInFlight).toBe(1);
  });

  it("subscribes once and replaces, rather than mutating, state when events arrive", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await Promise.all([store.initialize(), store.initialize()]);
    const before = store.getSnapshot();

    fake.emit({ kind: "conversationChanged", sequence: "1", instance: "local", conversationId: "c1" });

    const after = store.getSnapshot();
    expect(fake.calls.listen).toBe(1);
    expect(after).not.toBe(before);
    expect(after.lastSequence).toBe("1");
    expect(before.lastSequence).toBeNull();
  });

  it("reloads authoritative state after an event sequence gap", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();

    fake.emit({ kind: "conversationChanged", sequence: "1", instance: "local", conversationId: "c1" });
    await waitFor(() => expect(fake.api.loadConversation).toHaveBeenCalledTimes(1));
    fake.renameFirst("Reloaded after gap");
    fake.emit({ kind: "runChanged", sequence: "3", instance: "local", conversationId: "c1", runId: "run-c1" });

    await waitFor(() => {
      expect(store.getSnapshot().conversationsById.c1?.title).toBe("Reloaded after gap");
    });
    expect(store.getSnapshot().lastSequence).toBe("3");
    expect(store.getSnapshot().conversationVersions.c2).toBe(1);
    expect(fake.calls.conversations).toBeGreaterThanOrEqual(4);
  });

  it("advances the sequence on plugin changes without refreshing conversations", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();
    const listedAtStart = fake.calls.conversations;

    fake.emit({ kind: "conversationChanged", sequence: "1", instance: "local", conversationId: "c1" });
    await waitFor(() => expect(fake.api.loadConversation).toHaveBeenCalledTimes(1));
    fake.emit({ kind: "pluginChanged", sequence: "2", instance: "local", plugin: "fixture-agent", files: ["runs/run-1/drafts.json"] });
    fake.emit({ kind: "conversationChanged", sequence: "3", instance: "local", conversationId: "c1" });

    await waitFor(() => expect(fake.api.loadConversation).toHaveBeenCalledTimes(2));
    expect(store.getSnapshot().lastSequence).toBe("3");
    expect(fake.calls.conversations).toBe(listedAtStart);
    expect(fake.api.listPlugins).toHaveBeenCalledTimes(1);
  });

  it("reads again only the status of the plugin whose files changed, and the list when it may have changed", async () => {
    const fake = createFakeApi();
    const reads: string[] = [];
    fake.api.listPlugins = vi.fn().mockResolvedValue([fixturePlugin(), fixturePlugin({ name: "other-agent" })]);
    fake.api.pluginRequest = vi.fn(async ({ plugin }: { plugin: string }) => {
      reads.push(plugin);
      return actionResult({ stdout: JSON.stringify(fixtureStatus()) });
    });
    const store = createAppStore(fake.api);
    await store.initialize();
    await waitFor(() => expect([...reads].sort()).toEqual(["other-agent", "wooper"]));
    reads.length = 0;

    // Wooper writes a review's files: only its status is read, and not the list.
    fake.emit({ kind: "pluginChanged", sequence: "1", instance: "local", plugin: "wooper", files: ["runs/run-1/drafts.json"] });
    await waitFor(() => expect(reads).toEqual(["wooper"]));
    expect(fake.api.listPlugins).toHaveBeenCalledTimes(1);

    // Its run lock says whether it runs, which the list shows; the other plugin's status still isn't read.
    fake.emit({ kind: "pluginChanged", sequence: "2", instance: "local", plugin: "other-agent", files: ["run.lock/pid"] });
    await waitFor(() => expect(fake.api.listPlugins).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(reads).toEqual(["wooper", "other-agent"]));

    // Events were missed, so every plugin's status is read again, once the list's last read is
    // 2 seconds old.
    reads.length = 0;
    fake.emit({ kind: "pluginChanged", sequence: "4", instance: "local", plugin: "wooper", files: ["runs/run-1/drafts.json"] });
    await waitFor(() => expect([...reads].sort()).toEqual(["other-agent", "wooper"]), { timeout: 3000 });
    store.dispose();
  });

  it("lists the plugins again after a change Prompting Time made, and reads a newly listed plugin's status", async () => {
    const fake = createFakeApi();
    const reads: string[] = [];
    fake.api.listPlugins = vi.fn().mockResolvedValue([fixturePlugin()]);
    fake.api.pluginRequest = vi.fn(async ({ plugin }: { plugin: string }) => {
      reads.push(plugin);
      return actionResult({ stdout: JSON.stringify(fixtureStatus()) });
    });
    const store = createAppStore(fake.api);
    await store.initialize();
    await waitFor(() => expect(reads).toEqual(["wooper"]));

    fake.api.listPlugins = vi.fn().mockResolvedValue([fixturePlugin(), fixturePlugin({ name: "new-agent" })]);
    fake.emit({ kind: "pluginChanged", sequence: "1", instance: "local", plugin: "new-agent", files: [] });
    await waitFor(() => expect(store.getSnapshot().plugins.items.map(({ name }) => name)).toEqual(["wooper", "new-agent"]));
    await waitFor(() => expect(reads).toEqual(["wooper", "new-agent"]));
    store.dispose();
  });

  it("reads a plugin that keeps changing at most once every 2 seconds", async () => {
    const fake = createFakeApi();
    let finishRead: () => void = () => {};
    fake.api.listPlugins = vi.fn().mockResolvedValue([fixturePlugin()]);
    fake.api.pluginRequest = vi.fn().mockResolvedValue(actionResult({ stdout: JSON.stringify(fixtureStatus()) }));
    const store = createAppStore(fake.api);
    await store.initialize();
    await waitFor(() => expect(fake.api.pluginRequest).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(store.getSnapshot().plugins.statuses.wooper).toBeDefined());

    vi.useFakeTimers();
    try {
      vi.mocked(fake.api.pluginRequest).mockImplementationOnce(() => new Promise((resolve) => {
        finishRead = () => resolve(actionResult({ stdout: JSON.stringify(fixtureStatus()) }));
      }));
      fake.emit({ kind: "pluginChanged", sequence: "1", instance: "local", plugin: "wooper", files: ["a.json"] });
      fake.emit({ kind: "pluginChanged", sequence: "2", instance: "local", plugin: "wooper", files: ["b.json"] });
      await vi.advanceTimersByTimeAsync(500);
      expect(fake.api.pluginRequest).toHaveBeenCalledTimes(2);
      finishRead();
      // The change during the read reads again 2 seconds after the read started, not as it ends.
      await vi.advanceTimersByTimeAsync(1499);
      expect(fake.api.pluginRequest).toHaveBeenCalledTimes(2);
      await vi.advanceTimersByTimeAsync(1);
      expect(fake.api.pluginRequest).toHaveBeenCalledTimes(3);
    } finally {
      vi.useRealTimers();
      store.dispose();
    }
  });

  it("lists plugins and reads the status of each one that can run it, stopped or not", async () => {
    const fake = createFakeApi();
    const status = fixtureStatus();
    fake.api.listPlugins = vi.fn().mockResolvedValue([
      fixturePlugin(),
      fixturePlugin({ name: "stopped-agent", process: { kind: "notRunning", exit: null } }),
      fixturePlugin({ name: "broken-agent", process: { kind: "notRunning", exit: null }, prerequisites: [{ command: "gh", purpose: "Reads pull requests.", needed: true, path: null }] }),
    ]);
    fake.api.pluginRequest = vi.fn().mockResolvedValue(actionResult({ stdout: JSON.stringify(status) }));
    const store = createAppStore(fake.api);
    await store.initialize();

    await waitFor(() => expect(store.getSnapshot().plugins.statuses).toEqual({ wooper: { value: status, error: null }, "stopped-agent": { value: status, error: null } }));
    const plugins = store.getSnapshot().plugins;
    expect(plugins.loaded).toBe(true);
    expect(plugins.items.map(({ name }) => name)).toEqual(["wooper", "stopped-agent", "broken-agent"]);
    expect(fake.api.pluginRequest).toHaveBeenCalledTimes(2);
    expect(fake.api.pluginRequest).not.toHaveBeenCalledWith(expect.objectContaining({ plugin: "broken-agent" }));
  });

  it("keeps reading the other plugins while one plugin's status hangs", async () => {
    const fake = createFakeApi();
    const status = fixtureStatus();
    fake.api.listPlugins = vi.fn().mockResolvedValue([fixturePlugin(), fixturePlugin({ name: "stuck-agent" })]);
    let finishStuck: (error: Error) => void = () => {};
    let quickReads = 0;
    fake.api.pluginRequest = vi.fn(({ plugin }: { plugin: string }) => plugin === "stuck-agent"
      ? new Promise<never>((_, reject) => { finishStuck = reject; })
      : Promise.resolve(actionResult({ stdout: JSON.stringify({ ...status, read: ++quickReads }) })));
    const store = createAppStore(fake.api);
    await store.initialize();

    await waitFor(() => expect(store.getSnapshot().plugins.statuses.wooper?.value).toMatchObject({ read: 1 }));
    expect(store.getSnapshot().plugins.items.map(({ name }) => name)).toEqual(["wooper", "stuck-agent"]);
    expect(store.getSnapshot().plugins.statuses["stuck-agent"]).toBeUndefined();

    // Changes while stuck-agent's status still runs read wooper's again, and ask stuck-agent's
    // nothing more until its read ends.
    fake.emit({ kind: "pluginChanged", sequence: "1", instance: "local", plugin: "wooper", files: ["runs/run-1/drafts.json"] });
    fake.emit({ kind: "pluginChanged", sequence: "2", instance: "local", plugin: "stuck-agent", files: ["runs/run-1/drafts.json"] });
    await waitFor(() => expect(store.getSnapshot().plugins.statuses.wooper?.value).toMatchObject({ read: 2 }));
    expect(vi.mocked(fake.api.pluginRequest).mock.calls.filter(([request]) => request.plugin === "stuck-agent")).toHaveLength(1);

    finishStuck(new Error("status took longer than 120 s and was stopped."));
    await waitFor(() => expect(store.getSnapshot().plugins.statuses["stuck-agent"]).toEqual({ value: null, error: "status took longer than 120 s and was stopped." }));
  });

  it("says a status larger than Prompting Time reads was cut off, rather than that it is not JSON", async () => {
    const fake = createFakeApi();
    fake.api.listPlugins = vi.fn().mockResolvedValue([fixturePlugin()]);
    fake.api.pluginRequest = vi.fn().mockResolvedValue(actionResult({ stdout: '{"format": 2, "items": [', stdoutTruncated: true }));
    const store = createAppStore(fake.api);
    await store.initialize();

    await waitFor(() => expect(store.getSnapshot().plugins.statuses).toEqual({
      wooper: { value: null, error: "The status action's output was larger than 8 MiB, the most Prompting Time reads." },
    }));
  });

  it("stops and starts a plugin and shows its new snapshot before reading the plugins again", async () => {
    const fake = createFakeApi();
    const stopped = fixturePlugin({ process: { kind: "notRunning", exit: null } });
    fake.api.listPlugins = vi.fn().mockResolvedValue([fixturePlugin()]);
    fake.api.pluginRequest = vi.fn().mockResolvedValue(actionResult({ stdout: JSON.stringify(fixtureStatus()) }));
    fake.api.stopPlugin = vi.fn().mockResolvedValue(stopped);
    fake.api.startPlugin = vi.fn().mockResolvedValue(fixturePlugin({ process: { kind: "started", pid: 77 } }));
    const store = createAppStore(fake.api);
    await store.initialize();
    await waitFor(() => expect(store.getSnapshot().plugins.loaded).toBe(true));

    fake.api.listPlugins = vi.fn().mockResolvedValue([stopped]);
    await store.stopPlugin("wooper");
    expect(fake.api.stopPlugin).toHaveBeenCalledExactlyOnceWith({ instance: "local", plugin: "wooper" });
    expect(store.getSnapshot().plugins.items[0]!.process).toEqual({ kind: "notRunning", exit: null });
    await waitFor(() => expect(fake.api.listPlugins).toHaveBeenCalled());

    let listStarted: (plugins: PluginSnapshot[]) => void = () => {};
    fake.api.listPlugins = vi.fn(() => new Promise<PluginSnapshot[]>((resolve) => { listStarted = resolve; }));
    await store.startPlugin("wooper");
    expect(fake.api.startPlugin).toHaveBeenCalledExactlyOnceWith({ instance: "local", plugin: "wooper" });
    expect(store.getSnapshot().plugins.items[0]!.process).toEqual({ kind: "started", pid: 77 });
    await waitFor(() => expect(fake.api.listPlugins).toHaveBeenCalled());
    listStarted([fixturePlugin({ process: { kind: "started", pid: 77 } })]);
    fake.api.stopPlugin = vi.fn().mockRejectedValue(new Error("wooper runs as process 9, which Prompting Time did not start."));
    await expect(store.stopPlugin("wooper")).rejects.toThrow("did not start");
  });

  it("starts a plugin for its page, showing the new snapshot in the window too", async () => {
    const fake = createFakeApi();
    const started = fixturePlugin({ process: { kind: "started", pid: 77 } });
    fake.api.listPlugins = vi.fn().mockResolvedValue([fixturePlugin({ process: { kind: "notRunning", exit: null } })]);
    fake.api.pluginRequest = vi.fn().mockResolvedValue(actionResult({ stdout: JSON.stringify(fixtureStatus()) }));
    fake.api.startPlugin = vi.fn().mockResolvedValue(started);
    const store = createAppStore(fake.api);
    await store.initialize();
    await waitFor(() => expect(store.getSnapshot().plugins.loaded).toBe(true));

    fake.api.listPlugins = vi.fn().mockResolvedValue([started]);
    await expect(store.pluginActions.startPlugin({ plugin: "wooper" })).resolves.toEqual(started);
    expect(fake.api.startPlugin).toHaveBeenCalledExactlyOnceWith({ instance: "local", plugin: "wooper" });
    expect(store.getSnapshot().plugins.items[0]!.process).toEqual({ kind: "started", pid: 77 });
  });

  it("keeps a failed status and unavailable plugins from stopping the conversations", async () => {
    const fake = createFakeApi();
    fake.api.listPlugins = vi.fn().mockResolvedValue([fixturePlugin()]);
    fake.api.pluginRequest = vi.fn().mockResolvedValue(actionResult({ exitCode: 1, stderr: "status: no state folder\n" }));
    const store = createAppStore(fake.api);
    await store.initialize();
    await waitFor(() => expect(store.getSnapshot().plugins.statuses.wooper).toEqual({ value: null, error: "status: no state folder" }));

    const unavailable = createFakeApi();
    unavailable.api.listPlugins = vi.fn().mockRejectedValue(new Error("Plugins are unavailable in this session."));
    const other = createAppStore(unavailable.api);
    await other.initialize();
    await waitFor(() => expect(other.getSnapshot().plugins.error).toBe("Plugins are unavailable in this session."));
    expect(other.getSnapshot().phase).toBe("ready");
    expect(other.getSnapshot().conversationIds.length).toBeGreaterThan(0);
  });

  it("adds an installed plugin and reads the plugins again", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();
    await waitFor(() => expect(fake.api.listPlugins).toHaveBeenCalledTimes(1));
    const installed = fixturePlugin({ source: { kind: "folder", path: "/synthetic/wooper" }, process: { kind: "notRunning", exit: null } });
    fake.api.installPlugin = vi.fn().mockResolvedValue({ kind: "installed", plugin: installed });
    const listed = vi.fn().mockResolvedValue([installed]);
    fake.api.listPlugins = listed;

    const install = store.installPlugin({ kind: "folder", path: "/synthetic/wooper" }, ["machine_storage"]);
    expect(fake.api.installPlugin).toHaveBeenCalledWith({ instance: "local", source: { kind: "folder", path: "/synthetic/wooper" }, access: ["machine_storage"] });
    await expect(install).resolves.toEqual({ kind: "installed", plugin: installed });
    expect(store.getSnapshot().plugins.items).toEqual([installed]);
    await waitFor(() => expect(listed).toHaveBeenCalledTimes(1));
  });

  it("adds nothing while an install asks about the plugin's needs, and puts back a plugin whose access was removed", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();
    const question = { name: "cleaner", title: "Cleaner", version: "0.3.0", replaces: null, asks: ["machine_storage" as const], ownUser: true };
    fake.api.installPlugin = vi.fn().mockResolvedValue({ kind: "asks", question });

    await expect(store.installPlugin({ kind: "folder", path: "/synthetic/cleaner" }, null)).resolves.toEqual({ kind: "asks", question });
    expect(fake.api.installPlugin).toHaveBeenCalledWith({ instance: "local", source: { kind: "folder", path: "/synthetic/cleaner" }, access: null });
    expect(store.getSnapshot().plugins.items).toEqual([]);

    const changed = fixturePlugin({ name: "cleaner", grants: [] });
    fake.api.removePluginAccess = vi.fn().mockResolvedValue(changed);
    fake.api.listPlugins = vi.fn().mockResolvedValue([changed]);
    await store.removePluginAccess("cleaner", "machine_storage");
    expect(fake.api.removePluginAccess).toHaveBeenCalledWith({ instance: "local", plugin: "cleaner", need: "machine_storage" });
    expect(store.getSnapshot().plugins.items).toEqual([changed]);

    const allowed = fixturePlugin({ name: "cleaner", grants: [{ need: "machine_storage", grantedAt: "1", lastUsed: null }] });
    fake.api.allowPluginAccess = vi.fn().mockResolvedValue(allowed);
    fake.api.listPlugins = vi.fn().mockResolvedValue([allowed]);
    await store.allowPluginAccess("cleaner", "machine_storage");
    expect(fake.api.allowPluginAccess).toHaveBeenCalledWith({ instance: "local", plugin: "cleaner", need: "machine_storage" });
    expect(store.getSnapshot().plugins.items).toEqual([allowed]);
  });

  it("derives queued chats, selection, and status-filtered conversations", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();
    const before = store.getSnapshot();

    store.selectConversation("c2");
    store.setStatusFilter("queued");

    const after = store.getSnapshot();
    expect(after.selectedConversationId).toBe("c2");
    expect(selectQueuedConversations(after).map(({ id }) => id)).toEqual(["c2"]);
    expect(selectVisibleConversations(after).map(({ id }) => id)).toEqual(["c2"]);
    expect(before.selectedConversationId).toBe("c1");
    expect(before.statusFilter).toBe("all");
  });

  it("releases a subscription that resolves after disposal", async () => {
    let resolveSubscription!: (unlisten: () => void) => void;
    const unlisten = vi.fn();
    const fake = createFakeApi();
    fake.api.listenToAppEvents = () => new Promise((resolve) => {
      resolveSubscription = resolve;
    });
    const store = createAppStore(fake.api);

    const initializing = store.initialize();
    store.dispose();
    resolveSubscription(unlisten);
    await initializing;

    expect(unlisten).toHaveBeenCalledOnce();
  });

  it("accepts the explicit maximum-sequence rollover handshake and continues at one", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();
    const initialListCalls = fake.calls.conversations;

    fake.renameFirst("After maximum");
    fake.emit({ kind: "reloadRequired", sequence: "18446744073709551615" });
    await waitFor(() => {
      expect(store.getSnapshot().conversationsById.c1?.title).toBe("After maximum");
    });
    fake.renameFirst("After rollover one");
    fake.emit({ kind: "conversationChanged", sequence: "1", instance: "local", conversationId: "c1" });
    await waitFor(() => {
      expect(store.getSnapshot().conversationsById.c1?.title).toBe("After rollover one");
    });
    fake.renameFirst("After rollover two");
    fake.emit({ kind: "runChanged", sequence: "2", instance: "local", conversationId: "c1", runId: "run-c1" });

    await waitFor(() => {
      expect(store.getSnapshot().conversationsById.c1?.title).toBe("After rollover two");
    });
    expect(store.getSnapshot().lastSequence).toBe("2");
    expect(fake.calls.conversations).toBe(initialListCalls + 2);
  });

  it("recovers once when the first post-rollover event is lost, then resumes targeted refreshes", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();
    fake.emit({ kind: "reloadRequired", sequence: "18446744073709551615" });
    await waitFor(() => expect(fake.calls.conversations).toBeGreaterThanOrEqual(4));
    const listCallsAfterMaximum = fake.calls.conversations;
    vi.mocked(fake.api.loadConversation).mockClear();

    fake.renameFirst("Recovered after lost one");
    fake.emit({ kind: "conversationChanged", sequence: "2", instance: "local", conversationId: "c1" });
    await waitFor(() => {
      expect(store.getSnapshot().conversationsById.c1?.title).toBe("Recovered after lost one");
    });
    expect(fake.calls.conversations).toBe(listCallsAfterMaximum + 2);
    expect(fake.api.loadConversation).not.toHaveBeenCalled();

    fake.renameFirst("Targeted after recovery");
    fake.emit({ kind: "runChanged", sequence: "3", instance: "local", conversationId: "c1", runId: "run-c1" });
    await waitFor(() => {
      expect(store.getSnapshot().conversationsById.c1?.title).toBe("Targeted after recovery");
    });
    expect(fake.calls.conversations).toBe(listCallsAfterMaximum + 2);
    expect(fake.api.loadConversation).toHaveBeenCalledTimes(1);
    expect(store.getSnapshot().lastSequence).toBe("3");
  });

  it("rejects an unrelated sequence regression without opening the rollover gate", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();
    fake.emit({ kind: "conversationChanged", sequence: "10", instance: "local", conversationId: "c1" });
    await waitFor(() => expect(fake.api.loadConversation).toHaveBeenCalledTimes(1));
    const titleBeforeRegression = store.getSnapshot().conversationsById.c1?.title;
    const listCalls = fake.calls.conversations;
    vi.mocked(fake.api.loadConversation).mockClear();

    fake.renameFirst("Must stay hidden");
    fake.emit({ kind: "conversationChanged", sequence: "9", instance: "local", conversationId: "c1" });
    await Promise.resolve();

    expect(store.getSnapshot().lastSequence).toBe("10");
    expect(store.getSnapshot().conversationsById.c1?.title).toBe(titleBeforeRegression);
    expect(fake.calls.conversations).toBe(listCalls);
    expect(fake.api.loadConversation).not.toHaveBeenCalled();
  });

  it("discards a live paginated scan changed between pages without losing selection", async () => {
    let handler!: (event: AppEvent) => void;
    let firstPageCalls = 0;
    let moved = false;
    const all = Array.from({ length: 201 }, (_, index) => conversation(`c${index}`));
    const api: AppApi = {
      ...conversationActions(),
      getBootstrap: vi.fn().mockResolvedValue({ providers: [] }),
      listConversations: vi.fn(async ({ cursor }) => {
        if (cursor === null) {
          firstPageCalls += 1;
          if (firstPageCalls === 2) {
            const page = { items: all.slice(0, 200), nextCursor: "older", cloud: "off" as const };
            moved = true;
            handler({ kind: "conversationChanged", sequence: "2", instance: "local", conversationId: "c200" });
            return page;
          }
          const current = moved ? [all[200]!, ...all.slice(0, 200)] : all;
          return { items: current.slice(0, 200), nextCursor: "older", cloud: "off" as const };
        }
        return {
          items: moved ? [all[199]!] : [all[200]!],
          nextCursor: null, cloud: "off" as const,
        };
      }),
      loadConversation: vi.fn(async () => all[200]!),
      listChildConversations: vi.fn().mockResolvedValue({ items: [], nextCursor: null, cloud: "off" as const }),
      loadConversationPath: vi.fn(),
      listenToAppEvents: vi.fn(async (nextHandler) => {
        handler = nextHandler;
        return () => {};
      }),
    };
    const store = createAppStore(api);
    await store.initialize();
    store.selectConversation("c200");
    let publishedIncomplete = false;
    store.subscribe(() => {
      const snapshot = store.getSnapshot();
      if (snapshot.phase === "ready" && !snapshot.conversationIds.includes("c200")) {
        publishedIncomplete = true;
      }
    });

    handler({ kind: "reloadRequired", sequence: "1" });

    await waitFor(() => expect(firstPageCalls).toBeGreaterThanOrEqual(3));
    await waitFor(() => expect(store.getSnapshot().conversationIds).toHaveLength(201));
    expect(store.getSnapshot().selectedConversationId).toBe("c200");
    expect(publishedIncomplete).toBe(false);
  });

  it("coalesces streaming invalidations into a targeted refresh", async () => {
    let handler!: (event: AppEvent) => void;
    const relevant = conversation("c1", { hasChildren: false });
    const unrelated = conversation("c2", { hasChildren: false });
    const archived = conversation("c3", { archived: true });
    const listChildConversations = vi.fn(async ({ parentId }: { parentId: string }) => ({
      items: parentId === "c1" ? [child("reviewer", "c1")] : [], nextCursor: null, cloud: "off" as const,
    }));
    const listConversations = vi.fn().mockResolvedValue({
      items: [relevant, unrelated, archived],
      nextCursor: null,
    });
    const loadConversation = vi.fn().mockResolvedValue({ ...relevant, title: "Streaming" });
    const api: AppApi = {
      ...conversationActions(),
      getBootstrap: vi.fn().mockResolvedValue({ providers: [] }),
      listConversations,
      loadConversation,
      listChildConversations,
      loadConversationPath: vi.fn(),
      listenToAppEvents: vi.fn(async (nextHandler) => {
        handler = nextHandler;
        return () => {};
      }),
    };
    const store = createAppStore(api);
    await store.initialize();
    expect(listChildConversations.mock.calls.map(([request]) => request.parentId)).not.toContain("c3");
    listConversations.mockClear();
    loadConversation.mockClear();
    listChildConversations.mockClear();

    for (let sequence = 1; sequence <= 50; sequence += 1) {
      handler({
        kind: "runChanged",
        sequence: sequence.toString(),
        instance: "local",
        conversationId: "c1",
        runId: "run-c1",
      });
    }

    await waitFor(() => {
      expect(store.getSnapshot().conversationsById.c1?.title).toBe("Streaming");
    });
    expect(listConversations).not.toHaveBeenCalled();
    expect(loadConversation).toHaveBeenCalledTimes(1);
    expect(listChildConversations).not.toHaveBeenCalled();
    expect(store.getSnapshot().conversationVersions.c1).toBe(1);
  });

  it("does not let targeted work from an aborted scan overwrite its authoritative retry", async () => {
    let handler!: (event: AppEvent) => void;
    let resolveAbortedScan!: (page: ConversationPage) => void;
    let resolveStaleTarget!: (value: ConversationSummary) => void;
    let listCalls = 0;
    let targetCalls = 0;
    const initial = conversation("c1", { title: "Initial" });
    const authoritative = conversation("c1", { title: "Authoritative retry" });
    const stale = conversation("c1", { title: "Stale targeted result" });
    const future = conversation("c1", { title: "Future targeted result" });
    const api: AppApi = {
      ...conversationActions(),
      getBootstrap: vi.fn().mockResolvedValue({ providers: [] }),
      listConversations: vi.fn(async (): Promise<ConversationPage> => {
        listCalls += 1;
        if (listCalls === 1) return { items: [initial], nextCursor: null, cloud: "off" as const };
        if (listCalls === 2) {
          return new Promise((resolve) => { resolveAbortedScan = resolve; });
        }
        return { items: [authoritative], nextCursor: null, cloud: "off" as const };
      }),
      loadConversation: vi.fn(async (): Promise<ConversationSummary> => {
        targetCalls += 1;
        if (targetCalls === 1) {
          return new Promise((resolve) => { resolveStaleTarget = resolve; });
        }
        return future;
      }),
      listChildConversations: vi.fn().mockResolvedValue({ items: [], nextCursor: null, cloud: "off" as const }),
      loadConversationPath: vi.fn(),
      listenToAppEvents: vi.fn(async (nextHandler) => {
        handler = nextHandler;
        return () => {};
      }),
    };
    const store = createAppStore(api);
    await store.initialize();

    handler({ kind: "reloadRequired", sequence: "1" });
    await waitFor(() => expect(listCalls).toBe(2));
    handler({ kind: "conversationChanged", sequence: "2", instance: "local", conversationId: "c1" });
    await waitFor(() => expect(targetCalls).toBe(1));
    resolveAbortedScan({
      items: [conversation("c1", { title: "Aborted scan" })],
      nextCursor: null, cloud: "off" as const,
    });
    await waitFor(() => {
      expect(store.getSnapshot().conversationsById.c1?.title).toBe("Authoritative retry");
    });

    resolveStaleTarget(stale);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(store.getSnapshot().conversationsById.c1?.title).toBe("Authoritative retry");

    handler({ kind: "runChanged", sequence: "3", instance: "local", conversationId: "c1", runId: "run-c1" });
    await waitFor(() => {
      expect(store.getSnapshot().conversationsById.c1?.title).toBe("Future targeted result");
    });
    expect(store.getSnapshot().lastSequence).toBe("3");
  });
});

describe("two instances", () => {
  function twoInstanceApi(cloud: ConversationPage["cloud"] = "connected") {
    const fake = createFakeApi();
    const mac = conversation("mac");
    const remote = conversation("remote", { instance: "cloud" });
    fake.api.listConversations = vi.fn().mockResolvedValue({ items: [remote, mac], nextCursor: null, cloud });
    fake.api.loadConversation = vi.fn(async ({ instance, conversationId }) => conversation(conversationId, { instance, title: `Read from ${instance}` }));
    return fake;
  }

  it("keeps each chat's instance and the cloud's status from the list", async () => {
    const { api } = twoInstanceApi("unreachable");
    const store = createAppStore(api);
    await store.initialize();
    expect(store.getSnapshot().cloud).toBe("unreachable");
    expect(store.getSnapshot().conversationsById.remote?.instance).toBe("cloud");
    expect(store.getSnapshot().conversationsById.mac?.instance).toBe("local");
    store.dispose();
  });

  it("reads a changed chat again from the instance its event names", async () => {
    const { api, emit } = twoInstanceApi();
    const store = createAppStore(api);
    await store.initialize();
    emit({ kind: "conversationChanged", sequence: "1", instance: "cloud", conversationId: "remote" });
    await waitFor(() => expect(store.getSnapshot().conversationsById.remote?.title).toBe("Read from cloud"));
    expect(api.loadConversation).toHaveBeenCalledWith({ instance: "cloud", conversationId: "remote" });
    // A cloud chat the list hasn't shown yet, such as one started from Slack, is read from the cloud too.
    emit({ kind: "conversationChanged", sequence: "2", instance: "cloud", conversationId: "from-slack" });
    await waitFor(() => expect(store.getSnapshot().conversationsById["from-slack"]?.instance).toBe("cloud"));
    expect(api.loadConversation).toHaveBeenCalledWith({ instance: "cloud", conversationId: "from-slack" });
    store.dispose();
  });

  it("sends a chat's calls to its instance, and its events' and approvals' to the selected chat's", async () => {
    const { api } = twoInstanceApi();
    const store = createAppStore(api);
    await store.initialize();
    await store.selectConversation("remote");
    await store.actions.loadTimeline({ conversationId: "remote", cursor: null, limit: 10 });
    await store.actions.loadTimeline({ conversationId: "mac", cursor: null, limit: 10 });
    await store.actions.respondToApproval({ approvalId: "approval-1", response: { kind: "approved" } });
    await store.actions.loadEventDetail({ eventId: "event-1" });
    expect(vi.mocked(api.loadTimeline).mock.calls.map(([request]) => request.instance)).toEqual(["cloud", "local"]);
    expect(api.respondToApproval).toHaveBeenCalledWith({ instance: "cloud", approvalId: "approval-1", response: { kind: "approved" } });
    expect(api.loadEventDetail).toHaveBeenCalledWith({ instance: "cloud", eventId: "event-1" });
    store.setDraft("remote", "Hello cloud");
    await store.submitDraft("remote", null, null);
    expect(api.submitMessage).toHaveBeenCalledWith(expect.objectContaining({ instance: "cloud", conversationId: "remote", text: "Hello cloud" }));
    store.dispose();
  });

  it("in the cloud, reads only the cloud instance's chats, plugins and archive, and ignores the Mac's changes", async () => {
    window.localStorage.setItem("prompting-time.run-in-cloud", "true");
    const { api, emit } = twoInstanceApi();
    api.listConversations = vi.fn(async ({ instance }) => ({ items: instance === "cloud" ? [conversation("remote", { instance: "cloud" })] : [], nextCursor: null, cloud: "connected" as const }));
    const store = createAppStore(api);
    await store.initialize();
    expect(store.getSnapshot().instance).toBe("cloud");
    expect(store.getSnapshot().conversationIds).toEqual(["remote"]);
    expect(api.listConversations).toHaveBeenCalledWith({ instance: "cloud", cursor: null, limit: expect.any(Number) });
    await waitFor(() => expect(api.listPlugins).toHaveBeenCalledWith({ instance: "cloud" }));

    emit({ kind: "conversationChanged", sequence: "1", instance: "local", conversationId: "mac" });
    emit({ kind: "pluginChanged", sequence: "2", instance: "local", plugin: "wooper", files: null });
    emit({ kind: "conversationChanged", sequence: "3", instance: "cloud", conversationId: "remote" });
    await waitFor(() => expect(store.getSnapshot().conversationsById.remote?.title).toBe("Read from cloud"));
    expect(api.loadConversation).not.toHaveBeenCalledWith(expect.objectContaining({ instance: "local" }));
    expect(store.getSnapshot().conversationsById.mac).toBeUndefined();
    expect(api.listPlugins).toHaveBeenCalledTimes(1);
    expect(store.getSnapshot().lastSequence).toBe("3");

    await store.listArchivedConversations(null);
    expect(vi.mocked(api.listArchivedConversations).mock.calls.map(([request]) => request.instance)).toEqual(["cloud"]);
    await store.executionActions.checkExecutionProvider({ provider: "coreweave" });
    expect(api.checkExecutionProvider).toHaveBeenCalledWith({ instance: "cloud", provider: "coreweave" });
    store.dispose();
  });

  it("switches instance: remembers it, then lists the other instance's chats and plugins", async () => {
    const { api } = twoInstanceApi();
    api.listConversations = vi.fn(async ({ instance }) => ({
      items: instance === "cloud" ? [conversation("remote", { instance: "cloud" })] : [conversation("remote", { instance: "cloud" }), conversation("mac")],
      nextCursor: null, cloud: "connected" as const,
    }));
    const store = createAppStore(api);
    await store.initialize();
    expect(store.getSnapshot().conversationIds).toEqual(["remote", "mac"]);

    store.setInstance("cloud");
    expect(window.localStorage.getItem("prompting-time.run-in-cloud")).toBe("true");
    expect(store.getSnapshot().plugins.loaded).toBe(false);
    await waitFor(() => expect(store.getSnapshot().conversationIds).toEqual(["remote"]));
    await waitFor(() => expect(api.listPlugins).toHaveBeenLastCalledWith({ instance: "cloud" }));
    expect(api.loadExecutionSettings).toHaveBeenLastCalledWith({ instance: "cloud" });

    store.setInstance("local");
    expect(window.localStorage.getItem("prompting-time.run-in-cloud")).toBe("false");
    await waitFor(() => expect(store.getSnapshot().conversationIds).toEqual(["remote", "mac"]));
    store.dispose();
  });

  it("lists the Mac's archived chats, then the cloud's while it is connected", async () => {
    const { api } = twoInstanceApi();
    const archived = (id: string, instance: "local" | "cloud") => ({ instance, id, title: id, projectRoot: null, remote: null, worktreeRemoved: false, worktreeKeptReason: null });
    api.listArchivedConversations = vi.fn(async ({ instance, cursor }) => (instance === "local"
      ? cursor === null ? { items: [archived("mac-1", "local")], nextCursor: "mac-2" } : { items: [archived("mac-2", "local")], nextCursor: null }
      : { items: [archived("cloud-1", "cloud")], nextCursor: null }));
    const store = createAppStore(api);
    await store.initialize();
    const first = await store.listArchivedConversations(null);
    expect(first.items.map(({ id }) => id)).toEqual(["mac-1"]);
    const second = await store.listArchivedConversations(first.nextCursor);
    expect(second.items.map(({ id }) => id)).toEqual(["mac-2", "cloud-1"]);
    expect(second.nextCursor).toBeNull();
    store.dispose();
  });
});

describe("durable child conversation navigation", () => {
  it("loads direct children explicitly, with independent pages for deeper branches", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();
    expect(fake.api.listChildConversations).not.toHaveBeenCalled();
    store.toggleConversation("c1");
    await waitFor(() => expect(store.getSnapshot().conversationsById.reviewer).toBeDefined());
    expect(fake.api.listChildConversations).toHaveBeenCalledWith({ instance: "local", parentId: "c1", cursor: null, limit: 20 });
    expect(store.getSnapshot().conversationsById.researcher).toBeUndefined();
    await store.loadChildPage("c1");
    expect(store.getSnapshot().conversationsById.sibling?.parentId).toBe("c1");
    store.toggleConversation("reviewer");
    await waitFor(() => expect(store.getSnapshot().conversationsById.researcher?.parentId).toBe("reviewer"));
    expect(Object.isFrozen(store.getSnapshot().childPagesById.c1?.pages)).toBe(true);
  });

  it("auto-reveals the selected root's first child once and preserves explicit collapse", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();
    fake.api.loadConversation = vi.fn(async () => conversation("c1", { hasChildren: true }));
    fake.emit({ kind: "runChanged", sequence: "1", instance: "local", conversationId: "c1", runId: "run-c1" });
    await waitFor(() => expect(store.getSnapshot().conversationsById.reviewer).toBeDefined());
    expect(store.getSnapshot().expandedById.c1).toBe(true);
    store.toggleConversation("c1");
    await store.selectConversation("c2");
    await store.selectConversation("c1");
    vi.mocked(fake.api.listChildConversations).mockClear();
    fake.emit({ kind: "runChanged", sequence: "2", instance: "local", conversationId: "c1", runId: "run-c1" });
    await waitFor(() => expect(store.getSnapshot().conversationVersions.c1).toBe(2));
    expect(store.getSnapshot().expandedById.c1).toBe(false);
    expect(fake.api.listChildConversations).not.toHaveBeenCalled();
  });

  it("refreshes an open empty branch when children arrive and keeps closed branches lazy", async () => {
    const fake = createFakeApi();
    fake.api.listChildConversations = vi.fn().mockResolvedValue({ items: [], nextCursor: null, cloud: "off" as const });
    const store = createAppStore(fake.api);
    await store.initialize();
    store.toggleConversation("c1");
    await waitFor(() => expect(store.getSnapshot().childPagesById.c1?.loading).toBe(false));
    vi.mocked(fake.api.listChildConversations).mockResolvedValue({ items: [child("late", "c1")], nextCursor: null, cloud: "off" as const });
    fake.emit({ kind: "runChanged", sequence: "1", instance: "local", conversationId: "c1", runId: "run-c1" });
    await waitFor(() => expect(store.getSnapshot().conversationsById.late).toBeDefined());
    expect(vi.mocked(fake.api.listChildConversations).mock.calls.every(([request]) => request.parentId === "c1")).toBe(true);
  });

  it("coalesces child restarts behind one in-flight read", async () => {
    const fake = createFakeApi();
    const resolvers: Array<(value: ConversationPage) => void> = [];
    fake.api.listChildConversations = vi.fn(() => new Promise<ConversationPage>(resolve => resolvers.push(resolve)));
    const store = createAppStore(fake.api);
    await store.initialize();
    const first = store.loadChildPage("c1", true);
    void store.loadChildPage("c1", true);
    void store.loadChildPage("c1", true);
    expect(fake.api.listChildConversations).toHaveBeenCalledTimes(1);
    resolvers.shift()!({ items: [child("stale", "c1")], nextCursor: null, cloud: "off" as const });
    await waitFor(() => expect(fake.api.listChildConversations).toHaveBeenCalledTimes(2));
    resolvers.shift()!({ items: [child("latest", "c1")], nextCursor: null, cloud: "off" as const });
    await first;
    expect(store.getSnapshot().conversationsById.latest).toBeDefined();
    expect(store.getSnapshot().conversationsById.stale).toBeUndefined();
  });

  it("preserves a manually paged open branch across run updates with coherent newest-first cursors", async () => {
    const fake = createFakeApi();
    let children = Array.from({ length: 60 }, (_, index) => child(`sibling-${index}`, "c1"));
    fake.api.listChildConversations = vi.fn(async ({ parentId, cursor, limit }) => {
      if (parentId !== "c1") return { items: [], nextCursor: null, cloud: "off" as const };
      const offset = cursor ? children.findIndex(item => item.id === cursor) + 1 : 0;
      const items = children.slice(offset, offset + limit);
      return { items, nextCursor: offset + items.length < children.length ? items.at(-1)!.id : null, cloud: "off" as const };
    });
    const store = createAppStore(fake.api);
    await store.initialize();
    store.toggleConversation("c1");
    await waitFor(() => expect(store.getSnapshot().childPagesById.c1?.loading).toBe(false));
    await store.loadChildPage("c1");
    store.toggleConversation("sibling-30");
    await waitFor(() => expect(store.getSnapshot().childPagesById["sibling-30"]?.loading).toBe(false));
    const previousIds = store.getSnapshot().childPagesById.c1!.pages.flatMap(page => page.ids);

    fake.emit({ kind: "runChanged", sequence: "1", instance: "local", conversationId: "c1", runId: "run-c1" });
    await waitFor(() => expect(store.getSnapshot().conversationVersions.c1).toBe(1));
    await waitFor(() => expect(store.getSnapshot().childPagesById.c1?.loading).toBe(false));
    expect(store.getSnapshot().childPagesById.c1!.pages.flatMap(page => page.ids)).toEqual(previousIds);
    expect(store.getSnapshot().expandedById["sibling-30"]).toBe(true);
    expect(store.getSnapshot().childPagesById.c1?.evicted).toBe(false);

    children = [child("newest", "c1"), ...children];
    await store.loadChildPage("c1", true);
    expect(store.getSnapshot().childPagesById.c1!.pages.flatMap(page => page.ids)).toEqual(children.slice(0, 40).map(item => item.id));
    expect(store.getSnapshot().childPagesById.c1?.evicted).toBe(true);
    await store.loadChildPage("c1");
    expect(store.getSnapshot().childPagesById.c1!.pages.flatMap(page => page.ids)).toEqual(children.slice(0, 60).map(item => item.id));
    await store.loadChildPage("c1");
    expect(store.getSnapshot().childPagesById.c1?.nextCursor).toBeNull();
    await store.loadChildPage("c1", true);
    expect(store.getSnapshot().childPagesById.c1!.pages.flatMap(page => page.ids)).toEqual(children.map(item => item.id));
    expect(store.getSnapshot().childPagesById.c1?.evicted).toBe(false);
  });

  it("keeps eviction explicit when a terminal child page still has an earlier cache gap", async () => {
    const fake = createFakeApi();
    fake.api.listChildConversations = vi.fn(async ({ parentId, cursor, limit }) => {
      const total = parentId === "c1" ? 61 : 40;
      const offset = Number(cursor ?? 0);
      return { items: Array.from({ length: Math.min(limit, total - offset) }, (_, index) => child(`${parentId}-${offset + index}`, parentId)),
        nextCursor: offset + limit < total ? String(offset + limit) : null, cloud: "off" as const };
    });
    const store = createAppStore(fake.api);
    await store.initialize();
    await store.loadChildPage("c1");
    await store.loadChildPage("c2");
    await store.loadChildPage("c2");
    await store.loadChildPage("c1");
    await store.loadChildPage("c1");
    await store.loadChildPage("c1");
    const page = store.getSnapshot().childPagesById.c1!;
    expect(page.nextCursor).toBeNull();
    expect(page.pages[0]?.cursor).not.toBeNull();
    expect(page.pages.flatMap(item => item.ids)).not.toContain("c1-0");
    expect(page.evicted).toBe(true);
  });

  it("reasserts eviction when the shared budget prunes a complete child reload", async () => {
    const fake = createFakeApi();
    fake.api.listChildConversations = vi.fn().mockResolvedValue({
      items: Array.from({ length: 20 }, (_, index) => child(`sibling-${index}`, "c1")), nextCursor: null,
    });
    const chain = Array.from({ length: 63 }, (_, index) => child(`deep-${index}`, index ? `deep-${index - 1}` : "c2"));
    fake.api.loadConversationPath = vi.fn().mockResolvedValue({
      items: [conversation("c2"), ...chain], truncated: false, ownerConversationId: "c2",
    });
    const store = createAppStore(fake.api);
    await store.initialize();
    await store.loadChildPage("c1");
    await store.selectConversation("deep-62");
    expect(store.getSnapshot().childPagesById.c1?.evicted).toBe(true);
    await store.loadChildPage("c1", true);
    expect(store.getSnapshot().childPagesById.c1?.nextCursor).toBeNull();
    expect(store.getSnapshot().childPagesById.c1?.pages).toEqual([]);
    expect(store.getSnapshot().childPagesById.c1?.evicted).toBe(true);
    expect(store.getSnapshot().selectedConversationId).toBe("deep-62");
  });

  it("keeps an existing paged window intact if a refresh fails partway through", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();
    await store.loadChildPage("c1");
    await store.loadChildPage("c1");
    const previous = store.getSnapshot().childPagesById.c1!;
    const load = fake.api.listChildConversations;
    fake.api.listChildConversations = vi.fn(async request => {
      if (request.cursor !== null) throw new Error("Later page unavailable");
      return load(request);
    });
    await store.loadChildPage("c1", true);
    expect(store.getSnapshot().childPagesById.c1?.pages).toEqual(previous.pages);
    expect(store.getSnapshot().childPagesById.c1?.nextCursor).toEqual(previous.nextCursor);
    expect(store.getSnapshot().childPagesById.c1?.error).toBe("Later page unavailable");
  });

  it("reloads a closed cached branch when it is opened again", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();
    store.toggleConversation("c1");
    await waitFor(() => expect(store.getSnapshot().childPagesById.c1?.loading).toBe(false));
    store.toggleConversation("c1");
    vi.mocked(fake.api.listChildConversations).mockResolvedValue({ items: [child("later", "c1")], nextCursor: null, cloud: "off" as const });
    store.toggleConversation("c1");
    await waitFor(() => expect(store.getSnapshot().conversationsById.later).toBeDefined());
  });

  it("refreshes a selected hidden child's history without reading its hidden child pages", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();
    store.toggleConversation("c1");
    await waitFor(() => expect(store.getSnapshot().conversationsById.reviewer).toBeDefined());
    store.toggleConversation("reviewer");
    await waitFor(() => expect(store.getSnapshot().conversationsById.researcher).toBeDefined());
    await store.selectConversation("reviewer");
    store.toggleConversation("c1");
    vi.mocked(fake.api.listChildConversations).mockClear();
    fake.emit({ kind: "runChanged", sequence: "1", instance: "local", conversationId: "c1", runId: "run-c1" });
    await waitFor(() => expect(store.getSnapshot().conversationVersions.reviewer).toBe(1));
    expect(fake.api.listChildConversations).not.toHaveBeenCalled();
    expect(store.getSnapshot().selectedConversationId).toBe("reviewer");
  });

  it("loads missing child windows for visible ancestors revealed by path selection", async () => {
    const fake = createFakeApi();
    fake.api.loadConversationPath = vi.fn(async () => ({ items: [
      conversation("c1", { hasChildren: true }),
      { ...child("reviewer", "c1"), hasChildren: true }, child("researcher", "reviewer"),
    ], truncated: false, ownerConversationId: "c1" }));
    const store = createAppStore(fake.api);
    await store.initialize();
    await store.selectConversation("researcher");
    await waitFor(() => expect(store.getSnapshot().childPagesById.reviewer?.loading).toBe(false));
    expect(store.getSnapshot().childPagesById.c1?.pages).toHaveLength(1);
    expect(store.getSnapshot().selectedConversationId).toBe("researcher");
  });

  it("keeps the selected child's bound run through a parent turn and a root-only full refresh", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();
    await store.loadChildPage("c1");
    await store.selectConversation("reviewer");
    fake.api.loadConversation = vi.fn(async ({ conversationId }) => conversationId === "c1"
      ? conversation("c1", { currentRunId: "run-new" }) : child("reviewer", "c1", "completed"));
    fake.emit({ kind: "runChanged", sequence: "1", instance: "local", conversationId: "c1", runId: "run-new" });
    await waitFor(() => expect(store.getSnapshot().conversationsById.c1?.currentRunId).toBe("run-new"));
    expect(store.getSnapshot().selectedConversationId).toBe("reviewer");
    expect(store.getSnapshot().conversationsById.reviewer?.currentRunId).toBe("run-c1");
    await store.retry();
    await waitFor(() => expect(store.getSnapshot().conversationsById.reviewer?.runStatus).toBe("completed"));
    expect(store.getSnapshot().selectedConversationId).toBe("reviewer");
    expect(store.getSnapshot().conversationIds).toEqual(["c1", "c2"]);
  });

  it("retries failed child pages without changing selection or disclosure", async () => {
    const fake = createFakeApi();
    fake.api.listChildConversations = vi.fn().mockRejectedValueOnce(new Error("Unavailable"))
      .mockResolvedValue({ items: [child("reviewer", "c1")], nextCursor: null, cloud: "off" as const });
    const store = createAppStore(fake.api);
    await store.initialize();
    store.toggleConversation("c1");
    await waitFor(() => expect(store.getSnapshot().childPagesById.c1?.error).toBe("Unavailable"));
    await store.loadChildPage("c1", true);
    expect(store.getSnapshot().expandedById.c1).toBe(true);
    expect(store.getSnapshot().selectedConversationId).toBe("c1");
    expect(store.getSnapshot().childPagesById.c1?.error).toBeNull();
  });

  it("bounds descendants across branches while preserving the selected loaded path", async () => {
    const fake = createFakeApi();
    let page = 0;
    fake.api.listChildConversations = vi.fn(async ({ parentId, cursor }) => {
      if (parentId === "reviewer") return { items: [child("researcher", "reviewer")], nextCursor: null, cloud: "off" as const };
      page += 1;
      return { items: cursor === null ? [child("reviewer", "c1")] :
        Array.from({ length: 20 }, (_, index) => child(`later-${page}-${index}`, "c1")), nextCursor: `next-${page}`, cloud: "off" as const };
    });
    const store = createAppStore(fake.api);
    await store.initialize();
    await store.loadChildPage("c1");
    await store.loadChildPage("reviewer");
    await store.selectConversation("researcher");
    for (let index = 0; index < 6; index++) await store.loadChildPage("c1");
    const snapshot = store.getSnapshot();
    expect(snapshot.selectedConversationId).toBe("researcher");
    expect(snapshot.selectedPath?.ids).toEqual(["c1", "reviewer", "researcher"]);
    expect(Object.values(snapshot.conversationsById).filter(item => item.parentId !== null).length).toBeLessThanOrEqual(80);
    expect(snapshot.childPagesById.c1?.evicted).toBe(true);
    await store.selectConversation("c2");
    expect(store.getSnapshot().conversationsById.researcher).toBeUndefined();
  });

  it("does not retain omitted ancestry beyond the 80-node budget across deep selections", async () => {
    const fake = createFakeApi();
    const chain = Array.from({ length: 110 }, (_, index) => child(`deep-${index}`, index ? `deep-${index - 1}` : "c1"));
    fake.api.loadConversationPath = vi.fn(async ({ conversationId }): Promise<ConversationPath> => {
      const index = chain.findIndex(item => item.id === conversationId);
      return { items: chain.slice(Math.max(0, index - 63), index + 1), truncated: index >= 63, ownerConversationId: "c1" };
    });
    const store = createAppStore(fake.api);
    await store.initialize();
    await store.selectConversation("deep-79");
    await store.selectConversation("deep-99");
    expect(store.getSnapshot().selectedPath?.truncated).toBe(true);
    expect(Object.values(store.getSnapshot().conversationsById).filter(item => item.parentId !== null).length).toBeLessThanOrEqual(80);
  });

  it("fences child pages and truncated selected paths when their root is archived", async () => {
    const fake = createFakeApi();
    let finish!: (page: ConversationPage) => void;
    const store = createAppStore(fake.api);
    await store.initialize();
    await store.selectConversation("detached-child");
    fake.api.listChildConversations = vi.fn(() => new Promise<ConversationPage>(resolve => { finish = resolve; }));
    const loading = store.loadChildPage("c1", true);
    await store.archiveConversation("c1");
    finish({ items: [child("stale", "c1")], nextCursor: null, cloud: "off" as const });
    await loading;
    expect(store.getSnapshot().selectedConversationId).toBe("c2");
    expect(store.getSnapshot().conversationsById["detached-child"]).toBeUndefined();
    expect(store.getSnapshot().conversationsById.stale).toBeUndefined();
    expect(store.getSnapshot().childPagesById.c1).toBeUndefined();
  });

  it("does not republish an archived root from a full refresh that began before archive", async () => {
    const fake = createFakeApi();
    const store = createAppStore(fake.api);
    await store.initialize();
    await store.loadChildPage("c1");
    await store.selectConversation("reviewer");
    let finish!: (bootstrap: BootstrapSnapshot) => void;
    vi.mocked(fake.api.getBootstrap).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    const refreshing = store.retry();
    await waitFor(() => expect(fake.calls.conversations).toBe(4));
    await store.archiveConversation("c1");
    fake.api.listConversations = vi.fn().mockResolvedValue({ items: [conversation("c2")], nextCursor: null, cloud: "off" as const });
    finish({ providers: [] });
    await refreshing;
    expect(store.getSnapshot().conversationIds).toEqual(["c2"]);
    expect(store.getSnapshot().selectedConversationId).toBe("c2");
    expect(store.getSnapshot().conversationsById.reviewer).toBeUndefined();
  });

  it("ignores path failures from before an authoritative full refresh", async () => {
    const fake = createFakeApi();
    let reject!: (reason: Error) => void;
    fake.api.loadConversationPath = vi.fn(() => new Promise<ConversationPath>((_resolve, fail) => { reject = fail; }));
    const store = createAppStore(fake.api);
    await store.initialize();
    const selecting = store.selectConversation("missing");
    await store.retry();
    reject(new Error("Stale path failure"));
    await selecting;
    expect(store.getSnapshot().error).toBeNull();
    expect(store.getSnapshot().selectedConversationId).toBe("c1");
  });

  it("rejects a child page attributed to another parent", async () => {
    const fake = createFakeApi();
    fake.api.listChildConversations = vi.fn().mockResolvedValue({ items: [child("wrong", "c2")], nextCursor: null, cloud: "off" as const });
    const store = createAppStore(fake.api);
    await store.initialize();
    await store.loadChildPage("c1");
    expect(store.getSnapshot().childPagesById.c1?.error).toMatch(/ownership/);
    expect(store.getSnapshot().conversationsById.wrong).toBeUndefined();
  });
});
