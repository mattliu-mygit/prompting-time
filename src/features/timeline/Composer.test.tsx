import { fireEvent, screen, waitFor, within } from "@testing-library/dom";
import { createSignal, flush, Show, type ComponentProps } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentChoices, ContextTokens, ConversationSummary, ProviderInstallation, TimelineItem } from "../../bridge/types";
import { BridgeError } from "../../bridge/api";
import { createAppStore, createSnapshot, type AppApi, type AppStore, type ConversationActions } from "../../app/store";
import { render, settle } from "../../test/render";
import { Composer } from "./Composer";
import { Timeline } from "./Timeline";
import { noPlugins } from "../../test/plugins";

let testStore: AppStore;
let currentActions: ConversationActions;
let saveThinking: AppApi["setThinkingPreference"];
let saveContextBudget: AppApi["setContextBudget"];
let saveModel: AppApi["setModelChoice"];
let saveProfile: AppApi["setRoutingProfile"];
let listChoices: AppApi["listModelChoices"];
let savedConversations: ConversationSummary[];

beforeEach(async () => {
  currentActions = actions();
  savedConversations = [conversation(), conversation({ id: "conversation-2" })];
  saveThinking = vi.fn(async ({ conversationId, preference }) => {
    savedConversations = savedConversations.map(item => item.id === conversationId ? { ...item, thinkingPreference: preference } : item);
  });
  saveContextBudget = vi.fn(async ({ conversationId, preference }) => {
    savedConversations = savedConversations.map(item => item.id === conversationId ? { ...item, contextBudget: preference } : item);
  });
  saveModel = vi.fn(async ({ conversationId, provider, model }) => {
    savedConversations = savedConversations.map(item => item.id === conversationId ? { ...item, modelChoices: { ...item.modelChoices, [provider]: model ?? undefined } } : item);
  });
  saveProfile = vi.fn(async ({ conversationId, routingProfile }) => {
    savedConversations = savedConversations.map(item => item.id === conversationId ? { ...item, routingProfile } : item);
  });
  listChoices = vi.fn(async ({ provider }) => (provider === "claude" ? CLAUDE_CHOICES : CODEX_CHOICES));
  testStore = createAppStore({
    ...noPlugins(),
    ...currentActions,
    submitMessage: request => currentActions.submitMessage(request),
    steerRun: request => currentActions.steerRun(request),
    getBootstrap: vi.fn().mockResolvedValue({ providers, startupDiagnostic: null }),
    setThinkingPreference: request => saveThinking(request),
    setContextBudget: request => saveContextBudget(request),
    setModelChoice: request => saveModel(request), setRoutingProfile: request => saveProfile(request), listModelChoices: request => listChoices(request),
    listConversations: vi.fn(async () => ({ items: savedConversations, nextCursor: null, cloud: "off" as const })),
    loadConversation: vi.fn(async ({ conversationId }) => savedConversations.find(item => item.id === conversationId)!), listChildConversations: vi.fn(), loadConversationPath: vi.fn(),
    listenToAppEvents: vi.fn().mockResolvedValue(() => {}), listRunAudits: vi.fn(),
    loadRunAudit: vi.fn(), createConversation: vi.fn(), archiveConversation: vi.fn(),
    listArchivedConversations: vi.fn().mockResolvedValue({ items: [], nextCursor: null }), restoreConversation: vi.fn(), rebuildWorktree: vi.fn(), answerEnvironmentProposal: vi.fn(),
    inspectProject: vi.fn(), pickProjectDirectory: vi.fn(),
  });
  await testStore.initialize();
});
afterEach(() => testStore.dispose());

type ComposerMount = Omit<ComponentProps<typeof Composer>, "store" | "actions"> & { actions: ConversationActions; key?: string };

/** Renders the Composer as App does: a new one per conversation (or `key`), updated in place otherwise. */
function renderComposer(initial: ComposerMount) {
  currentActions = initial.actions;
  let onMutation = initial.onMutation;
  const [mounted, setMounted] = createSignal(initial);
  const view = render(() => (
    <Show when={mounted().key ?? mounted().conversation.id} keyed>
      {/* A keyed child must take the value to remount when it changes. */}
      {/* eslint-disable-next-line @typescript-eslint/no-unused-vars */}
      {(_key: string) => (
        <Composer
          conversation={mounted().conversation}
          providers={mounted().providers}
          routingProfile={mounted().routingProfile}
          actions={mounted().actions}
          store={testStore}
          onMutation={() => onMutation()}
        />
      )}
    </Show>
  ));
  return {
    ...view,
    rerender(next: ComposerMount) {
      currentActions = next.actions;
      onMutation = next.onMutation;
      setMounted(next);
      flush();
    },
  };
}

/** The Composer for conversation-1 as the store has it, as App passes it; with `saved`, the store first reloads it with those fields. */
function renderConnectedComposer(saved?: Partial<ConversationSummary>): Promise<void> {
  function Connected() {
    const snapshot = createSnapshot(testStore);
    return <Composer conversation={snapshot().conversationsById["conversation-1"]!} providers={providers} routingProfile="bestFit" actions={currentActions} store={testStore} onMutation={vi.fn()} />;
  }
  if (!saved) {
    render(() => <Connected />);
    return Promise.resolve();
  }
  savedConversations = savedConversations.map(item => item.id === "conversation-1" ? { ...item, ...saved } : item);
  return act(() => testStore.retry()).then(() => {
    render(() => <Connected />);
  });
}

/** fireEvent, then Solid's queued updates, as React's fireEvent wraps act. */
const fire = new Proxy(fireEvent, {
  get(target, name: keyof typeof fireEvent) {
    return (element: Element | Window, init?: object) => {
      const result = (target[name] as (element: Element | Window, init?: object) => boolean)(element, init);
      flush();
      return result;
    };
  },
});

/** Runs a test step, then lets promises settle and applies Solid's updates. */
function act(run: () => unknown): Promise<void> {
  const result = run();
  if (result instanceof Promise) return result.then(() => settle());
  flush();
  return Promise.resolve();
}

/** The compact picker's button by Send, named "Agent: " and what it shows. */
const picker = () => screen.getByRole("button", { name: /^Agent: / });
/** The AI the picker shows chosen, from its text on the AI's default model ("Codex · Default model · Auto"), or "Auto" while Auto routes ("Auto · Best fit"). A chosen model's face names no AI ("GPT-6 Sol · Auto"). */
const shownAi = () => picker().textContent!.split(" · ")[0];
/** The read-only chip on the left saying how the agent runs. */
const modeChip = () => document.querySelector<HTMLElement>(".composer-mode")!;
/** The words the mode chip shows. */
const modeText = () => modeChip().querySelector(".sc-composer-chip-text")!.textContent;
const asksFirst = (ai: string) => `${ai} asks you here before each command or edit its own settings don't already allow.`;
const WORKSPACE_SANDBOX = "Codex writes only in the chat's folder, in its sandbox, and asks you here before going past it.";
/** A group in the picker's menu by its label, such as "AI · applies from the next turn" or "Route". */
const menuGroup = (name: string) => within(screen.getByRole("group", { name: new RegExp(`^${name}($|\\s*·)`) }));

async function openPicker() {
  if (picker().getAttribute("aria-expanded") !== "true") fire.click(picker());
  await waitFor(() => expect(picker()).toHaveAttribute("aria-expanded", "true"));
}

/** Opens the picker and chooses `name` in its `group`. */
async function pick(group: string, name: string) {
  await openPicker();
  fire.click(menuGroup(group).getByRole("menuitemradio", { name }));
  await settle();
}

const chooseAi = (name: string) => pick("AI", name);

/** Whether every AI in the picker's menu is off, as while a switch has to wait. */
async function aisDisabled() {
  await openPicker();
  const rows = menuGroup("AI").getAllByRole("menuitemradio");
  const off = rows.every(row => row.getAttribute("aria-disabled") === "true");
  fire.keyDown(screen.getByRole("menu"), { key: "Escape" });
  await waitFor(() => expect(picker()).toHaveAttribute("aria-expanded", "false"));
  return off;
}

/** The context ring's button by Send, named "Context: " and how full the context is. */
const ring = () => screen.getByRole("button", { name: /^Context: / });
/** The "Compacts at" sizes in the ring's popover. */
const sizes = () => within(screen.getByRole("group", { name: "Compacts at" }));

async function openRing() {
  if (ring().getAttribute("aria-expanded") !== "true") fire.click(ring());
  await waitFor(() => expect(ring()).toHaveAttribute("aria-expanded", "true"));
}

/** Opens the ring's popover and chooses a size under "Compacts at". */
async function chooseSize(name: string) {
  await openRing();
  fire.click(sizes().getByRole("radio", { name }));
  await settle();
}

/** How full a conversation's context is, as the runtime reports it after a turn. */
const CONTEXT: ContextTokens = {
  used: 150000, window: 1000000, compacts_at: 300000,
  last_turn: { input: 1200, cache_read: 140000, cache_write: 8000, output: 900 },
  turns_total: { input: 5000, cache_read: 400000, cache_write: 30000, output: 4000 },
};

const CODEX_CHOICES: AgentChoices = {
  ai: "codex", fetchedAt: "2026-12-24T09:30:00Z", stale: false,
  families: [
    { id: "sol", label: "GPT-6 Sol", options: ["low", "medium", "high"].map(effort => ({ model: "gpt-6-sol", effort, fast: false, label: `GPT-6 Sol ${effort}`, window: null })) },
    { id: "mini", label: "GPT-6 Mini", options: ["low", "high"].map(effort => ({ model: "gpt-6-mini", effort, fast: false, label: `GPT-6 Mini ${effort}`, window: null })) },
  ],
};
const CLAUDE_CHOICES: AgentChoices = {
  ai: "claude", fetchedAt: "2026-12-24T09:30:00Z", stale: false,
  families: [{ id: "opus", label: "Opus 5.5", options: ["low", "medium", "high"].map(effort => ({ model: "opus", effort, fast: false, label: `Opus 5.5 ${effort}`, window: null })) }],
};

const providers: ProviderInstallation[] = [
  { id: "codex", installed: true, available: true, version: "1", diagnostic: null, capabilities: ["steering", "interruption"] },
  { id: "claude", installed: true, available: true, version: "2", diagnostic: null, capabilities: ["interruption"] },
];

function conversation(overrides: Partial<ConversationSummary> = {}): ConversationSummary {
  return {
    instance: "local", updatedAt: "0", contextBudget: { kind: "tokens", tokens: 300000 }, runContextBudget: null, thinkingPreference: { kind: "auto" }, thinkingDecision: null, thinkingConfiguration: null,
    id: "conversation-1", title: "Work", workspaceId: null, archived: false,
    parentId: null, hasChildren: false, summary: null,
    capabilities: { canSend: true, canInterrupt: true, canArchive: true, canRoute: true, canRebuildWorktree: false, unavailableReason: null },
    projectRoot: null, remote: null, routingProfile: "bestFit", currentRunId: null, provider: null, runStatus: null,
    rollupStatus: null, newestPendingApprovalId: null, restoredFrom: null, handoff: null, ...overrides,
  };
}

function actions(overrides: Partial<ConversationActions> = {}): ConversationActions {
  return {
    loadDiagnostics: vi.fn(), loadTimeline: vi.fn(), loadEventDetail: vi.fn(), loadApprovals: vi.fn(),
    loadApprovalDetail: vi.fn(), loadApprovalQuestions: vi.fn(),
    submitMessage: vi.fn().mockResolvedValue({ runId: "run-2", status: "queued", provider: "codex", duplicate: false, routingExplanation: "Continuity" }),
    steerRun: vi.fn().mockResolvedValue(undefined), respondToApproval: vi.fn(),
    interruptRun: vi.fn().mockResolvedValue(undefined), inspectWorkspace: vi.fn(), ...overrides,
  };
}

describe("Composer", () => {
  it("blocks send during context save, preserves the draft and visibly rolls back a failed save", async () => {
    let reject!: (reason: Error) => void;
    saveContextBudget = vi.fn(() => new Promise<void>((_, fail) => { reject = fail; }));
    await renderConnectedComposer({ context: CONTEXT });
    fire.input(screen.getByLabelText("Message"), { target: { value: "keep draft" } });
    await chooseSize("500k");
    expect(saveContextBudget).toHaveBeenCalledExactlyOnceWith({ instance: "local", conversationId: "conversation-1", preference: { kind: "tokens", tokens: 500000 } });
    expect(ring()).toBeDisabled();
    expect(picker()).toBeDisabled();
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
    fire.keyDown(screen.getByLabelText("Message"), { key: "Enter" });
    expect(currentActions.submitMessage).not.toHaveBeenCalled();
    await act(async () => reject(new Error("Context save failed")));
    expect(screen.getByRole("alert")).toHaveTextContent("Context save failed");
    expect(ring()).toBeEnabled();
    expect(picker()).toBeEnabled();
    expect(sizes().getByRole("radio", { name: "300k" })).toBeChecked();
    expect(screen.getByLabelText("Message")).toHaveValue("keep draft");
  });

  it("saves next-turn context while busy and sends unchanged steering", async () => {
    renderComposer({ conversation: conversation({ currentRunId: "run", runStatus: "running", provider: "codex", context: CONTEXT }), providers: providers, routingProfile: "bestFit", actions: currentActions, onMutation: vi.fn() });
    expect(picker()).toHaveAttribute("title", "Applies from the next turn.");
    await chooseSize("Default");
    await waitFor(() => expect(ring()).toBeEnabled());
    fire.input(screen.getByLabelText("Message"), { target: { value: "direction" } });
    fire.click(screen.getByRole("button", { name: "Steer Codex" }));
    await waitFor(() => expect(currentActions.steerRun).toHaveBeenCalledExactlyOnceWith({ instance: "local", conversationId: "conversation-1", runId: "run", text: "direction" }));
    expect(saveContextBudget).toHaveBeenCalledExactlyOnceWith({ instance: "local", conversationId: "conversation-1", preference: { kind: "providerDefault" } });
    expect(currentActions.submitMessage).not.toHaveBeenCalled();
  });

  it("the ring by Send shows the conversation's context, its popover offering Default and the four sizes, the conversation's 300k checked", async () => {
    // The ring reports the budget of the turn that last ran (200k); the choice is the conversation's (300k).
    renderComposer({ conversation: conversation({ context: { ...CONTEXT, compacts_at: 200000 } }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(ring()).toHaveAccessibleName("Context: 150k of 200k tokens before it compacts");
    // On the right, before the picker and Send.
    expect(ring().closest(".sc-composer-toolbar-end")).not.toBeNull();
    expect(ring().compareDocumentPosition(picker()) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    await openRing();
    expect(sizes().getAllByRole("radio").map(radio => radio.closest("label")!.textContent)).toEqual(["Default", "200k", "300k", "400k", "500k"]);
    expect(sizes().getByRole("radio", { name: "300k" })).toBeChecked();
    // "Compacts at" is the ring's, not the picker's.
    await openPicker();
    expect(within(screen.getByRole("menu")).queryByRole("group", { name: /^Compacts at/ })).toBeNull();
    expect(menuGroup("Effort").getAllByRole("menuitemradio").length).toBeGreaterThan(0);
  });

  it("before any turn reports the context, the ring is empty, with no usage, and still sets Compacts at; the picker never offers it", async () => {
    const view = renderComposer({ conversation: conversation({ context: null }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(ring()).toHaveAccessibleName("Context: no turn has reported yet");
    expect(ring().closest(".sc-composer-toolbar-end")).not.toBeNull();
    await openRing();
    // No "0 of 0" and no turn's tokens: only the sizes.
    const popover = ring().closest(".sc-context-root")!;
    expect(popover).not.toHaveTextContent(/\d+k? of |Last turn|This chat|read from cache/);
    expect(sizes().getAllByRole("radio").map(radio => radio.closest("label")!.textContent)).toEqual(["Default", "200k", "300k", "400k", "500k"]);
    expect(sizes().getByRole("radio", { name: "300k" })).toBeChecked();
    await chooseSize("400k");
    await waitFor(() => expect(saveContextBudget).toHaveBeenCalledExactlyOnceWith({ instance: "local", conversationId: "conversation-1", preference: { kind: "tokens", tokens: 400000 } }));
    await openPicker();
    expect(within(screen.getByRole("menu")).queryByRole("group", { name: /^Compacts at/ })).toBeNull();
    // A summary from an older cloud build leaves it out, as conversation() does: the same empty ring.
    expect("context" in conversation()).toBe(false);
    view.rerender({ key: "older", conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(ring()).toHaveAccessibleName("Context: no turn has reported yet");
  });

  it("saves immediately, disables send and choice while pending, and restores choice on failure", async () => {
    let reject!: (reason: Error) => void;
    saveThinking = vi.fn(() => new Promise<void>((_, fail) => { reject = fail; }));
    renderConnectedComposer();
    fire.input(screen.getByLabelText("Message"), { target: { value: "keep draft" } });
    await pick("Effort", "High");
    expect(saveThinking).toHaveBeenCalledExactlyOnceWith({ instance: "local", conversationId: "conversation-1", preference: { kind: "manual", level: "high" } });
    expect(picker()).toBeDisabled();
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
    expect(screen.getByLabelText("Message")).toBeEnabled();
    await act(async () => reject(new Error("Preference save failed")));
    expect(screen.getByRole("alert")).toHaveTextContent("Preference save failed");
    expect(menuGroup("Effort").getByRole("menuitemradio", { name: "Auto" })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByLabelText("Message")).toHaveValue("keep draft");
  });

  it("allows next-turn preference changes while steering keeps the active request unchanged", async () => {
    renderComposer({ conversation: conversation({ currentRunId: "run", runStatus: "running", provider: "codex" }), providers: providers, routingProfile: "bestFit", actions: currentActions, onMutation: vi.fn() });
    await pick("Effort", "Low");
    await waitFor(() => expect(picker()).toBeEnabled());
    fire.input(screen.getByLabelText("Message"), { target: { value: "direction" } });
    fire.click(screen.getByRole("button", { name: "Steer Codex" }));
    await waitFor(() => expect(currentActions.steerRun).toHaveBeenCalledExactlyOnceWith({ instance: "local", conversationId: "conversation-1", runId: "run", text: "direction" }));
    expect(saveThinking).toHaveBeenCalledTimes(1);
    expect(currentActions.submitMessage).not.toHaveBeenCalled();
  });

  it("retries the frozen command even after refreshed metadata reveals an active run", async () => {
    const api = actions({ submitMessage: vi.fn().mockRejectedValue(new BridgeError("outcome-unknown", "Unknown outcome", null)) });
    const view = renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    fire.input(screen.getByLabelText("Message"), { target: { value: "review this" } });
    fire.click(screen.getByRole("button", { name: "Send" }));
    await screen.findByRole("button", { name: "Retry send" });
    const original = vi.mocked(api.submitMessage).mock.calls[0]![0];
    view.rerender({ conversation: conversation({ currentRunId: "accepted", runStatus: "running", provider: "codex" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    fire.click(screen.getByRole("button", { name: "Retry send" }));
    await waitFor(() => expect(api.submitMessage).toHaveBeenCalledTimes(2));
    expect(vi.mocked(api.submitMessage).mock.calls[1]![0]).toEqual(original);
    expect(api.steerRun).not.toHaveBeenCalled();
  });
  it("offers saved Auto, Provider default, and the common levels as efforts, each saying what it does", async () => {
    renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    await openPicker();
    expect(menuGroup("Effort").getAllByRole("menuitemradio").map(item => item.textContent)).toEqual(["Auto", "Provider default", "Low", "Medium", "High"]);
    expect(menuGroup("Effort").getByRole("menuitemradio", { name: "Auto" })).toHaveAttribute("aria-checked", "true");
    expect(menuGroup("Effort").getByRole("menuitemradio", { name: "Auto" })).toHaveAttribute("title", "Picks the effort for each turn");
    expect(menuGroup("Effort").getByRole("menuitemradio", { name: "Provider default" })).toHaveAttribute("title", "Your CLI's own setting");
  });

  it("distinguishes a reported configuration with no effort setting from an unreported configuration", () => {
    const view = renderComposer({ conversation: conversation({ provider: "codex", thinkingDecision: { preference: { kind: "providerDefault" }, requestedEffort: null, reason: "Native default." },
      thinkingConfiguration: { model: "fixture", supportedEfforts: [], configuredEffort: null } }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(picker()).toHaveAttribute("title", "Last turn: ran Codex at its default effort; your CLI sets no effort. Native default.");
    view.rerender({ conversation: conversation({ provider: "codex", thinkingDecision: { preference: { kind: "providerDefault" }, requestedEffort: null, reason: "Native default." } }),
      providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(picker()).toHaveAttribute("title", "Last turn: ran Codex at its default effort; your CLI didn't say how it is set. Native default.");
  });

  it("filters extra effort levels by provider and preserves an unsupported saved choice", async () => {
    const saved = conversation({ provider: "codex", thinkingPreference: { kind: "manual", level: "xhigh" },
      thinkingConfiguration: { model: "fixture-model", supportedEfforts: ["low", "medium", "high", "xhigh"], configuredEffort: "medium" },
      thinkingDecision: { preference: { kind: "auto" }, requestedEffort: "high", reason: "Engineering task." } });
    const view = renderComposer({ conversation: saved, providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    await openPicker();
    expect(menuGroup("Effort").getByRole("menuitemradio", { name: "Xhigh" })).toHaveAttribute("aria-checked", "true");
    expect(picker()).toHaveAttribute("title", "Last turn: Auto ran Codex at High effort; your CLI is set to Medium. Engineering task.");
    await chooseAi("Claude");
    await openPicker();
    expect(menuGroup("Effort").getByRole("menuitemradio", { name: "Xhigh" })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByText(/Xhigh isn't among the efforts this model reports/)).toBeVisible();
    view.rerender({ conversation: { ...saved, thinkingPreference: { kind: "auto" } }, providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(menuGroup("Effort").queryByRole("menuitemradio", { name: "Xhigh" })).not.toBeInTheDocument();
  });

  it.each(["empty", "lifecycle", "tool", "message"] as const)("keeps the child completeness caveat visible with %s history", async kind => {
    const child = conversation({ id: "reviewer", parentId: "conversation-1", capabilities: {
      canSend: false, canInterrupt: false, canArchive: false, canRoute: false, canRebuildWorktree: false, unavailableReason: "Recorded activity only.",
    } });
    const items: TimelineItem[] = kind === "empty" ? [] : [{ id: "captured", sequence: "1", conversationId: child.id,
      runId: "run-1", agentId: "child-execution", kind, role: kind === "message" ? "assistant" : null,
      presentation: "normal", provider: "codex", content: "Captured activity", contentBytes: "17", truncated: false, operation: null }];
    const api = actions({ loadTimeline: vi.fn().mockResolvedValue({
      items, nextCursor: null, approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null,
    }) });
    currentActions = api;
    render(() => <><Timeline conversation={child} refreshVersion={0} actions={api} />
      <Composer conversation={child} providers={providers} routingProfile="bestFit" actions={api} store={testStore} onMutation={vi.fn()} /></>);
    await waitFor(() => expect(screen.queryByText("Loading activity…")).not.toBeInTheDocument());
    const composer = within(screen.getByRole("region", { name: "Message composer" }));
    expect(composer.getByText("Captured activity may be incomplete.")).toBeVisible();
    expect(screen.getAllByText("Captured activity may be incomplete.")).toHaveLength(1);
    expect(composer.queryByRole("textbox")).not.toBeInTheDocument();
    expect(composer.queryByRole("combobox")).not.toBeInTheDocument();
    expect(composer.queryByRole("button")).not.toBeInTheDocument();
    if (kind === "message") expect(screen.getByText("Captured activity")).toBeVisible();
    if (kind === "empty") expect(screen.getByText("No recorded activity is available.")).toBeVisible();
  });

  it("does not present the recorded-child completeness caveat on a managed root", () => {
    renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(screen.queryByText("Captured activity may be incomplete.")).not.toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Message" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Send" })).toBeVisible();
  });

  it("explains a read-only root chat without the recorded-child caveat", () => {
    const reason = "This chat's worktree was removed while it was archived, and Prompting Time could not rebuild it.";
    renderComposer({ conversation: conversation({ capabilities: { canSend: false, canInterrupt: false, canArchive: true, canRoute: false, canRebuildWorktree: false, unavailableReason: reason } }),
      providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    const composer = within(screen.getByRole("region", { name: "Message composer" }));
    expect(composer.getByText(reason)).toBeVisible();
    expect(screen.queryByText("Captured activity may be incomplete.")).not.toBeInTheDocument();
    expect(composer.queryByRole("textbox")).not.toBeInTheDocument();
  });

  it("offers Try again on a chat read-only because its worktree couldn't be rebuilt, saying why a retry failed", async () => {
    const reason = "This chat's worktree was removed while it was archived, and Prompting Time could not rebuild it.";
    const rebuild = vi.spyOn(testStore, "rebuildWorktree")
      .mockResolvedValueOnce({ kind: "notRebuilt", reason: "something else now uses its folder" })
      .mockResolvedValueOnce({ kind: "rebuilt" });
    renderComposer({ conversation: conversation({ capabilities: { canSend: false, canInterrupt: false, canArchive: true, canRoute: false, canRebuildWorktree: true, unavailableReason: reason } }),
      providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    const composer = within(screen.getByRole("region", { name: "Message composer" }));
    fireEvent.click(composer.getByRole("button", { name: "Try again" }));
    expect(await composer.findByText("Still couldn't rebuild it: something else now uses its folder.")).toBeVisible();
    fireEvent.click(composer.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(rebuild).toHaveBeenCalledTimes(2));
    expect(rebuild).toHaveBeenCalledWith("conversation-1");
    await waitFor(() => expect(composer.queryByText(/Still couldn't rebuild it/)).not.toBeInTheDocument());
  });

  it("keeps a moving chat read-only, saying where it goes, and calls the move off", async () => {
    const reason = "Moving to the cloud. It takes messages again once the move ends.";
    const callOff = vi.spyOn(testStore, "cancelMove").mockRejectedValueOnce(new Error("The cloud instance didn't answer.")).mockResolvedValueOnce(undefined);
    renderComposer({ conversation: conversation({ handoff: { moved: false, to: "cloud" }, capabilities: { canSend: false, canInterrupt: false, canArchive: false, canRoute: false, canRebuildWorktree: false, unavailableReason: reason } }),
      providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    const composer = within(screen.getByRole("region", { name: "Message composer" }));
    expect(composer.getByText(reason)).toBeVisible();
    expect(composer.queryByRole("textbox")).not.toBeInTheDocument();
    fireEvent.click(composer.getByRole("button", { name: "Call off the move" }));
    expect(await composer.findByText("The cloud instance didn't answer.")).toBeVisible();
    fireEvent.click(composer.getByRole("button", { name: "Call off the move" }));
    await waitFor(() => expect(callOff).toHaveBeenCalledTimes(2));
    expect(callOff).toHaveBeenCalledWith("conversation-1");
  });

  it("shows a moved chat's marker without a way to call the move off", () => {
    const reason = "Moved to the cloud. Continue it there.";
    renderComposer({ conversation: conversation({ handoff: { moved: true, to: "cloud" }, capabilities: { canSend: false, canInterrupt: false, canArchive: true, canRoute: false, canRebuildWorktree: false, unavailableReason: reason } }),
      providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    const composer = within(screen.getByRole("region", { name: "Message composer" }));
    expect(composer.getByText(reason)).toBeVisible();
    expect(composer.queryByRole("button", { name: "Call off the move" })).not.toBeInTheDocument();
  });

  it("restores provider choice, preview and draft across a recorded child visit", async () => {
    const api = actions();
    const view = renderComposer({ key: "parent", conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    fire.input(screen.getByLabelText("Message"), { target: { value: "**Parent draft**" } });
    await chooseAi("Claude");
    fire.click(screen.getByRole("button", { name: "Preview Markdown" }));
    view.rerender({ key: "child", conversation: conversation({ id: "reviewer", parentId: "conversation-1", capabilities: { canSend: false, canInterrupt: false, canArchive: false, canRoute: false, canRebuildWorktree: false, unavailableReason: "Recorded activity only." } }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    view.rerender({ key: "parent", conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    expect(shownAi()).toBe("Claude");
    expect(screen.getByRole("region", { name: "Message preview" })).toHaveTextContent("Parent draft");
    fire.click(screen.getByRole("button", { name: "Edit Markdown" }));
    expect(screen.getByLabelText("Message")).toHaveValue("**Parent draft**");
  });
  it("explains recorded children without exposing parent controls", () => {
    const api = actions();
    renderComposer({ conversation: conversation({ id: "reviewer", parentId: "conversation-1", currentRunId: "parent-run", provider: "codex", runStatus: "running", capabilities: { canSend: false, canInterrupt: false, canArchive: false, canRoute: false, canRebuildWorktree: false, unavailableReason: "Recorded activity only." } }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    expect(screen.getByText("Recorded activity only.")).toBeVisible();
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
    expect(screen.queryByRole("combobox")).not.toBeInTheDocument();
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
    fire.keyDown(screen.getByText("Recorded activity only."), { key: "Enter" });
    expect(api.submitMessage).not.toHaveBeenCalled();
    expect(api.steerRun).not.toHaveBeenCalled();
    expect(api.interruptRun).not.toHaveBeenCalled();
  });
  it("shows the picker by Send with Auto chosen and the profile in its label", async () => {
    renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(picker()).toHaveTextContent(/^Auto · Best fit$/);
    expect(picker()).toHaveAccessibleName("Agent: Auto · Best fit");
    expect(picker().closest(".sc-composer-toolbar-end")).not.toBeNull();
    const bar = picker().closest(".sc-composer-bar")!;
    expect(bar).toContainElement(screen.getByRole("button", { name: "Send" }));
    expect(picker().compareDocumentPosition(screen.getByRole("button", { name: "Send" })) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(screen.getByLabelText("Message").compareDocumentPosition(picker()) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    await openPicker();
    expect(menuGroup("Route").getByRole("menuitemradio", { name: "Auto" })).toHaveAttribute("aria-checked", "true");
    expect(menuGroup("Route").getByRole("menuitemradio", { name: "Auto" })).toHaveAccessibleDescription("Picks the AI for each turn");
    // Routes by shows only while Auto is chosen, the conversation's profile checked.
    expect(menuGroup("Routes by").getAllByRole("menuitemradio").map(item => item.getAttribute("aria-label"))).toEqual(["Best fit", "Usage balance"]);
    expect(menuGroup("Routes by").getByRole("menuitemradio", { name: "Best fit" })).toHaveAttribute("aria-checked", "true");
    expect(menuGroup("Routes by").getByRole("menuitemradio", { name: "Best fit" })).toHaveAccessibleDescription("Keeps the conversation's AI, else the least used");
    expect(menuGroup("Routes by").getByRole("menuitemradio", { name: "Usage balance" })).toHaveAccessibleDescription("The least used AI each turn");
    expect(menuGroup("AI").getAllByRole("menuitemradio").map(item => item.getAttribute("aria-label") ?? item.textContent)).toEqual(["Codex", "Claude"]);
    await pick("Routes by", "Usage balance");
    await waitFor(() => expect(saveProfile).toHaveBeenCalledExactlyOnceWith({ instance: "local", conversationId: "conversation-1", routingProfile: "usageBalance" }));
    expect(JSON.parse(localStorage.getItem("prompting-time.composer-choice")!)).toEqual({ kind: "auto", profile: "usageBalance" });
    await chooseAi("Claude");
    expect(shownAi()).toBe("Claude");
    await openPicker();
    expect(screen.queryByRole("group", { name: /^Routes by/ })).not.toBeInTheDocument();
  });

  it("says how the agent runs in a read-only chip on the left: Asks first for Claude and Devin, Workspace sandbox for Codex", async () => {
    const withDevin = [...providers, { id: "devin", installed: true, available: true, version: "3", diagnostic: null, capabilities: [] } satisfies ProviderInstallation];
    const view = renderComposer({ conversation: conversation(), providers: withDevin, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    // Auto before any turn: the AI the picker shows, the first available, Codex here.
    expect(modeText()).toBe("Workspace sandbox");
    expect(modeChip()).toHaveAttribute("title", WORKSPACE_SANDBOX);
    expect(screen.getByText("Mode: Workspace sandbox")).toBeInTheDocument();
    expect(modeChip().closest(".sc-composer-toolbar")).not.toBeNull();
    expect(modeChip().compareDocumentPosition(screen.getByRole("button", { name: "Preview Markdown" })) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // It only reports: no button, nothing to open or change.
    expect(modeChip().closest("button")).toBeNull();
    expect(modeChip().querySelector("button")).toBeNull();
    await chooseAi("Claude");
    expect(modeText()).toBe("Asks first");
    expect(modeChip()).toHaveAttribute("title", asksFirst("Claude"));
    expect(screen.getByText("Mode: Asks first")).toBeInTheDocument();
    await chooseAi("Devin");
    expect(modeText()).toBe("Asks first");
    expect(modeChip()).toHaveAttribute("title", asksFirst("Devin"));
    await chooseAi("Codex");
    expect(modeText()).toBe("Workspace sandbox");
    // Auto after a turn: the AI that ran it.
    view.rerender({ key: "ran on Claude", conversation: conversation({ id: "conversation-2", provider: "claude" }), providers: withDevin, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(shownAi()).toBe("Auto");
    expect(modeText()).toBe("Asks first");
    view.rerender({ key: "ran on Codex", conversation: conversation({ id: "conversation-2", provider: "codex" }), providers: withDevin, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(modeText()).toBe("Workspace sandbox");
  });

  it("on an install with Devin alone, Auto's mode chip names Devin, the AI Auto would run", () => {
    const devinOnly: ProviderInstallation[] = [{ id: "devin", installed: true, available: true, version: "3", diagnostic: null, capabilities: [] }];
    renderComposer({ conversation: conversation(), providers: devinOnly, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(shownAi()).toBe("Auto");
    expect(modeText()).toBe("Asks first");
    expect(modeChip()).toHaveAttribute("title", asksFirst("Devin"));
  });

  it("names a chosen model and effort on the picker as Ditto does, and the AI only for its default model", async () => {
    renderConnectedComposer();
    await chooseAi("Claude");
    expect(picker()).toHaveTextContent(/^Claude · Default model · Auto$/);
    await pick("Model", "Opus 5.5");
    await waitFor(() => expect(picker()).toHaveTextContent(/^Opus 5.5 · Auto$/));
    await pick("Effort", "High");
    await waitFor(() => expect(picker()).toHaveTextContent(/^Opus 5.5 high$/));
  });

  it("while Auto is chosen, the picker names what Auto ran last turn: the AI, its model and effort; before any turn, how it routes", async () => {
    const ran = conversation({ provider: "claude", thinkingDecision: { preference: { kind: "auto" }, requestedEffort: "high", reason: "Engineering task." },
      thinkingConfiguration: { model: "opus", supportedEfforts: ["low", "high"], configuredEffort: "medium" } });
    const view = renderComposer({ conversation: ran, providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    // The model and effort by the name of Claude's list's option, once the list loads.
    await waitFor(() => expect(picker()).toHaveTextContent(/^Auto · Claude Opus 5\.5 high$/));
    expect(picker()).toHaveAccessibleName("Agent: Auto · Claude Opus 5.5 high");
    // At the CLI's own effort, the effort it is set to; a model no list names, in words, without a maker word the AI repeats.
    view.rerender({ conversation: { ...ran, thinkingDecision: { preference: { kind: "providerDefault" }, requestedEffort: null, reason: "Native default." },
      thinkingConfiguration: { model: "claude-sonnet-5-1", supportedEfforts: [], configuredEffort: "medium" } }, providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(picker()).toHaveTextContent(/^Auto · Claude Sonnet 5\.1 Medium$/);
    // A turn that said neither: the AI alone.
    view.rerender({ conversation: { ...ran, thinkingDecision: null, thinkingConfiguration: null }, providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(picker()).toHaveTextContent(/^Auto · Claude$/);
    view.rerender({ key: "new", conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(picker()).toHaveTextContent(/^Auto · Best fit$/);
  });

  it("while another AI has to wait, Auto can't be chosen either and says why; Routes by stays open while Auto is chosen", async () => {
    const api = actions();
    const view = renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "completed", rollupStatus: "completed" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await chooseAi("Codex");
    view.rerender({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "completed", rollupStatus: "active" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await openPicker();
    const auto = menuGroup("Route").getByRole("menuitemradio", { name: "Auto" });
    expect(auto).toHaveAttribute("aria-disabled", "true");
    expect(auto).toHaveAccessibleDescription("Active child conversations must finish before another turn or provider switch.");
    fire.click(auto);
    await settle();
    expect(picker()).not.toHaveTextContent(/^Auto/);
    fire.keyDown(screen.getByRole("menu"), { key: "Escape" });
    // On Auto, nothing switches by choosing it, so its routing profiles can still change.
    view.rerender({ key: "auto", conversation: conversation({ id: "conversation-2", currentRunId: "run-1", provider: "codex", runStatus: "completed", rollupStatus: "active" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await openPicker();
    expect(menuGroup("Route").getByRole("menuitemradio", { name: "Auto" })).not.toHaveAttribute("aria-disabled", "true");
    expect(menuGroup("Routes by").getByRole("menuitemradio", { name: "Usage balance" })).not.toHaveAttribute("aria-disabled", "true");
  });

  it("has no help button and no decision line", () => {
    renderComposer({ conversation: conversation({ provider: "codex", thinkingDecision: { preference: { kind: "auto" }, requestedEffort: "high", reason: "Engineering task." },
      thinkingConfiguration: { model: "fixture", supportedEfforts: ["high"], configuredEffort: "high" } }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(screen.queryByRole("button", { name: "Composer help" })).not.toBeInTheDocument();
    expect(screen.queryByText(/Auto →|configured High|Prompting Time will explain/)).not.toBeInTheDocument();
    expect(document.querySelector(".thinking-decision, .composer-help-content")).toBeNull();
    expect(screen.queryByRole("combobox")).not.toBeInTheDocument();
  });

  it("choosing an effort saves the thinking preference, including Auto and Provider default", async () => {
    renderConnectedComposer();
    await pick("Effort", "High");
    await waitFor(() => expect(saveThinking).toHaveBeenLastCalledWith({ instance: "local", conversationId: "conversation-1", preference: { kind: "manual", level: "high" } }));
    await waitFor(() => expect(menuGroup("Effort").getByRole("menuitemradio", { name: "High" })).toHaveAttribute("aria-checked", "true"));
    await pick("Effort", "Provider default");
    await waitFor(() => expect(saveThinking).toHaveBeenLastCalledWith({ instance: "local", conversationId: "conversation-1", preference: { kind: "providerDefault" } }));
    await waitFor(() => expect(menuGroup("Effort").getByRole("menuitemradio", { name: "Provider default" })).toHaveAttribute("aria-checked", "true"));
    // On a chosen AI too, before and after its models load.
    await chooseAi("Codex");
    await pick("Effort", "Auto");
    await waitFor(() => expect(saveThinking).toHaveBeenLastCalledWith({ instance: "local", conversationId: "conversation-1", preference: { kind: "auto" } }));
    await waitFor(() => expect(picker()).toHaveTextContent("Default model · Auto"));
    await pick("Effort", "Medium");
    await waitFor(() => expect(saveThinking).toHaveBeenLastCalledWith({ instance: "local", conversationId: "conversation-1", preference: { kind: "manual", level: "medium" } }));
    expect(saveThinking).toHaveBeenCalledTimes(4);
  });

  it("choosing a model saves it for that provider", async () => {
    // On the cloud instance, where a chosen Codex model applies.
    await renderConnectedComposer({ instance: "cloud" });
    await chooseAi("Codex");
    expect(JSON.parse(localStorage.getItem("prompting-time.composer-choice")!)).toEqual({ kind: "provider", provider: "codex" });
    await pick("Model", "GPT-6 Mini");
    await waitFor(() => expect(saveModel).toHaveBeenCalledExactlyOnceWith({ instance: "cloud", conversationId: "conversation-1", provider: "codex", model: "gpt-6-mini" }));
    await waitFor(() => expect(picker()).toHaveTextContent("GPT-6 Mini · Auto"));
    expect(saveThinking).not.toHaveBeenCalled();
    expect(testStore.getSnapshot().conversationsById["conversation-1"]!.modelChoices).toEqual({ codex: "gpt-6-mini" });
    expect(JSON.parse(localStorage.getItem("prompting-time.composer-choice")!)).toEqual({ kind: "provider", provider: "codex", model: "gpt-6-mini" });
    // A model's own effort saves the thinking level; the model stays.
    await pick("Effort", "High");
    await waitFor(() => expect(saveThinking).toHaveBeenCalledExactlyOnceWith({ instance: "cloud", conversationId: "conversation-1", preference: { kind: "manual", level: "high" } }));
    expect(saveModel).toHaveBeenCalledTimes(1);
  });

  it("the tooltip says what the chosen AI ran last turn, and that a model for Codex on this Mac applies only on the cloud instance", async () => {
    const onMac = "On this Mac, Codex runs the model it started with: a chosen model applies only on the cloud instance.";
    const ran = conversation({ provider: "codex", thinkingDecision: { preference: { kind: "auto" }, requestedEffort: "high", reason: "Engineering task." },
      thinkingConfiguration: { model: "fixture", supportedEfforts: ["high"], configuredEffort: "medium" } });
    const view = renderComposer({ conversation: ran, providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    await chooseAi("Codex");
    expect(picker()).toHaveAttribute("title", `Last turn: Auto ran Codex at High effort; your CLI is set to Medium. Engineering task. ${onMac}`);
    // The tooltip says it, not the AIs' rows.
    await openPicker();
    for (const name of ["Codex", "Claude"]) expect(menuGroup("AI").getByRole("menuitemradio", { name })).not.toHaveAccessibleDescription(/Last turn|On this Mac/);
    await chooseAi("Claude");
    expect(picker()).toHaveAttribute("title", "Last turn: Auto ran Codex at High effort; your CLI is set to Medium. Engineering task.");
    view.rerender({ conversation: { ...ran, currentRunId: "run-1", runStatus: "running" }, providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(picker()).toHaveAttribute("title", "Last turn: Auto ran Codex at High effort; your CLI is set to Medium. Engineering task. Applies from the next turn.");
    // Before any turn, Codex on this Mac has the note alone; on the cloud instance, nothing of PT's.
    view.rerender({ key: "new", conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    await chooseAi("Codex");
    expect(picker()).toHaveAttribute("title", onMac);
    view.rerender({ key: "new", conversation: conversation({ instance: "cloud" }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(picker()).toHaveAttribute("title", "Codex · Default model · Auto");
  });

  it("a conversation that can't route, so offers no Auto, still has the shown AI's tooltip", () => {
    const onMac = "On this Mac, Codex runs the model it started with: a chosen model applies only on the cloud instance.";
    const unroutable = { canSend: true, canInterrupt: true, canArchive: true, canRoute: false, canRebuildWorktree: false, unavailableReason: null };
    const ran = conversation({ provider: "codex", capabilities: unroutable, thinkingDecision: { preference: { kind: "auto" }, requestedEffort: "high", reason: "Engineering task." },
      thinkingConfiguration: { model: "fixture", supportedEfforts: ["high"], configuredEffort: "medium" } });
    const view = renderComposer({ conversation: ran, providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(shownAi()).toBe("Codex");
    expect(picker()).toHaveAttribute("title", `Last turn: Auto ran Codex at High effort; your CLI is set to Medium. Engineering task. ${onMac}`);
    view.rerender({ key: "new", conversation: conversation({ capabilities: unroutable }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(picker()).toHaveAttribute("title", onMac);
  });

  it("on this Mac, Codex's models are listed greyed out, each saying why, and Default alone can be chosen; on the cloud instance, every model", async () => {
    const view = renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    await chooseAi("Codex");
    await openPicker();
    await waitFor(() => expect(listChoices).toHaveBeenCalledWith({ instance: "local", provider: "codex", refresh: false }));
    await settle();
    expect(menuGroup("Model").getAllByRole("menuitemradio").map(item => item.getAttribute("aria-label") ?? item.textContent)).toEqual(["Default", "GPT-6 Sol", "GPT-6 Mini"]);
    expect(menuGroup("Model").getByRole("menuitemradio", { name: "Default" })).toHaveAccessibleDescription("On this Mac, Codex runs the model it started with; a model chosen here applies only on the cloud instance");
    expect(menuGroup("Model").getByRole("menuitemradio", { name: "Default" })).not.toHaveAttribute("aria-disabled", "true");
    for (const name of ["GPT-6 Sol", "GPT-6 Mini"]) {
      const model = menuGroup("Model").getByRole("menuitemradio", { name });
      expect(model).toHaveAttribute("aria-disabled", "true");
      expect(model).toHaveAccessibleDescription("On this Mac, Codex's shared app server runs the model it started with");
    }
    // Choosing a greyed-out model saves nothing.
    fire.click(menuGroup("Model").getByRole("menuitemradio", { name: "GPT-6 Mini" }));
    await settle();
    expect(saveModel).not.toHaveBeenCalled();
    fire.keyDown(screen.getByRole("menu"), { key: "Escape" });
    await waitFor(() => expect(picker()).toHaveAttribute("aria-expanded", "false"));
    // Claude's models stay choosable on this Mac.
    await chooseAi("Claude");
    await openPicker();
    await settle();
    await waitFor(() => expect(menuGroup("Model").getAllByRole("menuitemradio").map(item => item.getAttribute("aria-label") ?? item.textContent)).toEqual(["Default", "Opus 5.5"]));
    fire.keyDown(screen.getByRole("menu"), { key: "Escape" });
    view.rerender({ key: "cloud", conversation: conversation({ instance: "cloud" }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    await chooseAi("Codex");
    await openPicker();
    await waitFor(() => expect(menuGroup("Model").getAllByRole("menuitemradio").map(item => item.getAttribute("aria-label") ?? item.textContent)).toEqual(["Default", "GPT-6 Sol", "GPT-6 Mini"]));
    expect(menuGroup("Model").getByRole("menuitemradio", { name: "Default" })).toHaveAccessibleDescription("The AI's own default model");
  });

  it("choosing Default drops the chosen model, so the CLI's configured model applies from the next turn", async () => {
    await renderConnectedComposer({ instance: "cloud" });
    await chooseAi("Codex");
    await openPicker();
    // Default, the AI's own model, comes first and is checked while no model is chosen.
    await waitFor(() => expect(menuGroup("Model").getAllByRole("menuitemradio").map(item => item.getAttribute("aria-label") ?? item.textContent)).toEqual(["Default", "GPT-6 Sol", "GPT-6 Mini"]));
    expect(menuGroup("Model").getByRole("menuitemradio", { name: "Default" })).toHaveAttribute("aria-checked", "true");
    expect(menuGroup("Model").getByRole("menuitemradio", { name: "Default" })).toHaveAccessibleDescription("The AI's own default model");
    await pick("Model", "GPT-6 Mini");
    await waitFor(() => expect(saveModel).toHaveBeenLastCalledWith({ instance: "cloud", conversationId: "conversation-1", provider: "codex", model: "gpt-6-mini" }));
    await pick("Effort", "Provider default");
    await waitFor(() => expect(saveThinking).toHaveBeenCalledExactlyOnceWith({ instance: "cloud", conversationId: "conversation-1", preference: { kind: "providerDefault" } }));
    await pick("Model", "Default");
    await waitFor(() => expect(saveModel).toHaveBeenLastCalledWith({ instance: "cloud", conversationId: "conversation-1", provider: "codex", model: null }));
    expect(saveModel).toHaveBeenCalledTimes(2);
    await waitFor(() => expect(picker()).toHaveTextContent("Codex · Default model · Provider default"));
    expect(testStore.getSnapshot().conversationsById["conversation-1"]!.modelChoices?.codex).toBeUndefined();
    expect(menuGroup("Model").getByRole("menuitemradio", { name: "Default" })).toHaveAttribute("aria-checked", "true");
    // The effort stays as chosen, and the next new conversation starts on Codex's own model.
    expect(saveThinking).toHaveBeenCalledTimes(1);
    expect(JSON.parse(localStorage.getItem("prompting-time.composer-choice")!)).toEqual({ kind: "provider", provider: "codex" });
  });

  it("the tooltip says what Auto ran last turn, in words", () => {
    const ran = conversation({ provider: "claude", thinkingDecision: { preference: { kind: "auto" }, requestedEffort: "high", reason: "Engineering task." },
      thinkingConfiguration: { model: "fixture", supportedEfforts: ["low", "high"], configuredEffort: "high" } });
    const view = renderComposer({ conversation: ran, providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(picker()).toHaveAttribute("title", "Last turn: Auto ran Claude at High effort; your CLI is set to High. Engineering task.");
    view.rerender({ conversation: { ...ran, currentRunId: "run-1", runStatus: "running" }, providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(picker()).toHaveAttribute("title", "Last turn: Auto ran Claude at High effort; your CLI is set to High. Engineering task. Applies from the next turn.");
    view.rerender({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(picker()).toHaveAttribute("title", "Auto · Best fit");
  });

  it("a remembered provider that is unavailable starts the composer on Auto", async () => {
    localStorage.setItem("prompting-time.composer-choice", JSON.stringify({ kind: "provider", provider: "claude", model: "opus" }));
    const view = renderComposer({ key: "unavailable", conversation: conversation(), providers: [providers[0]!, { ...providers[1]!, available: false, diagnostic: "Sign in first" }], routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(shownAi()).toBe("Auto");
    // A conversation that can't route has no Auto: it shows the AI Auto would run, not the remembered one.
    view.rerender({ key: "unroutable", conversation: conversation({ capabilities: { ...conversation().capabilities, canRoute: false } }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(shownAi()).toBe("Codex");
    expect(saveModel).not.toHaveBeenCalled();
    // An available one starts a new conversation on it, with its model.
    view.rerender({ key: "available", conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    // The face names the remembered model, not the AI; the mode chip names Claude.
    expect(shownAi()).not.toBe("Auto");
    expect(modeChip()).toHaveAttribute("title", asksFirst("Claude"));
    await waitFor(() => expect(saveModel).toHaveBeenCalledExactlyOnceWith({ instance: "local", conversationId: "conversation-1", provider: "claude", model: "opus" }));
    // One that has run keeps today's Auto.
    view.rerender({ key: "ran", conversation: conversation({ id: "conversation-2", provider: "codex" }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(shownAi()).toBe("Auto");
  });

  it("a remembered model is saved for a new conversation only once it can send", async () => {
    localStorage.setItem("prompting-time.composer-choice", JSON.stringify({ kind: "provider", provider: "claude", model: "opus" }));
    const readOnly = conversation({ capabilities: { canSend: false, canInterrupt: false, canArchive: true, canRoute: true, canRebuildWorktree: false, unavailableReason: "Recorded activity only." } });
    const view = renderComposer({ conversation: readOnly, providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    await settle();
    expect(saveModel).not.toHaveBeenCalled();
    view.rerender({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(shownAi()).not.toBe("Auto");
    expect(modeChip()).toHaveAttribute("title", asksFirst("Claude"));
    await waitFor(() => expect(saveModel).toHaveBeenCalledExactlyOnceWith({ instance: "local", conversationId: "conversation-1", provider: "claude", model: "opus" }));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("models that fail to load leave the choice alone, disabled, and Refresh asks again", async () => {
    listChoices = vi.fn(async ({ refresh }) => {
      if (!refresh) throw new Error("codex models failed");
      return CODEX_CHOICES;
    });
    renderComposer({ conversation: conversation({ instance: "cloud", modelChoices: { codex: "gpt-6-sol" } }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    await chooseAi("Codex");
    await waitFor(() => expect(listChoices).toHaveBeenCalledWith({ instance: "local", provider: "codex", refresh: false }));
    expect(picker()).toHaveTextContent("GPT-6 Sol · Auto");
    await openPicker();
    const shown = menuGroup("Model").getByRole("menuitemradio", { name: "GPT-6 Sol" });
    expect(shown).toHaveAttribute("aria-checked", "true");
    expect(shown).toHaveAttribute("aria-disabled", "true");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    fire.click(screen.getByRole("menuitem", { name: "Refresh models" }));
    await waitFor(() => expect(listChoices).toHaveBeenLastCalledWith({ instance: "local", provider: "codex", refresh: true }));
    await waitFor(() => expect(menuGroup("Model").getByRole("menuitemradio", { name: "GPT-6 Sol" })).not.toHaveAttribute("aria-disabled", "true"));
    expect(menuGroup("Model").getByRole("menuitemradio", { name: "GPT-6 Mini" })).toBeInTheDocument();
    expect(saveModel).not.toHaveBeenCalled();
  });

  it("asks again for a model list that failed to load when the menu next opens", async () => {
    listChoices = vi.fn().mockRejectedValueOnce(new Error("codex models failed")).mockResolvedValue(CODEX_CHOICES);
    renderComposer({ conversation: conversation({ instance: "cloud" }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    // While Auto routes, the picker shows Codex, so its models are asked for at once.
    await waitFor(() => expect(listChoices).toHaveBeenCalledExactlyOnceWith({ instance: "local", provider: "codex", refresh: false }));
    await settle();
    await openPicker();
    await waitFor(() => expect(listChoices).toHaveBeenCalledTimes(2));
    expect(listChoices).toHaveBeenLastCalledWith({ instance: "local", provider: "codex", refresh: false });
    await chooseAi("Codex");
    await openPicker();
    await waitFor(() => expect(menuGroup("Model").getByRole("menuitemradio", { name: "GPT-6 Mini" })).toBeInTheDocument());
    // A list that loaded isn't asked for again.
    expect(listChoices).toHaveBeenCalledTimes(2);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("says when a model can't be saved", async () => {
    saveModel = vi.fn().mockRejectedValue(new Error("Model save failed"));
    await renderConnectedComposer({ instance: "cloud" });
    await chooseAi("Codex");
    await pick("Model", "GPT-6 Mini");
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("Model save failed"));
    expect(picker()).toHaveTextContent("Default model · Auto");
    expect(picker()).toBeEnabled();
  });

  it("choosing another AI while a turn runs asks to interrupt first", async () => {
    const api = actions();
    const view = renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await chooseAi("Claude");
    expect(await screen.findByRole("alertdialog", { name: "Interrupt Codex to switch provider" })).toBeVisible();
    expect(shownAi()).toBe("Auto");
    expect(api.interruptRun).not.toHaveBeenCalled();
    fire.click(await screen.findByRole("button", { name: "Interrupt and switch to Claude" }));
    await waitFor(() => expect(api.interruptRun).toHaveBeenCalledExactlyOnceWith({ conversationId: "conversation-1", runId: "run-1" }));
    await act(async () => {});
    expect(shownAi()).toBe("Claude");
    // Until Codex stops, no AI can be chosen.
    expect(await aisDisabled()).toBe(true);
    view.rerender({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "interrupted", rollupStatus: "interrupted" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    expect(await aisDisabled()).toBe(false);
  });

  it.each([{}, { metaKey: true }, { ctrlKey: true }])("sends on Enter with %j", async (modifiers) => {
    const api = actions();
    renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    fire.input(screen.getByLabelText("Message"), { target: { value: "**Hello**" } });
    expect(fire.keyDown(screen.getByLabelText("Message"), { key: "Enter", ...modifiers })).toBe(false);
    await waitFor(() => expect(api.submitMessage).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ text: "**Hello**" })));
  });

  it.each([
    { shiftKey: true }, { shiftKey: true, metaKey: true }, { shiftKey: true, ctrlKey: true },
    { altKey: true }, { altKey: true, ctrlKey: true }, { isComposing: true, metaKey: true }, { keyCode: 229, ctrlKey: true },
  ])("preserves native editing without sending for %j", (modifiers) => {
    const api = actions();
    renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    fire.input(screen.getByLabelText("Message"), { target: { value: "draft" } });
    expect(fire.keyDown(screen.getByLabelText("Message"), { key: "Enter", ...modifiers })).toBe(true);
    expect(api.submitMessage).not.toHaveBeenCalled();
    expect(api.steerRun).not.toHaveBeenCalled();
    expect(screen.getByLabelText("Message")).toHaveValue("draft");
  });

  it("suppresses repeated Enter and duplicate events while a send is pending", async () => {
    let finish!: (value: Awaited<ReturnType<ConversationActions["submitMessage"]>>) => void;
    const submitMessage = vi.fn(() => new Promise<Awaited<ReturnType<ConversationActions["submitMessage"]>>>((resolve) => { finish = resolve; }));
    renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions({ submitMessage }), onMutation: vi.fn() });
    const field = screen.getByLabelText("Message");
    fire.input(field, { target: { value: "draft" } });
    expect(fire.keyDown(field, { key: "Enter", repeat: true })).toBe(false);
    expect(submitMessage).not.toHaveBeenCalled();
    act(() => {
      field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
      field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    });
    expect(submitMessage).toHaveBeenCalledTimes(1);
    expect(field).toHaveValue("draft");
    await act(async () => finish({ runId: "run", status: "queued", provider: "codex", duplicate: false, routingExplanation: "test", thinkingDecision: { preference: { kind: "auto" }, requestedEffort: "high", reason: "fixture" } }));
    fire.input(field, { target: { value: "next draft" } });
    expect(fire.keyDown(field, { key: "Enter", repeat: true })).toBe(false);
    expect(submitMessage).toHaveBeenCalledTimes(1);
    expect(field).toHaveValue("next draft");
  });

  it.each([
    { provider: "claude" as const, runStatus: "running" as const },
    { provider: "codex" as const, runStatus: "waiting" as const },
    { provider: "codex" as const, runStatus: "completed" as const, rollupStatus: "active" as const },
  ])("does not let Enter bypass active-run restrictions: %j", (state) => {
    const api = actions();
    renderComposer({ conversation: conversation({ currentRunId: "run", ...state }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    fire.input(screen.getByLabelText("Message"), { target: { value: "draft" } });
    fire.keyDown(screen.getByLabelText("Message"), { key: "Enter" });
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
    expect(api.submitMessage).not.toHaveBeenCalled();
    expect(api.steerRun).not.toHaveBeenCalled();
    expect(api.interruptRun).not.toHaveBeenCalled();
  });

  it("retains exact Markdown on ambiguous failure and gives whitespace edits a new command identity", async () => {
    const submitMessage = vi.fn().mockRejectedValue(new BridgeError("outcome-unknown", "Disconnected", null));
    renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions({ submitMessage }), onMutation: vi.fn() });
    const draft = "    indented code\n\n**bold**\n";
    const field = screen.getByLabelText("Message");
    fire.input(field, { target: { value: draft } });
    fire.click(screen.getByRole("button", { name: "Send" }));
    await screen.findByRole("alert");
    expect(submitMessage).toHaveBeenLastCalledWith(expect.objectContaining({ text: draft }));
    expect(field).toHaveValue(draft);
    await waitFor(() => expect(screen.getByRole("button", { name: "Retry send" })).toBeEnabled());
    fire.click(screen.getByRole("button", { name: "Retry send" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Retry send" })).toBeEnabled());
    expect(submitMessage.mock.calls[1]![0].commandId).toBe(submitMessage.mock.calls[0]![0].commandId);
    fire.input(field, { target: { value: `${draft}\n` } });
    fire.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(submitMessage).toHaveBeenCalledTimes(3));
    expect(submitMessage.mock.calls[2]![0].commandId).not.toBe(submitMessage.mock.calls[0]![0].commandId);
    expect(submitMessage.mock.calls[2]![0].text).toBe(`${draft}\n`);
  });

  it.each([false, true])("clears accepted raw text and restores edit focus after %s steering", async (steering) => {
    const api = actions();
    renderComposer({ conversation: conversation(steering ? { currentRunId: "run", runStatus: "running", provider: "codex" } : {}), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    const field = screen.getByLabelText("Message");
    const draft = "    code\n\n**direction**\n";
    fire.input(field, { target: { value: draft } });
    const button = screen.getByRole("button", { name: steering ? "Steer Codex" : "Send" });
    button.focus();
    fire.click(button);
    await waitFor(() => expect(steering ? api.steerRun : api.submitMessage).toHaveBeenCalledWith(expect.objectContaining({ text: draft })));
    await waitFor(() => expect(field).toHaveFocus());
    expect(field).toHaveValue("");
  });

  it("does not retry accepted text when refreshing fails", async () => {
    const api = actions();
    renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn().mockRejectedValue(new BridgeError("outcome-unknown", "Refresh failed", null)) });
    fire.input(screen.getByLabelText("Message"), { target: { value: "accepted" } });
    fire.click(screen.getByRole("button", { name: "Send" }));
    await screen.findByRole("alert");
    expect(screen.getByLabelText("Message")).toHaveValue("");
    expect(screen.queryByRole("button", { name: "Retry send" })).not.toBeInTheDocument();
  });

  it("previews safe Markdown and returns to the exact source selection without submitting", () => {
    const api = actions();
    const view = renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    const field = screen.getByLabelText<HTMLTextAreaElement>("Message");
    const draft = "**bold**\n\n- item\n\n```js\nalert('code')\n```\n\n![remote](https://remote.invalid/image.png) [unsafe](javascript:alert%281%29)\n";
    fire.input(field, { target: { value: draft } });
    field.focus();
    field.setSelectionRange(2, 6, "backward");
    fire.click(screen.getByRole("button", { name: "Preview Markdown" }));
    const preview = screen.getByRole("region", { name: "Message preview" });
    expect(within(preview).getByText("bold").tagName).toBe("STRONG");
    expect(within(preview).getByRole("listitem")).toHaveTextContent("item");
    expect(within(preview).getByRole("button", { name: "Copy code" })).toBeVisible();
    expect(view.container.querySelector("img, script, iframe")).toBeNull();
    expect(within(preview).queryByRole("link")).not.toBeInTheDocument();
    fire.click(screen.getByRole("button", { name: "Edit Markdown" }));
    expect(screen.getByLabelText("Message")).toHaveValue(draft);
    expect(field).toHaveFocus();
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([2, 6, "backward"]);
    expect(api.submitMessage).not.toHaveBeenCalled();
    expect(api.steerRun).not.toHaveBeenCalled();
  });

  it("resizes to measured content after editing and shrinking", () => {
    renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    const field = screen.getByLabelText("Message");
    expect(field).toHaveAttribute("rows", "2");
    Object.defineProperty(field, "scrollHeight", { configurable: true, value: 160 });
    fire.input(field, { target: { value: "long\n".repeat(8) } });
    expect(parseFloat(field.style.height)).toBeGreaterThanOrEqual(160);
    Object.defineProperty(field, "scrollHeight", { configurable: true, value: 48 });
    fire.input(field, { target: { value: "short" } });
    expect(parseFloat(field.style.height)).toBeLessThan(160);
    // An empty box goes back to its rows' height without measuring (Ditto 0.18.0's Composer).
    fire.input(field, { target: { value: "" } });
    expect(field.style.height).toBe("");
  });

  it("defers width-driven resizing outside observer delivery and cancels pending work on unmount", () => {
    let notifyResize!: ResizeObserverCallback;
    let resizeFrame!: FrameRequestCallback;
    const disconnect = vi.fn();
    vi.stubGlobal("ResizeObserver", class {
      constructor(callback: ResizeObserverCallback) { notifyResize = callback; }
      observe() {}
      disconnect = disconnect;
    });
    const requestFrame = vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      resizeFrame = callback;
      return 1;
    });
    const cancelFrame = vi.spyOn(window, "cancelAnimationFrame");
    try {
      const view = renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
      const field = screen.getByLabelText("Message");
      Object.defineProperty(field, "scrollHeight", { configurable: true, value: 160 });
      fire.input(field, { target: { value: "wrapped draft" } });
      const previousHeight = field.style.height;
      // Frames asked for before, such as by the context ring's popover as it mounts, aren't the resize's.
      const asked = requestFrame.mock.calls.length;
      Object.defineProperty(field, "clientWidth", { configurable: true, value: 700 });
      Object.defineProperty(field, "scrollHeight", { configurable: true, value: 80 });
      act(() => notifyResize([], {} as ResizeObserver));
      expect(field.style.height).toBe(previousHeight);
      Object.defineProperty(field, "clientWidth", { configurable: true, value: 400 });
      Object.defineProperty(field, "scrollHeight", { configurable: true, value: 200 });
      act(() => notifyResize([], {} as ResizeObserver));
      expect(requestFrame).toHaveBeenCalledTimes(asked + 1);
      act(() => resizeFrame(0));
      expect(parseFloat(field.style.height)).toBeGreaterThanOrEqual(200);
      Object.defineProperty(field, "clientWidth", { configurable: true, value: 300 });
      act(() => notifyResize([], {} as ResizeObserver));
      expect(requestFrame).toHaveBeenCalledTimes(asked + 2);
      disconnect.mockClear();
      view.unmount();
      expect(disconnect).toHaveBeenCalledTimes(1);
      expect(cancelFrame).toHaveBeenCalledWith(1);
    } finally {
      requestFrame.mockRestore();
      cancelFrame.mockRestore();
      vi.unstubAllGlobals();
    }
  });

  it("retains a failed steer and excludes duplicate steering before React updates", async () => {
    let reject!: (reason: Error) => void;
    const steerRun = vi.fn(() => new Promise<void>((_resolve, fail) => { reject = fail; }));
    renderComposer({ conversation: conversation({ currentRunId: "run", runStatus: "running", provider: "codex" }), providers: providers, routingProfile: "bestFit", actions: actions({ steerRun }), onMutation: vi.fn() });
    const field = screen.getByLabelText("Message");
    const draft = "    exact direction\n";
    fire.input(field, { target: { value: draft } });
    act(() => {
      field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
      field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(steerRun).toHaveBeenCalledExactlyOnceWith({ instance: "local", conversationId: "conversation-1", runId: "run", text: draft });
    expect(field).toHaveValue(draft);
    await act(async () => reject(new Error("Steer rejected")));
    expect(screen.getByRole("alert")).toHaveTextContent("Steer rejected");
    expect(field).toHaveValue(draft);
    expect(screen.getByRole("button", { name: "Steer Codex" })).toBeEnabled();
  });

  it("does not move focus to another conversation after an old send finishes", async () => {
    let finish!: (value: Awaited<ReturnType<ConversationActions["submitMessage"]>>) => void;
    const submitMessage = vi.fn(() => new Promise<Awaited<ReturnType<ConversationActions["submitMessage"]>>>((resolve) => { finish = resolve; }));
    const onMutation = vi.fn();
    const api = actions({ submitMessage });
    const view = renderComposer({ key: "old", conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: api, onMutation: onMutation });
    fire.input(screen.getByLabelText("Message"), { target: { value: "old draft" } });
    fire.click(screen.getByRole("button", { name: "Send" }));
    view.rerender({ key: "new", conversation: conversation({ id: "conversation-2" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: onMutation });
    const provider = picker();
    provider.focus();
    await act(async () => finish({ runId: "run", status: "queued", provider: "codex", duplicate: false, routingExplanation: "test", thinkingDecision: { preference: { kind: "auto" }, requestedEffort: "high", reason: "fixture" } }));
    expect(provider).toHaveFocus();
  });
  it("can interrupt steerable Codex when the other provider is unavailable", async () => {
    const api = actions();
    renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: [providers[0]!, { ...providers[1]!, available: false }], routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    // While a run goes, Interrupt takes the send button's place, which comes back beside it once there is text.
    expect(screen.queryByRole("button", { name: "Steer Codex" })).not.toBeInTheDocument();
    fire.input(screen.getByRole("textbox", { name: "Message" }), { target: { value: "Also check the tests." } });
    expect(screen.getByRole("button", { name: "Steer Codex" })).toBeVisible();
    fire.click(screen.getByRole("button", { name: "Interrupt Codex" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Interrupt Codex" });
    expect(api.interruptRun).not.toHaveBeenCalled();
    fire.click(within(dialog).getByRole("button", { name: "Interrupt Codex" }));
    await waitFor(() => expect(api.interruptRun).toHaveBeenCalledExactlyOnceWith({ conversationId: "conversation-1", runId: "run-1" }));
  });

  it("interrupts the active run at once on Esc in the message, with no dialog, and keeps the draft and the focus there", async () => {
    let finishInterrupt!: () => void;
    const interruptRun = vi.fn(() => new Promise<void>((resolve) => { finishInterrupt = resolve; }));
    const api = actions({ interruptRun });
    renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    const message = screen.getByRole("textbox", { name: "Message" });
    fire.input(message, { target: { value: "half a thought" } });
    message.focus();
    expect(fire.keyDown(message, { key: "Escape" })).toBe(false);
    expect(interruptRun).toHaveBeenCalledExactlyOnceWith({ conversationId: "conversation-1", runId: "run-1" });
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    // The message is off while the request runs, so a held Esc can't ask twice.
    expect(message).toBeDisabled();
    await act(async () => finishInterrupt());
    expect(interruptRun).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(message).toHaveFocus());
    expect(message).toHaveValue("half a thought");
  });

  it.each([
    { name: "the provider doesn't report interruption", canInterrupt: true, codex: ["steering"] as ProviderInstallation["capabilities"] },
    { name: "the conversation can't be interrupted", canInterrupt: false, codex: providers[0]!.capabilities },
  ])("leaves Esc alone when $name", ({ canInterrupt, codex }) => {
    const api = actions();
    const capabilities = { ...conversation().capabilities, canInterrupt };
    renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running", capabilities }), providers: [{ ...providers[0]!, capabilities: codex }, providers[1]!], routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    expect(fire.keyDown(screen.getByRole("textbox", { name: "Message" }), { key: "Escape" })).toBe(true);
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(api.interruptRun).not.toHaveBeenCalled();
  });

  it("leaves Esc alone with a modifier, while an IME composes, and with no active run; a held Esc's repeats don't interrupt", () => {
    const api = actions();
    const view = renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    const message = () => screen.getByRole("textbox", { name: "Message" });
    for (const init of [{ shiftKey: true }, { metaKey: true }, { ctrlKey: true }, { altKey: true }, { isComposing: true }, { keyCode: 229 }])
      expect(fire.keyDown(message(), { key: "Escape", ...init })).toBe(true);
    expect(fire.keyDown(message(), { key: "Escape", repeat: true })).toBe(false);
    view.rerender({ conversation: conversation({ provider: "codex" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    expect(fire.keyDown(message(), { key: "Escape" })).toBe(true);
    expect(api.interruptRun).not.toHaveBeenCalled();
  });

  it("lets an open dialog take Esc first: Esc cancels it, and only the next Esc in the message interrupts", async () => {
    const api = actions();
    renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await chooseAi("Claude");
    const dialog = await screen.findByRole("alertdialog", { name: "Interrupt Codex to switch provider" });
    fire.keyDown(dialog, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(api.interruptRun).not.toHaveBeenCalled();
    fire.keyDown(screen.getByRole("textbox", { name: "Message" }), { key: "Escape" });
    expect(api.interruptRun).toHaveBeenCalledExactlyOnceWith({ conversationId: "conversation-1", runId: "run-1" });
  });

  it.each([
    { currentRunId: "run-2" },
    { provider: "claude" as const },
    { runStatus: "completed" as const, rollupStatus: "completed" as const },
  ])("dismisses an explicit interruption after its run changes: %j", async (change) => {
    const api = actions();
    const active = conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" });
    const view = renderComposer({ conversation: active, providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    fire.click(screen.getByRole("button", { name: "Interrupt Codex" }));
    const confirmation = within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Interrupt Codex" });
    view.rerender({ conversation: { ...active, ...change }, providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    fire.click(confirmation);
    expect(api.interruptRun).not.toHaveBeenCalled();
  });

  it("exposes in-progress work and restores focus after a successful interrupt switch commit", async () => {
    let finishInterrupt!: () => void;
    const interruptRun = vi.fn(() => new Promise<void>((resolve) => { finishInterrupt = resolve; }));
    const api = actions({ interruptRun });
    renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await chooseAi("Claude");
    fire.click(await screen.findByRole("button", { name: "Interrupt and switch to Claude" }));
    expect(screen.getByRole("region", { name: "Message composer" })).toHaveAttribute("aria-busy", "true");
    await act(async () => finishInterrupt());
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Message" })).toHaveFocus());
    expect(screen.getByRole("region", { name: "Message composer" })).toHaveAttribute("aria-busy", "false");
  });

  it("returns from preview before restoring fallback focus after interruption", async () => {
    const api = actions();
    renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    fire.input(screen.getByLabelText("Message"), { target: { value: "**keep this draft**" } });
    fire.click(screen.getByRole("button", { name: "Preview Markdown" }));
    await chooseAi("Claude");
    fire.click(await screen.findByRole("button", { name: "Interrupt and switch to Claude" }));
    await waitFor(() => expect(screen.queryByRole("region", { name: "Message preview" })).not.toBeInTheDocument());
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveFocus();
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveValue("**keep this draft**");
  });

  it("shows Auto with its active profile and excludes unavailable manual routes", async () => {
    renderComposer({ conversation: conversation(), providers: [providers[0]!, { ...providers[1]!, available: false, diagnostic: "Sign in first" }], routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(picker()).toHaveTextContent("Auto · Best fit");
    await openPicker();
    const claude = menuGroup("AI").getByRole("menuitemradio", { name: "Claude" });
    expect(claude).toHaveAttribute("aria-disabled", "true");
    expect(claude).toHaveAccessibleDescription("Sign in first");
  });

  it("reuses one command ID when retrying a failed logical send", async () => {
    const submitMessage = vi.fn()
      .mockRejectedValueOnce(new BridgeError("outcome-unknown", "transport disconnected", null))
      .mockResolvedValueOnce({ runId: "run-2", status: "queued", provider: "codex", duplicate: true, routingExplanation: "Continuity" });
    const api = actions({ submitMessage });
    renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    fire.input(screen.getByLabelText("Message"), { target: { value: "Run tests" } });
    fire.click(screen.getByRole("button", { name: "Send" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("transport disconnected");
    fire.click(await screen.findByRole("button", { name: "Retry send" }));
    await waitFor(() => expect(submitMessage).toHaveBeenCalledTimes(2));
    expect(submitMessage.mock.calls[0]?.[0].commandId).toBe(submitMessage.mock.calls[1]?.[0].commandId);
    expect(submitMessage.mock.calls[0]?.[0].commandId).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i);
  });

  it.each([
    "provider-unavailable",
    "invalid-request",
    "conversation-busy",
    "queue-full",
    "command-conflict",
    "storage-error",
    "runtime-error",
    "stale-approval",
    "internal",
  ])("uses a new command ID after semantic failure %s", async (code) => {
    const submitMessage = vi.fn()
      .mockRejectedValueOnce(new BridgeError(code, "Request rejected", null))
      .mockResolvedValueOnce({ runId: "run-2", status: "queued", provider: "codex", duplicate: false, routingExplanation: "Continuity" });
    renderComposer({ conversation: conversation(), providers: providers, routingProfile: "bestFit", actions: actions({ submitMessage }), onMutation: vi.fn() });
    fire.input(screen.getByLabelText("Message"), { target: { value: "Run tests" } });
    fire.click(screen.getByRole("button", { name: "Send" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Request rejected");
    await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeVisible());
    fire.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(submitMessage).toHaveBeenCalledTimes(2));
    expect(submitMessage.mock.calls[0]?.[0].commandId).not.toBe(submitMessage.mock.calls[1]?.[0].commandId);
  });

  it("requires explicit interruption before switching an active provider", async () => {
    const api = actions();
    const view = renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await chooseAi("Claude");
    const dialog = await screen.findByRole("alertdialog", { name: "Interrupt Codex to switch provider" });
    expect(dialog).toBeVisible();
    expect(api.interruptRun).not.toHaveBeenCalled();
    expect(api.submitMessage).not.toHaveBeenCalled();
    fire.click(await screen.findByRole("button", { name: "Interrupt and switch to Claude" }));
    await waitFor(() => expect(api.interruptRun).toHaveBeenCalledWith({ conversationId: "conversation-1", runId: "run-1" }));
    await act(async () => {});
    expect(shownAi()).toBe("Claude");
    expect(await aisDisabled()).toBe(true);
    expect(screen.getByText(/Waiting for Codex to stop/)).toBeVisible();

    view.rerender({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "interrupted", rollupStatus: "interrupted" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    expect(await aisDisabled()).toBe(false);
  });

  it("portals the interrupt modal outside an inert composer surface and restores interaction on close", async () => {
    renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    const composer = screen.getByRole("region", { name: "Message composer" });
    await chooseAi("Claude");
    const dialog = await screen.findByRole("alertdialog", { name: "Interrupt Codex to switch provider" });

    expect(composer).toHaveAttribute("inert");
    expect(composer).not.toContainElement(dialog);
    fire.click(within(dialog).getByRole("button", { name: "Keep Codex running" }));
    await waitFor(() => expect(composer).not.toHaveAttribute("inert"));
  });

  it("renders interrupt failure feedback inside the active dialog", async () => {
    const api = actions({ interruptRun: vi.fn().mockRejectedValue(new Error("Interrupt failed")) });
    renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await chooseAi("Claude");
    const dialog = await screen.findByRole("alertdialog", { name: "Interrupt Codex to switch provider" });
    fire.click(within(dialog).getByRole("button", { name: "Interrupt and switch to Claude" }));

    expect(await within(dialog).findByRole("alert")).toHaveTextContent("Interrupt failed");
    expect(screen.getAllByRole("alert")).toHaveLength(1);
  });

  it("shows a Thinking save failure after a prior interruption failure", async () => {
    const api = actions({ interruptRun: vi.fn().mockRejectedValue(new Error("Interrupt failed")) });
    saveThinking = vi.fn().mockRejectedValue(new Error("Thinking save failed"));
    renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    fire.input(screen.getByLabelText("Message"), { target: { value: "keep draft" } });
    fire.click(screen.getByRole("button", { name: "Interrupt Codex" }));
    fire.click(within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Interrupt Codex" }));
    expect(await within(await screen.findByRole("alertdialog")).findByRole("alert")).toHaveTextContent("Interrupt failed");
    fire.click(await screen.findByRole("button", { name: "Keep Codex running" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    await pick("Effort", "High");
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("Thinking save failed"));
    expect(screen.queryByText("Interrupt failed")).not.toBeInTheDocument();
    expect(menuGroup("Effort").getByRole("menuitemradio", { name: "Auto" })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByLabelText("Message")).toHaveValue("keep draft");
  });

  it("closes a pending provider switch when the active run becomes terminal", async () => {
    const api = actions();
    const view = renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await chooseAi("Claude");
    expect(await screen.findByRole("alertdialog")).toBeVisible();

    view.rerender({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "completed", rollupStatus: "completed" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    await waitFor(() => expect(picker()).toHaveFocus());
    expect(api.interruptRun).not.toHaveBeenCalled();
  });

  it("does not let a stale switch dialog interrupt a replacement run", async () => {
    const api = actions();
    const view = renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await chooseAi("Claude");
    expect(await screen.findByRole("alertdialog")).toBeVisible();

    view.rerender({ conversation: conversation({ currentRunId: "run-2", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    await waitFor(() => expect(picker()).toHaveFocus());
    expect(api.interruptRun).not.toHaveBeenCalled();
  });

  it("revalidates target availability before interrupting", async () => {
    const api = actions();
    const activeConversation = conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" });
    const view = renderComposer({ conversation: activeConversation, providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await chooseAi("Claude");
    expect(await screen.findByRole("alertdialog")).toBeVisible();

    view.rerender({ conversation: activeConversation, providers: [providers[0]!, { ...providers[1]!, available: false, diagnostic: "Sign in again" }], routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    fire.click(await screen.findByRole("button", { name: "Interrupt and switch to Claude" }));

    expect(api.interruptRun).not.toHaveBeenCalled();
    expect(await screen.findByRole("alert")).toHaveTextContent("Claude is unavailable: Sign in again");
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(shownAi()).toBe("Auto");
  });

  it("restores focus to an enabled composer control when descendants remain active", async () => {
    const api = actions();
    const view = renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    await chooseAi("Claude");

    view.rerender({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "completed", rollupStatus: "active" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });

    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Message" })).toHaveFocus());
    expect(await aisDisabled()).toBe(true);
  });

  it("closes the switch confirmation with Escape and restores provider focus", async () => {
    renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    await chooseAi("Claude");
    fire.keyDown(await screen.findByRole("alertdialog"), { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    await waitFor(() => expect(picker()).toHaveFocus());
  });

  it("steers only when the active provider reports steering", async () => {
    const api = actions();
    renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: providers, routingProfile: "bestFit", actions: api, onMutation: vi.fn() });
    fire.input(screen.getByLabelText("Message"), { target: { value: "Focus on tests" } });
    fire.click(screen.getByRole("button", { name: "Steer Codex" }));
    await waitFor(() => expect(api.steerRun).toHaveBeenCalledWith({ instance: "local", conversationId: "conversation-1", runId: "run-1", text: "Focus on tests" }));
  });

  it("explains why a non-steerable active run cannot accept another message", () => {
    renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "claude", runStatus: "running" }), providers: providers, routingProfile: "usageBalance", actions: actions(), onMutation: vi.fn() });
    expect(screen.getByText(/Claude cannot be steered/)).toBeVisible();
    fire.input(screen.getByRole("textbox", { name: "Message" }), { target: { value: "Also check the tests." } });
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
  });

  it("while a turn waits on an approval, points to the request above instead of steering, and Go to the request focuses it", async () => {
    const card = document.createElement("article");
    card.dataset.approvalId = "approval-1";
    const review = document.createElement("button");
    review.textContent = "Review Run checks";
    card.append(review);
    document.body.append(card);
    try {
      renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "waiting", rollupStatus: "needsAttention", newestPendingApprovalId: "approval-1" }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
      expect(screen.getByText("Codex is waiting for your answer to the request above.")).toBeVisible();
      expect(screen.queryByText(/cannot be steered/)).toBeNull();
      expect(screen.getByRole("textbox", { name: "Message" })).toHaveAttribute("placeholder", "Answer Codex's request above first");
      fire.click(screen.getByRole("button", { name: "Go to the request" }));
      expect(review).toHaveFocus();
    } finally {
      card.remove();
    }
  });

  it("does not offer interruption when the active adapter lacks that capability", async () => {
    const noInterrupt = providers.map((provider) => provider.id === "codex"
      ? { ...provider, capabilities: ["steering"] as ProviderInstallation["capabilities"] }
      : provider);
    renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "running" }), providers: noInterrupt, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    await chooseAi("Claude");
    const dialog = await screen.findByRole("alertdialog", { name: "Interrupt Codex to switch provider" });
    expect(within(dialog).getByText(/does not report interruption support/i)).toBeVisible();
    expect(await screen.findByRole("button", { name: "Interruption unavailable" })).toBeDisabled();
  });

  it("treats active descendants as an active turn boundary", async () => {
    renderComposer({ conversation: conversation({ currentRunId: "run-1", provider: "codex", runStatus: "completed", rollupStatus: "active" }), providers: providers, routingProfile: "bestFit", actions: actions(), onMutation: vi.fn() });
    expect(await aisDisabled()).toBe(true);
    expect(screen.getByText(/Active child conversations must finish/i)).toBeVisible();
  });
});
