import { fireEvent, screen, waitFor, within } from "@testing-library/dom";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BridgeError, type Routed } from "../bridge/api";
import type { AppEvent, ConversationPage, ConversationSummary, ListChildConversationsRequest, LoadConversationRequest, MenuBarCommand, PluginActionRequest, PluginInstall, TimelineItem } from "../bridge/types";
import { axeViolations, render, settle } from "../test/render";
import { App } from "./App";
import { createAppStore, type AppApi, type AppStore } from "./store";
import { actionResult, fixturePlugin, fixtureSettings, fixtureStatus, fixtureV2Plugin, fixtureV2Status, fixtureWooperItems, noPlugins } from "../test/plugins";

const click = (element: Element) => {
  fireEvent.click(element);
  flush();
};
const press = (key: string, init: KeyboardEventInit = {}) => {
  fireEvent.keyDown(window, { key, metaKey: true, ...init });
  flush();
};
const narrowQuery = (query: string) => query === "(max-width: 72rem)";
/** The aria-label of the sidebar row shown as selected, read while the sidebar is folded to its rail too. */
const selectedRow = () => document.querySelector('.all-work [role=treeitem][aria-selected="true"]')?.getAttribute("aria-label");
/** The rail the sidebar folds to, as while a plugin shows; a click unfolds the sidebar. */
const rail = () => document.querySelector<HTMLButtonElement>(".sidebar-rail");
let stores: AppStore[] = [];

function mediaQueries(matches: (query: string) => boolean = () => false) {
  vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
    matches: matches(query), media: query, onchange: null,
    addListener: vi.fn(), removeListener: vi.fn(), addEventListener: vi.fn(), removeEventListener: vi.fn(), dispatchEvent: vi.fn(),
  })));
}

/** How many times the app has listed the plugins, and run plugin `name`'s status action. */
function pluginReads(api: AppApi, name: string) {
  return {
    lists: vi.mocked(api.listPlugins).mock.calls.length,
    statuses: vi.mocked(api.pluginRequest).mock.calls.filter(([sent]) => sent.plugin === name && sent.action === "status").length,
  };
}

/**
 * Waits until the app read plugin `name`'s status once more than `before` without listing the
 * plugins again: an action changes only its own plugin's status.
 */
async function readOnlyStatusOf(api: AppApi, name: string, before: ReturnType<typeof pluginReads>) {
  await waitFor(() => expect(pluginReads(api, name)).toEqual({ lists: before.lists, statuses: before.statuses + 1 }));
}

/** Renders the app over a store built from `api`; the store is disposed after the test. */
function renderApp(api: AppApi) {
  const store = createAppStore(api);
  stores.push(store);
  const view = render(() => <App store={store} />);
  return { store, ...view };
}

/** The chat sections of these tests' conversations, as a past launch left them open; Needs you is open by default. */
const OPEN_CHATS = { "chats:no-folder": true, "chats:/tmp/synthetic-project": true, "chats:/tmp/other": true, "chats:/projects/compiler": true, "chats:/projects/renderer": true };

beforeEach(() => {
  window.localStorage.setItem("prompting-time.sidebar-sections", JSON.stringify(OPEN_CHATS));
  mediaQueries();
  Object.defineProperty(Element.prototype, "scrollIntoView", { configurable: true, value: vi.fn() });
});
afterEach(() => {
  stores.forEach((store) => store.dispose());
  stores = [];
  vi.unstubAllGlobals();
  Reflect.deleteProperty(Element.prototype, "scrollIntoView");
  // The app's light or dark mode, which it sets on the root element.
  document.documentElement.removeAttribute("data-theme");
});


/** The composer's AI picker by Send. */
const agentPicker = () => screen.getByRole("button", { name: /^Agent: / });

/** Opens the composer's picker and chooses the AI named `name`. */
async function chooseAi(name: string) {
  if (agentPicker().getAttribute("aria-expanded") !== "true") fireEvent.click(agentPicker());
  flush();
  await waitFor(() => expect(agentPicker()).toHaveAttribute("aria-expanded", "true"));
  fireEvent.click(within(screen.getByRole("group", { name: /^AI/ })).getByRole("menuitemradio", { name }));
  flush();
  await settle();
}

describe("conversation hierarchy", () => {
  function hierarchyApi() {
    const root = createdConversation({ id: "compiler", title: "Compiler", hasChildren: true,
      currentRunId: "run-compiler", provider: "codex", runStatus: "completed", rollupStatus: "completed" });
    const unavailableReason = "This provider exposes recorded child activity, not an independently controllable chat.";
    const child = createdConversation({ ...root, id: "reviewer", parentId: root.id, title: "Parser reviewer",
      summary: "Checked parser ownership", capabilities: { canSend: false, canInterrupt: false,
        canArchive: false, canRoute: false, canRebuildWorktree: false, unavailableReason } });
    const grandchild = createdConversation({ ...child, id: "researcher", parentId: child.id,
      title: "Schema researcher", hasChildren: false });
    const nodes = [root, child, grandchild];
    const captured = new Map(nodes.map(node => [node.id, `Captured ${node.id} activity`]));
    const api = {
      ...createApi({
        getBootstrap: vi.fn().mockResolvedValue({ providers: [
          { id: "codex", installed: true, available: true, version: "1", diagnostic: null, capabilities: ["steering", "interruption"] },
          { id: "claude", installed: true, available: true, version: "2", diagnostic: null, capabilities: ["interruption"] },
        ] }),
        listConversations: vi.fn().mockResolvedValue({ items: [root], nextCursor: null, cloud: "off" as const }),
        loadConversation: vi.fn(async ({ conversationId }: LoadConversationRequest) => {
          const node = nodes.find(item => item.id === conversationId);
          if (!node) throw new Error("Conversation unavailable");
          return node;
        }),
        loadTimeline: vi.fn(async ({ conversationId }) => {
          const content = captured.get(conversationId)!;
          const item: TimelineItem = { id: `event-${conversationId}`, conversationId,
            runId: root.currentRunId!, agentId: `execution-${conversationId}`, sequence: "1",
            kind: "message", presentation: "normal", role: "assistant", content,
            contentBytes: String(content.length), truncated: false, provider: "codex", operation: null };
          return { items: [item], nextCursor: null, approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null };
        }),
      }),
      listChildConversations: vi.fn(async ({ parentId }: ListChildConversationsRequest) => ({
        items: nodes.filter(node => node.parentId === parentId), nextCursor: null, cloud: "off" as const,
      })),
      loadConversationPath: vi.fn(async ({ conversationId }: LoadConversationRequest) => ({
        items: nodes.slice(0, nodes.findIndex(node => node.id === conversationId) + 1),
        truncated: false, ownerConversationId: root.id,
      })),
    };
    return { api, root, child, grandchild, unavailableReason };
  }

  it("opens root, child, and grandchild through the same conversation timeline", async () => {
    const { api } = hierarchyApi();
    const { store } = renderApp(api);
    await screen.findByText("Captured compiler activity");
    click(await screen.findByRole("treeitem", { name: /Parser reviewer/ }));
    await screen.findByText("Captured reviewer activity");
    expect(store.getSnapshot().selectedConversationId).toBe("reviewer");
    expect(screen.queryByText("Captured compiler activity")).not.toBeInTheDocument();
    expect(screen.queryByRole("treeitem", { name: /Schema researcher/ })).not.toBeInTheDocument();
    click(screen.getByRole("button", { name: "Expand Parser reviewer" }));
    click(await screen.findByRole("treeitem", { name: /Schema researcher/ }));
    await screen.findByText("Captured researcher activity");
    expect(screen.queryByText("Captured reviewer activity")).not.toBeInTheDocument();
    expect(vi.mocked(api.loadTimeline).mock.calls.map(([request]) => request.conversationId)).toEqual(["compiler", "reviewer", "researcher"]);
  });

  it("goes back up through the ancestry and focuses the new timeline", async () => {
    const { api } = hierarchyApi();
    const { store } = renderApp(api);
    await screen.findByText("Captured compiler activity");
    await store.selectConversation("researcher");
    await settle();
    const ancestry = await screen.findByRole("navigation", { name: "Conversation ancestry" });
    click(within(ancestry).getByRole("button", { name: "Parser reviewer" }));
    await screen.findByText("Captured reviewer activity");
    await waitFor(() => expect(screen.getByRole("heading", { name: "Timeline" })).toHaveFocus());
  });

  it("keeps the current conversation and explains a failed path lookup", async () => {
    const { api } = hierarchyApi();
    api.loadConversationPath.mockRejectedValue(new Error("Conversation no longer available"));
    const { store } = renderApp(api);
    await screen.findByText("Captured compiler activity");
    await store.selectConversation("missing-child");
    await settle();
    expect(screen.getByRole("alert")).toHaveTextContent("Conversation no longer available");
    expect(screen.getByText("Captured compiler activity")).toBeVisible();
  });
});

describe("All work and ⌘J", () => {
  const waitingApi = () => {
    const first = createdConversation({ id: "first", title: "Evaluation rows", provider: "codex", runStatus: "waiting", rollupStatus: "needsAttention", currentRunId: "run-first" });
    const working = createdConversation({ id: "working", title: "Parser cleanup", provider: "claude", runStatus: "running", rollupStatus: "active", currentRunId: "run-working" });
    const second = createdConversation({ id: "second", title: "Tag names", projectRoot: "/tmp/other", provider: "codex", runStatus: "running", rollupStatus: "needsAttention", currentRunId: "run-second" });
    return createApi({ listConversations: vi.fn().mockResolvedValue({ items: [working, first, second], nextCursor: null, cloud: "off" as const }) });
  };

  it("lists roots waiting on you first under Needs you, then by project", async () => {
    renderApp(waitingApi());
    const needsYou = await screen.findByRole("tree", { name: "Needs you" });
    expect(within(needsYou).getAllByRole("treeitem").map((row) => row.getAttribute("aria-label"))).toEqual([
      "Evaluation rows, Codex, waiting for you", "Tag names, Codex, waiting for you",
    ]);
    expect(screen.getAllByRole("tree").map((tree) => tree.getAttribute("aria-labelledby") && document.getElementById(tree.getAttribute("aria-labelledby")!)?.textContent))
      .toEqual(["Needs you", "Chats · synthetic-project"]);
  });

  it("jumps to the next root waiting on you with ⌘J, not Ctrl+J, wrapping around", async () => {
    const { store } = renderApp(waitingApi());
    await screen.findByRole("tree", { name: "Needs you" });
    expect(store.getSnapshot().selectedConversationId).toBe("working");
    press("j");
    await waitFor(() => expect(store.getSnapshot().selectedConversationId).toBe("first"));
    for (const init of [{ metaKey: false, ctrlKey: true }, { ctrlKey: true }]) {
      press("j", init);
      await settle();
      expect(store.getSnapshot().selectedConversationId).toBe("first");
    }
    press("j");
    await waitFor(() => expect(store.getSnapshot().selectedConversationId).toBe("second"));
    press("j");
    await waitFor(() => expect(store.getSnapshot().selectedConversationId).toBe("first"));
    press("j", { repeat: true });
    press("j", { isComposing: true });
    await settle();
    expect(store.getSnapshot().selectedConversationId).toBe("first");
  });

  it("keeps ⌘J from moving the selection while the archive confirmation is open, which a selection change keeps on screen", async () => {
    const { store } = renderApp(waitingApi());
    await screen.findByRole("tree", { name: "Needs you" });
    click(await screen.findByRole("button", { name: "More" }));
    click(await screen.findByRole("menuitem", { name: "Archive conversation" }));
    await screen.findByRole("alertdialog", { name: "Archive Parser cleanup" });
    press("j");
    await settle();
    expect(store.getSnapshot().selectedConversationId).toBe("working");
    expect(screen.getByRole("alertdialog", { name: "Archive Parser cleanup" })).toBeInTheDocument();
    // Another way of selecting, such as the menu bar's, leaves the confirmation on screen too.
    await store.selectConversation("first");
    await settle();
    expect(screen.getByRole("alertdialog", { name: "Archive Parser cleanup" })).toBeInTheDocument();
  });

  it("scrolls the row ⌘J selects into view when it is outside the visible part of its section", async () => {
    const { store } = renderApp(waitingApi());
    await screen.findByRole("tree", { name: "Needs you" });
    const reveal = vi.mocked(Element.prototype.scrollIntoView);
    reveal.mockClear();
    press("j");
    await waitFor(() => expect(store.getSnapshot().selectedConversationId).toBe("first"));
    await settle();
    // The browser scrolls the row's section only when the row is not already in view.
    expect(reveal).toHaveBeenCalledWith({ block: "nearest" });
    expect(reveal.mock.contexts.at(-1)).toBe(screen.getByRole("treeitem", { name: "Evaluation rows, Codex, waiting for you" }));
  });

  it("hides a chat waiting on you until it stops waiting: ⌘J skips it, Undo brings it back, and this device remembers it", async () => {
    const { store, unmount } = renderApp(waitingApi());
    const needsYou = await screen.findByRole("tree", { name: "Needs you" });
    fireEvent.click(within(needsYou).getByRole("button", { name: "Actions for Evaluation rows" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Hide" }));
    await waitFor(() => expect(document.querySelector(".app-notice")).toHaveTextContent("Hidden Evaluation rows"));
    flush();
    expect(within(needsYou).getAllByRole("treeitem").map((row) => row.getAttribute("aria-label"))).toEqual(["Tag names, Codex, waiting for you"]);
    expect(JSON.parse(window.localStorage.getItem("prompting-time.needs-you-hidden")!)).toEqual([{ key: "first", plugin: null, version: "" }]);
    press("j");
    await waitFor(() => expect(store.getSnapshot().selectedConversationId).toBe("second"));
    press("j");
    await settle();
    expect(store.getSnapshot().selectedConversationId).toBe("second");

    click(within(document.querySelector<HTMLElement>(".app-notice")!).getByRole("button", { name: "Undo" }));
    expect(within(needsYou).getAllByRole("treeitem")).toHaveLength(2);
    expect(document.querySelector(".app-notice")).toBeNull();

    fireEvent.click(within(needsYou).getByRole("button", { name: "Actions for Evaluation rows" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Hide" }));
    await waitFor(() => expect(within(needsYou).getAllByRole("treeitem")).toHaveLength(1));
    unmount();
    renderApp(waitingApi());
    expect(within(await screen.findByRole("tree", { name: "Needs you" })).getAllByRole("treeitem").map((row) => row.getAttribute("aria-label"))).toEqual(["Tag names, Codex, waiting for you"]);
    expect(screen.getByRole("button", { name: "Hidden · 1" })).toBeInTheDocument();
  });

  it("brings back a hidden chat when a new request arrives while it still waits", async () => {
    const waiting = (newestPendingApprovalId: string) => createdConversation({
      id: "first", title: "Evaluation rows", provider: "codex", runStatus: "waiting", rollupStatus: "needsAttention", currentRunId: "run-first", newestPendingApprovalId,
    });
    const list = vi.fn().mockResolvedValue({ items: [waiting("approval-1")], nextCursor: null, cloud: "off" as const });
    const api = createApi({ listConversations: list, loadConversation: vi.fn().mockResolvedValue(waiting("approval-2")) });
    const { store } = renderApp(api);
    const needsYou = await screen.findByRole("tree", { name: "Needs you" });
    fireEvent.click(within(needsYou).getByRole("button", { name: "Actions for Evaluation rows" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Hide" }));
    await waitFor(() => expect(screen.queryByRole("tree", { name: "Needs you" })).not.toBeInTheDocument());
    expect(JSON.parse(window.localStorage.getItem("prompting-time.needs-you-hidden")!)).toEqual([{ key: "first", plugin: null, version: "approval-1" }]);

    // A child asks something new: the chat still waits, now on approval-2.
    store.refreshConversation("first");
    await waitFor(() => expect(within(screen.getByRole("tree", { name: "Needs you" })).getAllByRole("treeitem").map((row) => row.getAttribute("aria-label")))
      .toEqual(["Evaluation rows, Codex, waiting for you"]));
    await waitFor(() => expect(JSON.parse(window.localStorage.getItem("prompting-time.needs-you-hidden")!)).toEqual([]));
  });

  it("forgets a hidden chat once it no longer waits, so it shows the next time it waits", async () => {
    window.localStorage.setItem("prompting-time.needs-you-hidden", JSON.stringify([{ key: "first", plugin: null, version: "" }, { key: "gone", plugin: null, version: "" }]));
    const answered = createdConversation({ id: "first", title: "Evaluation rows", provider: "codex", runStatus: "completed", rollupStatus: "completed", currentRunId: "run-first" });
    renderApp(createApi({ listConversations: vi.fn().mockResolvedValue({ items: [answered], nextCursor: null, cloud: "off" as const }) }));
    await screen.findByRole("treeitem", { name: /^Evaluation rows/ });
    // A chat Prompting Time hasn't loaded can't be checked, so it stays hidden.
    await waitFor(() => expect(JSON.parse(window.localStorage.getItem("prompting-time.needs-you-hidden")!)).toEqual([{ key: "gone", plugin: null, version: "" }]));
  });

  it("drops the Nothing needs you line while something needs you, and keeps Needs you whatever the status filter", async () => {
    const waiting = createdConversation({ id: "first", title: "Evaluation rows", provider: "codex", runStatus: "waiting", rollupStatus: "needsAttention", currentRunId: "run-first" });
    const { store } = renderApp(createApi({ listConversations: vi.fn().mockResolvedValue({ items: [waiting], nextCursor: null, cloud: "off" as const }) }));
    await screen.findByRole("tree", { name: "Needs you" });
    expect(screen.queryByText("Nothing needs you")).toBeNull();
    store.setStatusFilter("completed");
    flush();
    expect(within(screen.getByRole("tree", { name: "Needs you" })).getByRole("treeitem", { name: /^Evaluation rows/ })).toBeVisible();
    expect(screen.queryByText("Nothing needs you")).toBeNull();
  });

  it("narrows only the Chats sections by status, shows that a filter is on, and clears it", async () => {
    const waiting = createdConversation({ id: "first", title: "Evaluation rows", provider: "codex", runStatus: "waiting", rollupStatus: "needsAttention", currentRunId: "run-first" });
    const done = createdConversation({ id: "done", title: "Shader cache warmup", provider: "codex", runStatus: "completed", rollupStatus: "completed", currentRunId: "run-done" });
    const running = createdConversation({ id: "running", title: "Parser cleanup", provider: "claude", runStatus: "running", rollupStatus: "active", currentRunId: "run-running" });
    const { store } = renderApp(createApi({ listConversations: vi.fn().mockResolvedValue({ items: [waiting, done, running], nextCursor: null, cloud: "off" as const }) }));
    await screen.findByRole("treeitem", { name: /^Parser cleanup/ });
    const filterTrigger = () => screen.getByRole("button", { name: /^Filter conversations/ });
    expect(filterTrigger().closest(".sidebar-filter")).not.toHaveAttribute("data-active");
    expect(screen.queryByRole("button", { name: "Show all chats" })).toBeNull();

    store.setStatusFilter("completed");
    flush();
    expect(screen.getByRole("treeitem", { name: /^Shader cache warmup/ })).toBeVisible();
    expect(screen.queryByRole("treeitem", { name: /^Parser cleanup/ })).toBeNull();
    expect(within(screen.getByRole("tree", { name: "Needs you" })).getByRole("treeitem", { name: /^Evaluation rows/ })).toBeVisible();
    expect(filterTrigger().closest(".sidebar-filter")).toHaveAttribute("data-active");
    expect(screen.getByText("Chats: Completed only")).toBeVisible();

    click(screen.getByRole("button", { name: "Show all chats" }));
    expect(store.getSnapshot().statusFilter).toBe("all");
    expect(screen.getByRole("treeitem", { name: /^Parser cleanup/ })).toBeVisible();
    expect(screen.queryByText("Chats: Completed only")).toBeNull();
  });

  it("says when the status filter leaves no chat in the Chats sections", async () => {
    const running = createdConversation({ id: "running", title: "Parser cleanup", provider: "claude", runStatus: "running", rollupStatus: "active", currentRunId: "run-running" });
    const { store } = renderApp(createApi({ listConversations: vi.fn().mockResolvedValue({ items: [running], nextCursor: null, cloud: "off" as const }) }));
    await screen.findByRole("treeitem", { name: /^Parser cleanup/ });
    store.setStatusFilter("failed");
    flush();
    expect(screen.getByText("No Failed chats")).toBeVisible();
  });

  it("does nothing on ⌘J when nothing waits on you", async () => {
    const { store } = renderApp(createApi());
    await screen.findByRole("treeitem", { name: /Auth refactor/ });
    press("j");
    await settle();
    expect(store.getSnapshot().selectedConversationId).toBe("c1");
  });
});

describe("Wooper's reviews as status format 2 items", () => {
  /** Wooper whose status lists invented reviews as items in its declared groups. */
  function wooperApi() {
    const pluginRequest = vi.fn(async (sent: PluginActionRequest) => (sent.action === "status"
      ? actionResult({ stdout: JSON.stringify(fixtureStatus("Running · next poll 3:45 PM", { items: fixtureWooperItems(), reviews: [{ run_id: "run-101" }] })) })
      : actionResult({ stdout: JSON.stringify(fixtureSettings) })));
    return { pluginRequest, api: createApi({ listPlugins: vi.fn(async () => [fixturePlugin()]), pluginRequest }) };
  }

  it("searches work and chats from the sidebar: Enter opens the first result in the plugin's page, and Escape clears", async () => {
    renderApp(wooperApi().api);
    await screen.findByRole("treeitem", { name: /^separate cache configuration/ });
    const search = screen.getByRole("searchbox", { name: "Search work and chats" });

    fireEvent.input(search, { target: { value: "#55" } });
    flush();
    const results = screen.getByRole("region", { name: "Search results" });
    expect(within(results).getAllByRole("treeitem").map((row) => row.getAttribute("aria-label"))).toEqual(["move the projection, Review failed · Wooper"]);
    expect(screen.queryByRole("button", { name: /^Needs you/ })).not.toBeInTheDocument();
    fireEvent.keyDown(search, { key: "Enter" });
    flush();
    await settle();
    expect(document.querySelector("iframe.plugin-frame")).toHaveAttribute("src", "pt-plugin://wooper/index.html");
    expect(screen.getByRole("heading", { level: 1, name: "Wooper" })).toBeInTheDocument();
    expect(selectedRow()).toBe("move the projection, Review failed · Wooper");
    click(screen.getByRole("button", { name: "All work" }));

    fireEvent.input(search, { target: { value: "auth" } });
    flush();
    fireEvent.keyDown(search, { key: "Enter" });
    flush();
    await settle();
    expect(screen.getByRole("heading", { level: 1, name: "Auth refactor" })).toBeInTheDocument();

    fireEvent.keyDown(search, { key: "Escape" });
    flush();
    expect(search).toHaveValue("");
    expect(screen.queryByRole("region", { name: "Search results" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^Needs you/ })).toHaveAttribute("aria-expanded", "true");
  });

  it("finds an item in the palette's Work group and opens it in the page", async () => {
    renderApp(wooperApi().api);
    await screen.findByRole("treeitem", { name: /^separate cache configuration/ });
    press("k");
    const input = await screen.findByRole("combobox", { name: "Search conversations, work, and commands" });
    fireEvent.input(input, { target: { value: "tags package" } });
    flush();
    expect(screen.getByRole("option", { name: /add the tags package/ })).toHaveTextContent("Needs a look · gadgets#77");
    fireEvent.keyDown(input, { key: "Enter" });
    flush();
    await settle();
    expect(document.querySelector("iframe.plugin-frame")).not.toBeNull();
    expect(selectedRow()).toBe("add the tags package, Needs a look · Wooper");
  });
});

describe("archived chats", () => {
  const archived = [
    { instance: "local" as const, id: "old-1", title: "Old refactor", projectRoot: "/projects/compiler", remote: null, worktreeRemoved: false, worktreeKeptReason: "untracked files" },
    { instance: "local" as const, id: "old-2", title: "Gone worktree", projectRoot: "/projects/renderer", remote: null, worktreeRemoved: true, worktreeKeptReason: null },
  ];
  /** An API whose archived list is `items`, whose loadConversation also finds the restored chats. */
  function archivedApi(overrides: Partial<AppApi> = {}) {
    const base = createApi();
    return createApi({
      listArchivedConversations: vi.fn().mockResolvedValue({ items: archived, nextCursor: null }),
      loadConversation: vi.fn(async (request: Routed<LoadConversationRequest>) => {
        const chat = archived.find(({ id }) => id === request.conversationId);
        return chat ? createdConversation({ id: chat.id, title: chat.title, projectRoot: chat.projectRoot }) : base.loadConversation(request);
      }),
      ...overrides,
    });
  }

  it("lists archived chats after a click and restores one to the top of All work, saying its removed worktree was rebuilt", async () => {
    const restoreConversation = vi.fn().mockResolvedValue({ worktree: { kind: "rebuilt" } });
    renderApp(archivedApi({ restoreConversation }));
    const toggle = await screen.findByRole("button", { name: "Archived · 2" });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("list", { name: "Archived" })).not.toBeInTheDocument();
    click(toggle);
    const list = screen.getByRole("list", { name: "Archived" });
    expect(within(list).getByText("compiler · worktree kept: untracked files")).toBeVisible();
    expect(within(list).getByText("renderer · worktree removed")).toBeVisible();
    expect(await axeViolations()).toEqual([]);

    click(within(list).getByRole("button", { name: "Restore Gone worktree" }));
    await waitFor(() => expect(document.querySelector(".app-notice")).toHaveTextContent("Restored Gone worktree. Its worktree was removed while it was archived, so Prompting Time rebuilt it at the commit it started from."));
    expect(restoreConversation).toHaveBeenCalledWith({ instance: "local", conversationId: "old-2" });
    expect(selectedRow()).toMatch(/^Gone worktree/);
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Gone worktree");
    expect(screen.getByRole("button", { name: "Archived · 1" })).toBeInTheDocument();
    expect(within(screen.getByRole("list", { name: "Archived" })).queryByText("Gone worktree")).not.toBeInTheDocument();
  });

  it("names a cloud task's repo and branch in place of a folder, in the header and the archived list", async () => {
    const remote = { repository: "example-org/widgets", gitRef: "release" };
    const onRepo = { instance: "cloud" as const, id: "old-3", title: "Cut the release", projectRoot: null, remote, worktreeRemoved: false, worktreeKeptReason: null };
    const open = createdConversation({ id: "open", title: "Fix the build", projectRoot: null, remote: { ...remote, gitRef: null } });
    renderApp(createApi({
      listConversations: vi.fn().mockResolvedValue({ items: [open], nextCursor: null, cloud: "off" as const }),
      listArchivedConversations: vi.fn().mockResolvedValue({ items: [onRepo], nextCursor: null }),
    }));
    await waitFor(() => expect(document.querySelector(".shell-meta")).toHaveTextContent(/ · example-org\/widgets$/));
    click(await screen.findByRole("button", { name: "Archived · 1" }));
    expect(within(screen.getByRole("list", { name: "Archived" })).getByText("example-org/widgets on release")).toBeVisible();
  });

  it("says only Restored when the worktree is still there", async () => {
    renderApp(archivedApi({ restoreConversation: vi.fn().mockResolvedValue({ worktree: { kind: "kept" } }) }));
    click(await screen.findByRole("button", { name: "Archived · 2" }));
    click(screen.getByRole("button", { name: "Restore Old refactor" }));
    await waitFor(() => expect(document.querySelector(".app-notice")).toHaveTextContent(/^Restored Old refactor$/));
  });

  it("opens a restored chat whose worktree could not be rebuilt as read-only, saying why", async () => {
    const reason = "This chat's worktree was removed while it was archived, and Prompting Time could not rebuild it.";
    const readOnly = { canSend: false, canInterrupt: false, canArchive: true, canRoute: false, canRebuildWorktree: false, unavailableReason: reason };
    renderApp(archivedApi({
      restoreConversation: vi.fn().mockResolvedValue({ worktree: { kind: "notRebuilt", reason: "its base commit no longer exists in the repository" } }),
      loadConversation: vi.fn().mockResolvedValue(createdConversation({ id: "old-2", title: "Gone worktree", projectRoot: "/projects/renderer", capabilities: readOnly })),
    }));
    click(await screen.findByRole("button", { name: "Archived · 2" }));
    click(screen.getByRole("button", { name: "Restore Gone worktree" }));
    await waitFor(() => expect(document.querySelector(".app-notice")).toHaveTextContent(
      "Restored Gone worktree as read-only. Its worktree was removed while it was archived and could not be rebuilt: its base commit no longer exists in the repository."));
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Gone worktree");
    const composer = within(screen.getByRole("region", { name: "Message composer" }));
    expect(composer.getByText(reason)).toBeVisible();
    expect(composer.queryByRole("textbox")).not.toBeInTheDocument();
  });

  it("shows no Archived fold while nothing is archived, and reads the list again after archiving", async () => {
    const listArchivedConversations = vi.fn().mockResolvedValue({ items: [], nextCursor: null });
    renderApp(createApi({ listArchivedConversations, archiveConversation: vi.fn().mockResolvedValue(undefined) }));
    await waitFor(() => expect(listArchivedConversations).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("button", { name: /^Archived/ })).not.toBeInTheDocument();

    listArchivedConversations.mockResolvedValue({ items: [{ id: "c1", title: "Auth refactor", projectRoot: null, remote: null, worktreeRemoved: false, worktreeKeptReason: null }], nextCursor: null });
    click(await screen.findByRole("button", { name: "More" }));
    click(await screen.findByRole("menuitem", { name: "Archive conversation" }));
    click(within(await screen.findByRole("alertdialog", { name: "Archive Auth refactor" })).getByRole("button", { name: "Confirm archive" }));
    click(await screen.findByRole("button", { name: "Archived · 1" }));
    expect(within(screen.getByRole("list", { name: "Archived" })).getByText("no folder")).toBeVisible();
  });

  it("keeps a chat in the list and says why when restoring it fails", async () => {
    renderApp(archivedApi({ restoreConversation: vi.fn().mockRejectedValue(new Error("The conversation was not found.")) }));
    click(await screen.findByRole("button", { name: "Archived · 2" }));
    click(screen.getByRole("button", { name: "Restore Old refactor" }));
    expect(await within(screen.getByRole("region", { name: "Archived chats" })).findByRole("alert")).toHaveTextContent("The conversation was not found.");
    expect(screen.getByRole("button", { name: "Restore Old refactor" })).toBeEnabled();
  });

  it("counts a list that has more pages with a plus and loads the next page on request", async () => {
    const listArchivedConversations = vi.fn(async ({ cursor }: { cursor: string | null }) => (cursor === null
      ? { items: [archived[0]!], nextCursor: "next" }
      : { items: [archived[1]!], nextCursor: null }));
    renderApp(createApi({ listArchivedConversations }));
    click(await screen.findByRole("button", { name: "Archived · 1+" }));
    click(screen.getByRole("button", { name: "Load more archived chats" }));
    expect(await screen.findByRole("button", { name: "Archived · 2" })).toBeInTheDocument();
    expect(listArchivedConversations).toHaveBeenLastCalledWith({ instance: "local", cursor: "next", limit: 50 });
    expect(screen.queryByRole("button", { name: "Load more archived chats" })).not.toBeInTheDocument();
  });
});

describe("a cloud task on a repo with no environment file", () => {
  const proposal = { repository: "example-org/gadgets", text: '{\n  "image": "registry.example.com/invented:1",\n  "setup": {"steps": [{"uses": "go"}]}\n}\n', sha256: "invented-sha256", image: "registry.example.com/invented:1" };
  const waiting = createdConversation({ id: "gadgets", title: "Fix the build", instance: "cloud", projectRoot: null, remote: { repository: proposal.repository, gitRef: null },
    currentRunId: "run-1", provider: "claude", runStatus: "running", rollupStatus: "active", environmentProposal: proposal });
  /** An app whose one chat waits on the proposal until `answered` reads it again as `after`. */
  function proposalApp(after: ConversationSummary) {
    const answerEnvironmentProposal = vi.fn().mockResolvedValue(undefined);
    const submitMessage = vi.fn();
    let answered = false;
    const api = createApi({
      listConversations: vi.fn(async () => ({ items: [answered ? after : waiting], nextCursor: null, cloud: "connected" as const })),
      loadConversation: vi.fn(async () => (answered ? after : waiting)),
      loadConversationPath: vi.fn(async () => ({ items: [answered ? after : waiting], truncated: false, ownerConversationId: "gadgets" })),
      answerEnvironmentProposal: vi.fn(async (request) => {
        answered = true;
        await answerEnvironmentProposal(request);
      }),
      submitMessage,
    });
    renderApp(api);
    return { answerEnvironmentProposal, submitMessage };
  }

  it("shows the proposed file read-only, waits for Matt, and Approve sends that file's answer, then the task prepares its dependencies", async () => {
    const { answerEnvironmentProposal, submitMessage } = proposalApp({ ...waiting, environmentProposal: null, preparingDependencies: true });
    const panel = within(await screen.findByRole("region", { name: "Proposed environment file" }));
    expect(panel.getByText("This repo has no environment file. Prompting Time proposes this one:")).toBeVisible();
    const file = panel.getByLabelText("Environment file for example-org/gadgets");
    expect(file.tagName).toBe("PRE");
    expect(file).toHaveTextContent('"uses": "go"');
    expect(panel.queryByRole("textbox")).toBeNull();
    expect(panel.getByText("It starts from registry.example.com/invented:1, which must contain claude, codex and git.")).toBeVisible();
    expect(document.querySelector(".shell-meta")).toHaveTextContent(/waiting for you/);
    click(panel.getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(answerEnvironmentProposal).toHaveBeenCalledWith({ instance: "cloud", repository: "example-org/gadgets", sha256: "invented-sha256", approve: true }));
    await waitFor(() => expect(screen.queryByRole("region", { name: "Proposed environment file" })).toBeNull());
    expect(document.querySelector(".shell-meta")).toHaveTextContent(/preparing the repo's dependencies/);
    // Approving sends only the answer; the task's waiting turn goes on on the cloud instance.
    expect(submitMessage).not.toHaveBeenCalled();
  });

  it("sends Cancel's answer, and the task reads as failed with no file proposed", async () => {
    const { answerEnvironmentProposal } = proposalApp({ ...waiting, environmentProposal: null, runStatus: "failed", rollupStatus: "failed" });
    const panel = within(await screen.findByRole("region", { name: "Proposed environment file" }));
    click(panel.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(answerEnvironmentProposal).toHaveBeenCalledWith({ instance: "cloud", repository: "example-org/gadgets", sha256: "invented-sha256", approve: false }));
    await waitFor(() => expect(screen.queryByRole("region", { name: "Proposed environment file" })).toBeNull());
    expect(document.querySelector(".shell-meta")).toHaveTextContent(/failed/);
  });
});

describe("the Plugins section", () => {
  const nextPoll = () => {
    const next = new Date();
    next.setHours(23, 45, 0, 0);
    return next;
  };
  const shortTime = (date: Date) => date.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });

  /** A fake bridge with Wooper installed; `status` answers its status action. */
  function agentsApi(plugin = fixturePlugin(), status: () => unknown = () => fixtureStatus(`Running · next poll ${shortTime(nextPoll())}`)) {
    let handler: ((event: AppEvent) => void) | null = null;
    const api = createApi({
      listPlugins: vi.fn(async () => [plugin]),
      pluginRequest: vi.fn(async (request: PluginActionRequest) => request.action === "status"
        ? actionResult({ stdout: JSON.stringify(status()) })
        : actionResult({ stdout: JSON.stringify(fixtureSettings) })),
      listenToAppEvents: vi.fn(async (listener: (event: AppEvent) => void) => {
        handler = listener;
        return () => {};
      }),
    });
    return { api, emit: (event: AppEvent) => handler?.(event) };
  }

  it("lists each plugin at the bottom of the sidebar, below the list, with its status in words", async () => {
    renderApp(agentsApi().api);
    const plugins = await screen.findByRole("region", { name: "Plugins" });
    expect(await within(plugins).findByText(`Running · next poll ${shortTime(nextPoll())}`)).toBeVisible();
    expect(within(plugins).getByRole("button", { name: "Wooper" })).toHaveAccessibleDescription(`Running · next poll ${shortTime(nextPoll())}`);
    // All is well, so no dot: red, orange, and green each mean something else.
    expect(plugins.querySelector(".plugin-row-status .pt-status-dot")).toHaveAttribute("data-status", "idle");
    expect(within(plugins).getByRole("button", { name: "Add plugin…" })).toBeVisible();
    const list = screen.getByRole("treeitem", { name: /Auth refactor/ });
    expect(list.compareDocumentPosition(plugins) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // The rows scroll inside their section; the search stays above every section and the plugins below them.
    expect(list.closest(".work-section-body")).not.toBeNull();
    expect(plugins.closest(".all-work")).toBeNull();
    expect(screen.getByRole("searchbox", { name: "Search work and chats" }).closest(".all-work")).toBeNull();
    // Nothing needs you, so there is no Needs you; a quiet line at the top of the list says so.
    expect(screen.queryByRole("button", { name: /^Needs you/ })).not.toBeInTheDocument();
    const quiet = screen.getByText("Nothing needs you");
    expect(quiet.closest(".all-work")).not.toBeNull();
    expect(quiet.compareDocumentPosition(list) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(screen.getByRole("searchbox", { name: "Search work and chats" })).toHaveAttribute("placeholder", "Search");
    expect(await axeViolations()).toEqual([]);
  });

  it("reads the plugin again when a pluginChanged event arrives", async () => {
    let reviewing: string | null = null;
    const fake = agentsApi(fixturePlugin(), () => fixtureStatus(`Running · next poll ${shortTime(nextPoll())}`,
      reviewing ? { agent: { words: `Reviewing ${reviewing}`, dot: "running" } } : {}));
    renderApp(fake.api);
    await screen.findByText(/^Running · next poll/);
    reviewing = "acme/widgets#101";
    fake.emit({ kind: "pluginChanged", sequence: "1", instance: "local", plugin: "wooper", files: ["round.lock/round.json"] });

    const words = await screen.findByText("Reviewing acme/widgets#101");
    expect(words.closest(".plugin-row-status")?.querySelector(".pt-status-dot")).toHaveAttribute("data-status", "running");
  });

  it("shows what is missing on a plugin that cannot start", async () => {
    const stopped = fixturePlugin({
      process: { kind: "notRunning", exit: null },
      prerequisites: [{ command: "slackdump", purpose: "Reads the review asks.", needed: true, path: null }],
    });
    const { api } = agentsApi(stopped);
    renderApp(api);
    const words = await screen.findByText("Missing slackdump");
    expect(words.closest(".plugin-row-status")?.querySelector(".pt-status-dot")).toHaveAttribute("data-status", "error");
    click(screen.getByRole("button", { name: "Wooper actions" }));
    expect(await screen.findByRole("menuitem", { name: "Start" })).toHaveAttribute("aria-disabled", "true");
    expect(api.pluginRequest).not.toHaveBeenCalled();
  });

  it("goes back to the plugin's page from its Logs or Settings with a button above the tabs", async () => {
    renderApp(agentsApi().api);
    const plugins = await screen.findByRole("region", { name: "Plugins" });
    click(within(plugins).getByRole("button", { name: "Wooper actions" }));
    click(await screen.findByRole("menuitem", { name: "Settings" }));
    expect(await screen.findByRole("tab", { name: "Settings" })).toHaveAttribute("aria-selected", "true");
    click(screen.getByRole("button", { name: "Back to the page" }));
    const frame = screen.getByLabelText("Wooper's page");
    await waitFor(() => expect(frame).toBeVisible());
    expect(screen.queryByRole("tab")).not.toBeInTheDocument();
    await waitFor(() => expect(frame).toHaveFocus());
  });

  it("opens a plugin's page from its row with the sidebar folded to a rail, its Logs and Settings from the header's menu, and a chat from the unfolded sidebar", async () => {
    renderApp(agentsApi().api);
    const plugins = await screen.findByRole("region", { name: "Plugins" });
    const name = within(plugins).getByRole("button", { name: "Wooper" });
    click(name);

    expect(await screen.findByRole("heading", { name: "Wooper", level: 1 })).toBeInTheDocument();
    const frame = screen.getByLabelText("Wooper's page") as HTMLIFrameElement;
    // Named for screen readers without a title, which would show as a tooltip over the page on hover.
    expect(frame).not.toHaveAttribute("title");
    // The name folded away with the sidebar, so the focus moves into the page.
    await waitFor(() => expect(document.activeElement).toBe(frame));
    const posted = vi.spyOn(frame.contentWindow!, "postMessage");
    window.dispatchEvent(new MessageEvent("message", { data: { version: 2, type: "ready" }, source: frame.contentWindow }));
    await settle();
    expect(posted.mock.calls).toEqual([[{ version: 2, type: "theme", mode: "light" }, "*"], [{ version: 2, type: "open", route: "/" }, "*"]]);
    expect(name).toHaveAttribute("aria-current", "true");
    expect(screen.queryByRole("tab")).not.toBeInTheDocument();
    // The sidebar folds to its rail, so the header's menu is the plugin's only one on screen.
    expect(screen.queryByRole("complementary", { name: "All work" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "All work" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("button", { name: "Wooper actions" })).not.toBeInTheDocument();
    expect(within(screen.getByRole("banner")).getByText(`Running · next poll ${shortTime(nextPoll())}`)).toBeInTheDocument();

    click(within(screen.getByRole("banner")).getByRole("button", { name: "More" }));
    expect((await screen.findAllByRole("menuitem")).map((item) => item.textContent)).toEqual(["Stop", "Settings", "Logs"]);
    click(screen.getByRole("menuitem", { name: "Logs" }));
    expect(await screen.findByRole("tab", { name: "Logs" })).toHaveAttribute("aria-selected", "true");
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("tab", { name: "Logs" })));
    // The page hides but stays loaded, so it shows again as it was.
    expect(screen.getByLabelText("Wooper's page")).toBe(frame);
    expect(frame).not.toBeVisible();
    click(screen.getByRole("tab", { name: "Settings" }));
    expect(await screen.findByRole("spinbutton", { name: "Poll every" })).toHaveValue(15);
    click(screen.getByRole("button", { name: "Show inspector" }));
    expect(within(screen.getByRole("complementary", { name: "Inspector" })).getByText("Asks you first")).toBeInTheDocument();
    click(within(screen.getByRole("banner")).getByRole("button", { name: "More" }));
    click(await screen.findByRole("menuitem", { name: "Open page" }));
    await waitFor(() => expect(frame).toBeVisible());
    expect(screen.getByLabelText("Wooper's page")).toBe(frame);
    await waitFor(() => expect(frame).toHaveFocus());

    // The rail unfolds the sidebar; the plugin stays until a chat is chosen. « at the sidebar's top
    // folds it again, and focus follows to whichever control is on screen.
    click(screen.getByRole("button", { name: "All work" }));
    expect(screen.getByRole("complementary", { name: "All work" })).toBeVisible();
    expect(rail()).toBeNull();
    expect(screen.getByLabelText("Wooper's page")).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("button", { name: "Fold All work" })).toHaveFocus());
    expect(screen.getByRole("button", { name: "Fold All work" })).toHaveTextContent("«");
    click(screen.getByRole("button", { name: "Fold All work" }));
    expect(screen.queryByRole("complementary", { name: "All work" })).not.toBeInTheDocument();
    await waitFor(() => expect(rail()).toHaveFocus());
    expect(screen.getByLabelText("Wooper's page")).toBeInTheDocument();
    click(rail()!);
    expect(screen.getByRole("treeitem", { name: /Auth refactor/ })).toHaveAttribute("aria-selected", "false");
    click(screen.getByRole("treeitem", { name: /Auth refactor/ }));
    await waitFor(() => expect(frame).not.toBeVisible());
    expect(screen.getByRole("heading", { name: "Auth refactor", level: 1 })).toBeInTheDocument();
    expect(screen.getByRole("complementary", { name: "All work" })).toBeVisible();
  });

  it("names how many chats wait on you on the rail", async () => {
    const waiting = createdConversation({ id: "first", title: "Evaluation rows", provider: "codex", runStatus: "waiting", rollupStatus: "needsAttention", currentRunId: "run-first" });
    const { api } = agentsApi();
    api.listConversations = vi.fn().mockResolvedValue({ items: [waiting], nextCursor: null, cloud: "off" as const });
    renderApp(api);
    click(within(await screen.findByRole("region", { name: "Plugins" })).getByRole("button", { name: "Wooper" }));
    expect(screen.getByRole("button", { name: "All work · 1 waiting on you" })).toBeInTheDocument();
    expect(rail()?.firstElementChild).toHaveTextContent("»");
  });

  it("installs from a release archive only with its SHA-256, then opens the new plugin", async () => {
    const { api } = agentsApi();
    const installed = fixturePlugin({ source: { kind: "archive", path: "/synthetic/release/wooper-0.1.0.tar.gz", sha256: "c".repeat(64) } });
    api.listPlugins = vi.fn().mockResolvedValue([]);
    api.pickPluginArchive = vi.fn().mockResolvedValue("/synthetic/release/wooper-0.1.0.tar.gz");
    api.installPlugin = vi.fn(async () => {
      api.listPlugins = vi.fn().mockResolvedValue([installed]);
      return { kind: "installed" as const, plugin: installed };
    });
    renderApp(api);
    const plugins = await screen.findByRole("region", { name: "Plugins" });
    expect(within(plugins).queryByRole("listitem")).not.toBeInTheDocument();
    click(within(plugins).getByRole("button", { name: "Add plugin…" }));
    click(await screen.findByRole("menuitem", { name: "Install from a release archive…" }));

    const dialog = await screen.findByRole("alertdialog", { name: "Install from a release archive" });
    expect(dialog).toHaveTextContent("/synthetic/release/wooper-0.1.0.tar.gz");
    const install = within(dialog).getByRole("button", { name: "Install" });
    expect(install).toBeDisabled();
    fireEvent.input(within(dialog).getByRole("textbox", { name: "SHA-256" }), { target: { value: ` ${"C".repeat(64)} ` } });
    flush();
    click(install);

    expect(await screen.findByRole("heading", { name: "Wooper", level: 1 })).toBeInTheDocument();
    expect(api.installPlugin).toHaveBeenCalledExactlyOnceWith({ instance: "local", source: { kind: "archive", path: "/synthetic/release/wooper-0.1.0.tar.gz", sha256: "c".repeat(64) }, access: null });
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
  });

  it("keeps Add plugin once a plugin is installed, runs a plugin folder in place from the palette, and keeps a refused install in its dialog", async () => {
    const { api } = agentsApi();
    api.pickPluginFolder = vi.fn().mockResolvedValue("/synthetic/wooper");
    api.installPlugin = vi.fn().mockRejectedValue(new BridgeError("plugin-manifest-invalid", "The plugin's manifest is invalid: fixture reason", null));
    renderApp(api);
    const plugins = await screen.findByRole("region", { name: "Plugins" });
    expect(within(plugins).getByRole("button", { name: "Add plugin…" })).toBeVisible();
    press("k");
    const search = await screen.findByRole("combobox", { name: "Search conversations, work, and commands" });
    fireEvent.input(search, { target: { value: "Run a plugin folder in place" } });
    flush();
    fireEvent.keyDown(search, { key: "Enter" });
    flush();
    const dialog = await screen.findByRole("alertdialog", { name: "Run a plugin folder in place" });
    click(within(dialog).getByRole("button", { name: "Install" }));

    expect(await within(dialog).findByRole("alert")).toHaveTextContent("The plugin's manifest is invalid: fixture reason");
    expect(api.installPlugin).toHaveBeenCalledExactlyOnceWith({ instance: "local", source: { kind: "folder", path: "/synthetic/wooper" }, access: null });
    click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
  });
});

describe("agent controls", () => {
  const controlActions = [
    { name: "round", title: "Poll now", description: "Runs a round now.", confirm: false },
    { name: "pause", title: "Pause", description: "Pauses the schedule.", confirm: false },
    { name: "resume", title: "Resume", description: "Resumes the schedule.", confirm: false },
  ];
  /** Wooper blocked by Docker with a review in progress; its actions succeed. */
  function controlsApi() {
    const status = fixtureStatus("Can't review · Docker isn't running", {
      agent: { words: "Can't review · Docker isn't running", dot: "error" },
      blockers: [{ id: "docker", title: "Docker isn't running", dot: "error", route: "/causes/docker", action: "round" }],
      items: fixtureWooperItems(),
    });
    const pluginRequest = vi.fn(async (sent: PluginActionRequest) => {
      switch (sent.action) {
        case "status": return actionResult({ stdout: JSON.stringify(status) });
        case "round": return actionResult({ stdout: "polled: 2 retries\nround done\n" });
        case "pause": return actionResult({ stdout: "paused\n" });
        default: return actionResult({ stdout: JSON.stringify(fixtureSettings) });
      }
    });
    const plugin = fixturePlugin({ actions: [...fixturePlugin().actions, ...controlActions] });
    const api = createApi({
      listPlugins: vi.fn(async () => [plugin]),
      pluginRequest,
      stopPlugin: vi.fn(async () => fixturePlugin({ process: { kind: "notRunning", exit: null } })),
    });
    return { api, pluginRequest, plugin };
  }

  it("runs Pause and Poll now from the plugin's row menu, and asks before Stop with the items in progress it ends", async () => {
    const { api, pluginRequest } = controlsApi();
    renderApp(api);
    const plugins = await screen.findByRole("region", { name: "Plugins" });
    const words = await within(plugins).findByText("Can't review · Docker isn't running");
    expect(words.closest(".plugin-row-status")?.querySelector(".pt-status-dot")).toHaveAttribute("data-status", "error");
    const menu = async () => {
      click(within(plugins).getByRole("button", { name: "Wooper actions" }));
      return screen.findAllByRole("menuitem");
    };

    expect((await menu()).map((item) => item.textContent)).toEqual(["Poll now", "Pause", "Stop", "Settings", "Logs"]);
    const beforePause = pluginReads(api, "wooper");
    click(screen.getByRole("menuitem", { name: "Pause" }));
    await waitFor(() => expect(pluginRequest).toHaveBeenCalledWith({ instance: "local", plugin: "wooper", action: "pause", args: [], confirmedFingerprint: null }));
    await readOnlyStatusOf(api, "wooper", beforePause);
    await waitFor(() => expect(screen.queryByRole("menu")).not.toBeInTheDocument());
    await menu();
    await waitFor(() => expect(screen.getByRole("menuitem", { name: "Poll now" })).not.toHaveAttribute("aria-disabled", "true"));
    click(screen.getByRole("menuitem", { name: "Poll now" }));
    await waitFor(() => expect(pluginRequest).toHaveBeenCalledWith({ instance: "local", plugin: "wooper", action: "round", args: [], confirmedFingerprint: null }));

    await waitFor(() => expect(screen.queryByRole("menu")).not.toBeInTheDocument());
    await menu();
    await waitFor(() => expect(screen.getByRole("menuitem", { name: "Stop" })).not.toHaveAttribute("aria-disabled", "true"));
    click(screen.getByRole("menuitem", { name: "Stop" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Stop Wooper?" });
    // The item whose dot says it runs now.
    expect(within(dialog).getAllByRole("listitem").map((item) => item.textContent)).toEqual(["stream uploads in chunks"]);
    expect(api.stopPlugin).not.toHaveBeenCalled();
    click(within(dialog).getByRole("button", { name: "Stop Wooper" }));
    await waitFor(() => expect(api.stopPlugin).toHaveBeenCalledExactlyOnceWith({ instance: "local", plugin: "wooper" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
  });

  it("offers Start in place of Stop once stopped", async () => {
    const { api, plugin } = controlsApi();
    const stopped = { ...plugin, process: { kind: "notRunning" as const, exit: null } };
    api.startPlugin = vi.fn(async () => stopped);
    let emit: (event: AppEvent) => void = () => {};
    api.listenToAppEvents = vi.fn(async (listener: (event: AppEvent) => void) => {
      emit = listener;
      return () => {};
    });
    renderApp(api);
    const plugins = await screen.findByRole("region", { name: "Plugins" });
    await within(plugins).findByText("Can't review · Docker isn't running");

    // Prompting Time says the plugin changed with no files, as when its start command ends.
    api.listPlugins = vi.fn(async () => [stopped]);
    emit({ kind: "pluginChanged", sequence: "1", instance: "local", plugin: "wooper", files: [] });
    await settle();
    expect(within(plugins).getByText("Stopped")).toBeVisible();
    click(within(plugins).getByRole("button", { name: "Wooper actions" }));
    const items = await screen.findAllByRole("menuitem");
    expect(items.map((item) => item.textContent)).toEqual(["Poll now", "Pause", "Start", "Settings", "Logs"]);
    expect(items.slice(0, 2).map((item) => item.getAttribute("aria-disabled"))).toEqual(["true", "true"]);
    click(screen.getByRole("menuitem", { name: "Start" }));
    await waitFor(() => expect(api.startPlugin).toHaveBeenCalledExactlyOnceWith({ instance: "local", plugin: "wooper" }));
  });
});

describe("menu bar", () => {
  /** Wooper whose row is red, with reviews in each group; its controls succeed, and `choose` makes a choice in the menu bar. */
  function menuBarApi(overrides: Partial<AppApi> = {}) {
    const status = fixtureStatus("Can't review · Docker isn't running", { agent: { words: "Can't review · Docker isn't running", dot: "error" }, items: fixtureWooperItems() });
    const pluginRequest = vi.fn(async (sent: PluginActionRequest) => (sent.action === "status"
      ? actionResult({ stdout: JSON.stringify(status) })
      : actionResult({ stdout: "done\n" })));
    const plugin = fixturePlugin({ actions: [...fixturePlugin().actions,
      { name: "round", title: "Poll now", description: "Runs a round now.", confirm: false },
      { name: "pause", title: "Pause", description: "Pauses the schedule.", confirm: false },
      { name: "resume", title: "Resume", description: "Resumes the schedule.", confirm: false }] });
    let handler: (command: MenuBarCommand) => void = () => {};
    const api = createApi({
      listPlugins: vi.fn(async () => [plugin]),
      pluginRequest,
      listenToMenuBar: vi.fn(async (next: (command: MenuBarCommand) => void) => {
        handler = next;
        return () => {};
      }),
      ...overrides,
    });
    const lastRequest = () => vi.mocked(api.updateMenuBar).mock.lastCall?.[0];
    const choose = (command: MenuBarCommand) => {
      handler(command);
      flush();
    };
    return { api, pluginRequest, lastRequest, choose };
  }

  it("shows each plugin's words and buttons and how many items need you, and runs its choices as the sidebar does", async () => {
    const { api, pluginRequest, lastRequest, choose } = menuBarApi();
    renderApp(api);
    await screen.findByText("Can't review · Docker isn't running");
    await waitFor(() => expect(lastRequest()).toEqual({
      visible: true,
      // One item each in Ready to approve, Needs a look, and Review failed.
      needsYou: 3,
      chats: [{ id: "c1", title: "Auth refactor", state: "queued", section: "running", cloud: false, offline: false }],
      agents: [{
        plugin: "wooper", title: "Wooper", status: "Can't review · Docker isn't running", alert: true,
        controls: [{ action: "pause", label: "Pause", enabled: true }, { action: "poll", label: "Poll now", enabled: true }],
      }],
    }));
    const sent = vi.mocked(api.updateMenuBar).mock.calls.length;

    choose({ kind: "agent", plugin: "wooper", action: "poll" });
    await waitFor(() => expect(pluginRequest).toHaveBeenCalledWith({ instance: "local", plugin: "wooper", action: "round", args: [], confirmedFingerprint: null }));
    // While the round runs, the menu says so, as the row does.
    expect(vi.mocked(api.updateMenuBar).mock.calls.slice(sent).some(([request]) => request.agents[0]?.controls[1]?.label === "Polling…")).toBe(true);

    choose({ kind: "openNeedsYou" });
    expect(document.querySelector("iframe.plugin-frame")).not.toBeNull();
    expect(selectedRow()).toMatch(/^separate cache configuration/);
    expect(rail()).not.toBeNull();
    choose({ kind: "openAgent", plugin: "wooper" });
    expect(screen.getByRole("main", { name: "Plugin" })).toBeInTheDocument();
    // The plugin's name opens its page at its home route, as its row in the sidebar does, and no row stays selected.
    expect(document.querySelector("iframe.plugin-frame")).not.toBeNull();
    expect(selectedRow()).toBeUndefined();
  });

  it("lists the chats as the sidebar does, sends only what changed, and opens a chat chosen there", async () => {
    const waiting = createdConversation({ id: "first", title: "Evaluation rows", provider: "codex", runStatus: "waiting", rollupStatus: "needsAttention", currentRunId: "run-first" });
    const root = createdConversation({ id: "c1", title: "Auth refactor", projectRoot: null, workspaceId: null, currentRunId: "run-1", provider: "codex", runStatus: "queued", rollupStatus: "active" });
    const { api, lastRequest, choose } = menuBarApi({
      listConversations: vi.fn().mockResolvedValue({ items: [root, waiting], nextCursor: null, cloud: "off" as const }),
      loadConversation: vi.fn(async ({ conversationId }) => (conversationId === waiting.id ? waiting : root)),
    });
    const { store } = renderApp(api);
    await waitFor(() => expect(lastRequest()?.chats).toEqual([
      { id: "first", title: "Evaluation rows", state: "waiting for you", section: "needsYou", cloud: false, offline: false },
      { id: "c1", title: "Auth refactor", state: "queued", section: "running", cloud: false, offline: false },
    ]));
    await settle();
    const sent = vi.mocked(api.updateMenuBar).mock.calls.length;

    // Reading a chat again unchanged, or selecting one, changes nothing the menu shows, so nothing goes to it.
    store.refreshConversation("c1");
    await settle();
    choose({ kind: "openChat", id: "first" });
    await waitFor(() => expect(screen.getByRole("heading", { level: 1, name: "Evaluation rows" })).toBeInTheDocument());
    expect(api.updateMenuBar).toHaveBeenCalledTimes(sent);

    // Hiding the chat from Needs you moves it among the others, which the menu gets once.
    fireEvent.click(within(screen.getByRole("tree", { name: "Needs you" })).getByRole("button", { name: "Actions for Evaluation rows" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Hide" }));
    await waitFor(() => expect(lastRequest()?.chats.map(({ id, section }) => [id, section])).toEqual([["c1", "running"], ["first", "recent"]]));
    await settle();
    expect(api.updateMenuBar).toHaveBeenCalledTimes(sent + 1);

    choose({ kind: "openChat", id: "c1" });
    await waitFor(() => expect(screen.getByRole("heading", { level: 1, name: "Auth refactor" })).toBeInTheDocument());
  });

  it("marks the cloud's chats offline in the menu while the list says the cloud is unreachable", async () => {
    const remote = createdConversation({ id: "remote", title: "Deploy", instance: "cloud", projectRoot: null, workspaceId: null });
    const { api, lastRequest } = menuBarApi({
      listConversations: vi.fn().mockResolvedValue({ items: [remote], nextCursor: null, cloud: "unreachable" as const }),
      loadConversation: vi.fn(async () => remote),
    });
    renderApp(api);
    await waitFor(() => expect(lastRequest()?.chats.map(({ id, cloud, offline }) => [id, cloud, offline])).toEqual([["remote", true, true]]));
  });

  it("opens a cloud chat's last copy read-only, grayed in the list, while the cloud is unreachable", async () => {
    const remote = createdConversation({ id: "remote", title: "Deploy", instance: "cloud", projectRoot: null, workspaceId: null,
      capabilities: { canSend: false, canInterrupt: false, canArchive: false, canRoute: false, canRebuildWorktree: false,
        unavailableReason: "The cloud instance is unreachable." } });
    const item: TimelineItem = { id: "event-remote", conversationId: "remote", runId: "run-remote", agentId: "agent-remote",
      sequence: "1", kind: "message", presentation: "normal", role: "assistant", content: "Deployed the invented service",
      contentBytes: "29", truncated: false, provider: "claude", operation: null };
    const api = createApi({
      listConversations: vi.fn().mockResolvedValue({ items: [remote], nextCursor: null, cloud: "unreachable" as const }),
      loadConversation: vi.fn(async () => remote),
      loadTimeline: vi.fn().mockResolvedValue({ items: [item], nextCursor: null, approvals: [], approvalsTruncated: false,
        activeCompaction: null, approvalsNextCursor: null }),
    });
    renderApp(api);
    const row = await screen.findByRole("treeitem", { name: /^Deploy/ });
    expect(row).toHaveClass("work-row-unreachable");
    click(row);
    await screen.findByText("Deployed the invented service");
    const composer = screen.getByRole("region", { name: "Message composer" });
    expect(composer).toHaveTextContent("The cloud instance is unreachable.");
    expect(screen.queryByRole("textbox", { name: "Message" })).toBeNull();
  });

  it("opens the Settings screen from the app menu's Settings… and leaves it for a chat", async () => {
    const { api, choose } = menuBarApi();
    vi.mocked(api.loadExecutionSettings).mockResolvedValue({
      default: null,
      products: [{ section: "prompting-time", title: "Prompting Time", default: null, jobs: [{ key: "chats", label: "Chats", provider: null, editable: false }], settings: [], sharesWith: null }],
      providers: [],
    });
    renderApp(api);
    await screen.findByText("Can't review · Docker isn't running");
    // The store reads them too, with the plugins, for the plugins' cloud marks.
    vi.mocked(api.loadExecutionSettings).mockClear();

    choose({ kind: "openSettings" });
    expect(screen.getByRole("main", { name: "Settings" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 1, name: "Settings" })).toBeInTheDocument();
    expect(await screen.findByRole("combobox", { name: "Chats" })).toBeDisabled();
    expect(api.loadExecutionSettings).toHaveBeenCalledExactlyOnceWith({ instance: "local" });

    click(screen.getByRole("treeitem", { name: /Auth refactor/ }));
    await settle();
    expect(screen.queryByRole("main", { name: "Settings" })).toBeNull();
    expect(screen.getByRole("heading", { level: 1, name: "Auth refactor" })).toBeInTheDocument();
  });

  it("closes the Settings screen with Close or Escape, back to the chat it opened over", async () => {
    const { api, choose } = menuBarApi();
    vi.mocked(api.loadExecutionSettings).mockResolvedValue({ default: null, products: [], providers: [] });
    renderApp(api);
    await screen.findByText("Can't review · Docker isn't running");
    click(screen.getByRole("treeitem", { name: /Auth refactor/ }));
    await settle();

    choose({ kind: "openSettings" });
    expect(screen.getByRole("main", { name: "Settings" })).toBeInTheDocument();
    click(within(screen.getByRole("banner")).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("main", { name: "Settings" })).toBeNull();
    expect(screen.getByRole("heading", { level: 1, name: "Auth refactor" })).toBeInTheDocument();
    expect(within(screen.getByRole("banner")).queryByRole("button", { name: "Close" })).toBeNull();

    choose({ kind: "openSettings" });
    expect(screen.getByRole("main", { name: "Settings" })).toBeInTheDocument();
    fireEvent.keyDown(document.body, { key: "Escape" });
    flush();
    expect(screen.queryByRole("main", { name: "Settings" })).toBeNull();
    expect(screen.getByRole("heading", { level: 1, name: "Auth refactor" })).toBeInTheDocument();
  });

  it("opens and closes the Settings screen from the sidebar's Settings, back to the chat it opened over", async () => {
    const { api } = menuBarApi();
    vi.mocked(api.loadExecutionSettings).mockResolvedValue({ default: null, products: [], providers: [] });
    renderApp(api);
    await screen.findByText("Can't review · Docker isn't running");
    click(screen.getByRole("treeitem", { name: /Auth refactor/ }));
    await settle();
    const settings = within(screen.getByRole("complementary", { name: "All work" })).getByRole("button", { name: "Settings" });
    expect(settings).toHaveAttribute("aria-pressed", "false");

    click(settings);
    expect(screen.getByRole("main", { name: "Settings" })).toBeInTheDocument();
    expect(settings).toHaveAttribute("aria-pressed", "true");
    click(settings);
    expect(screen.queryByRole("main", { name: "Settings" })).toBeNull();
    expect(screen.getByRole("heading", { level: 1, name: "Auth refactor" })).toBeInTheDocument();
    expect(settings).toHaveAttribute("aria-pressed", "false");
  });

  it("closes the Settings screen back to the plugin page it opened over, with the sidebar folded as it was", async () => {
    const { api, choose } = menuBarApi();
    vi.mocked(api.loadExecutionSettings).mockResolvedValue({ default: null, products: [], providers: [] });
    renderApp(api);
    await screen.findByText("Can't review · Docker isn't running");
    choose({ kind: "openAgent", plugin: "wooper" });
    expect(screen.getByRole("main", { name: "Plugin" })).toBeInTheDocument();
    expect(rail()).not.toBeNull();

    choose({ kind: "openSettings" });
    expect(screen.getByRole("main", { name: "Settings" })).toBeInTheDocument();
    expect(rail()).toBeNull();
    fireEvent.keyDown(document.body, { key: "Escape" });
    flush();
    expect(screen.getByRole("main", { name: "Plugin" })).toBeInTheDocument();
    expect(document.querySelector("iframe.plugin-frame")).not.toBeNull();
    expect(rail()).not.toBeNull();
  });

  it("leaves Escape in the Settings screen's search to the search while it has words", async () => {
    const { api, choose } = menuBarApi();
    vi.mocked(api.loadExecutionSettings).mockResolvedValue({ default: null, products: [], providers: [] });
    renderApp(api);
    await screen.findByText("Can't review · Docker isn't running");
    choose({ kind: "openSettings" });
    const search = await screen.findByRole("searchbox", { name: "Search settings" });
    fireEvent.input(search, { target: { value: "chats" } });
    flush();
    fireEvent.keyDown(search, { key: "Escape" });
    flush();
    expect(screen.getByRole("main", { name: "Settings" })).toBeInTheDocument();
    expect(search).toHaveValue("");
    fireEvent.keyDown(search, { key: "Escape" });
    flush();
    expect(screen.queryByRole("main", { name: "Settings" })).toBeNull();
  });

  it("leaves the Settings screen for a chat created while it shows", async () => {
    const { api, choose } = menuBarApi();
    vi.mocked(api.loadExecutionSettings).mockResolvedValue({ default: null, products: [], providers: [] });
    renderApp(api);
    await screen.findByText("Can't review · Docker isn't running");
    choose({ kind: "openSettings" });
    expect(screen.getByRole("main", { name: "Settings" })).toBeInTheDocument();

    click(screen.getByRole("button", { name: "New chat" }));
    const dialog = screen.getByRole("dialog", { name: "New chat" });
    click(within(dialog).getByRole("button", { name: /^No folder/ }));
    await waitFor(() => expect(dialog).not.toBeInTheDocument());

    expect(screen.queryByRole("main", { name: "Settings" })).toBeNull();
    expect(screen.getByRole("main", { name: "Conversation workspace" })).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Message" })).toHaveFocus());
  });

  it("turns the menu bar extra off and on from the palette, and remembers the choice", async () => {
    const { api, lastRequest } = menuBarApi();
    renderApp(api);
    await waitFor(() => expect(lastRequest()?.visible).toBe(true));
    const runCommand = async (label: string) => {
      press("k");
      const input = await screen.findByRole("combobox", { name: "Search conversations, work, and commands" });
      fireEvent.input(input, { target: { value: label } });
      flush();
      fireEvent.keyDown(input, { key: "Enter" });
      flush();
    };
    await runCommand("Hide Prompting Time from the menu bar");
    await waitFor(() => expect(lastRequest()?.visible).toBe(false));
    expect(window.localStorage.getItem("prompting-time.menu-bar")).toBe("off");
    await runCommand("Show Prompting Time in the menu bar");
    await waitFor(() => expect(lastRequest()?.visible).toBe(true));
    expect(window.localStorage.getItem("prompting-time.menu-bar")).toBe("on");
  });

  it("shows the menu bar extra only once the window hears its choices", async () => {
    const { api, lastRequest } = menuBarApi();
    let listening: (() => void) | null = null;
    const listen = api.listenToMenuBar;
    api.listenToMenuBar = vi.fn((next: (command: MenuBarCommand) => void) => new Promise<() => void>((resolve) => {
      listening = () => void listen(next).then(resolve);
    }));
    renderApp(api);
    await screen.findByText("Can't review · Docker isn't running");
    await settle();
    expect(api.updateMenuBar).not.toHaveBeenCalled();
    listening!();
    await waitFor(() => expect(lastRequest()).toMatchObject({ visible: true, needsYou: 3 }));
  });
});

describe("status format 2", () => {
  const fingerprint = "d".repeat(64);
  const failedTitle = "Review this stack of PRs · acme/widgets#60";
  /**
   * The invented format-2 plugin: Rerun succeeds, and Delete previews, then deletes with the
   * fingerprint, but refuses at its preview to delete run-gone. `status` answers its status action;
   * `overrides` replace other bridge calls; `deleting`, when set, answers a confirmed delete instead.
   */
  let deleting: ((sent: PluginActionRequest, onProgress?: (step: string) => void) => Promise<ReturnType<typeof actionResult>>) | null = null;
  afterEach(() => {
    deleting = null;
  });
  function v2Api(status: () => ReturnType<typeof actionResult> = () => actionResult({ stdout: JSON.stringify(fixtureV2Status()) }), overrides: Partial<AppApi> = {}) {
    const pluginRequest = vi.fn(async (sent: PluginActionRequest, onProgress?: (step: string) => void) => {
      if (sent.action === "status") return status();
      if (sent.action === "delete") {
        if (sent.args.includes("run-gone")) return actionResult({ exitCode: 10, stderr: "fixture-runs: no run run-gone\n" });
        if (sent.confirmedFingerprint !== null && deleting) return deleting(sent, onProgress);
        return sent.confirmedFingerprint === null
          ? actionResult({ stdout: `printed the request; nothing deleted\nfingerprint: ${fingerprint}\n`, fingerprint, preview: "delete run-74c91b1d" })
          : actionResult({ stdout: "deleted\n" });
      }
      return actionResult({ stdout: "queued again\n" });
    });
    let handler: (command: MenuBarCommand) => void = () => {};
    let appEvents: ((event: AppEvent) => void) | null = null;
    const api = createApi({
      listPlugins: vi.fn(async () => [fixtureV2Plugin()]),
      pluginRequest,
      listenToMenuBar: vi.fn(async (next: (command: MenuBarCommand) => void) => {
        handler = next;
        return () => {};
      }),
      listenToAppEvents: vi.fn(async (listener: (event: AppEvent) => void) => {
        appEvents = listener;
        return () => {};
      }),
      ...overrides,
    });
    const choose = (command: MenuBarCommand) => {
      handler(command);
      flush();
    };
    return { api, pluginRequest, choose, emit: (event: AppEvent) => appEvents?.(event), lastRequest: () => vi.mocked(api.updateMenuBar).mock.lastCall?.[0] };
  }
  const selected = selectedRow;
  /** The plugin's page frame, with a spy on what Prompting Time posts to it. */
  function pageFrame() {
    const element = document.querySelector<HTMLIFrameElement>("iframe.plugin-frame");
    if (!element?.contentWindow) throw new Error("no plugin frame");
    return { element, window: element.contentWindow, posted: vi.spyOn(element.contentWindow, "postMessage") };
  }
  async function fromPage(source: Window, data: unknown) {
    window.dispatchEvent(new MessageEvent("message", { data, source }));
    await settle();
    await settle();
  }

  it("keeps its blockers and Needs you items under any status filter, which narrows only the chats", async () => {
    const { api } = v2Api();
    const { store } = renderApp(api);
    await screen.findByRole("treeitem", { name: /^Codex is signed out/ });
    store.setStatusFilter("completed");
    flush();
    const needsYou = screen.getByRole("tree", { name: "Needs you" });
    expect(within(needsYou).getByRole("treeitem", { name: /^Codex is signed out/ })).toBeVisible();
    expect(within(needsYou).getByRole("treeitem", { name: /^Review this stack of PRs/ })).toBeVisible();
  });

  it("steps through its blockers and Needs you items with Command-J, and counts the items in the menu bar", async () => {
    const { api, choose, lastRequest } = v2Api();
    renderApp(api);
    await screen.findByRole("treeitem", { name: /^Codex is signed out/ });
    await waitFor(() => expect(lastRequest()).toMatchObject({
      needsYou: 2,
      agents: [{ plugin: "fixture-runs", status: "Idle · last run 2 min ago", alert: true }],
    }));

    press("j");
    expect(selected()).toMatch(/^Codex is signed out/);
    expect(screen.getByRole("main", { name: "Plugin" })).toBeInTheDocument();
    expect(screen.getByLabelText("Fixture runs's page")).toHaveAttribute("src", "pt-plugin://fixture-runs/index.html");
    press("j");
    expect(selected()).toMatch(new RegExp(`^${failedTitle.replaceAll(".", "\\.")}`));
    press("j");
    expect(selected()).toMatch(/^Tighten upload retries/);
    press("j");
    expect(selected()).toMatch(/^Codex is signed out/);

    // The menu bar's count opens the first item, not a blocker.
    choose({ kind: "openNeedsYou" });
    expect(selected()).toMatch(new RegExp(`^${failedTitle.replaceAll(".", "\\.")}`));
  });

  it("hides a Needs you item until it changes, skipping it with Command-J and in the menu bar's count", async () => {
    const status = fixtureV2Status();
    const { api, emit, lastRequest } = v2Api(() => actionResult({ stdout: JSON.stringify(status) }));
    renderApp(api);
    fireEvent.click(await screen.findByRole("button", { name: `Actions for ${failedTitle}` }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Hide" }));
    await waitFor(() => expect(document.querySelector(".app-notice")).toHaveTextContent(`Hidden ${failedTitle}`));
    flush();
    expect(screen.queryByRole("treeitem", { name: new RegExp(`^${failedTitle.replaceAll(".", "\\.")}`) })).not.toBeInTheDocument();
    await waitFor(() => expect(lastRequest()).toMatchObject({ needsYou: 1 }));
    press("j");
    expect(selected()).toMatch(/^Codex is signed out/);
    press("j");
    expect(selected()).toMatch(/^Tighten upload retries/);
    press("j");
    expect(selected()).toMatch(/^Codex is signed out/);

    // The plugin updates the run, so it needs a new look.
    status.items = status.items.map((item) => (item.id === "run-74c91b1d" ? { ...item, updated_at: "2026-11-27T09:00:00Z" } : item));
    emit({ kind: "pluginChanged", sequence: "1", instance: "local", plugin: "fixture-runs", files: ["runs/run-74c91b1d/run.json"] });
    await settle();
    await settle();
    click(rail()!);
    await screen.findByRole("treeitem", { name: new RegExp(`^${failedTitle.replaceAll(".", "\\.")}`) });
    await waitFor(() => expect(JSON.parse(window.localStorage.getItem("prompting-time.needs-you-hidden")!)).toEqual([]));
    await waitFor(() => expect(lastRequest()).toMatchObject({ needsYou: 2 }));
  });

  it("keeps a hidden Needs you item hidden while the plugin's status can't be read", async () => {
    let readable = true;
    const { api, emit } = v2Api(() => (readable
      ? actionResult({ stdout: JSON.stringify(fixtureV2Status()) })
      : actionResult({ exitCode: 1, stderr: "fixture-runs: status busy\n" })));
    renderApp(api);
    fireEvent.click(await screen.findByRole("button", { name: `Actions for ${failedTitle}` }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Hide" }));
    await waitFor(() => expect(document.querySelector(".app-notice")).toHaveTextContent(`Hidden ${failedTitle}`));
    const hiddenEntries = () => JSON.parse(window.localStorage.getItem("prompting-time.needs-you-hidden")!) as unknown[];
    expect(hiddenEntries()).toHaveLength(1);

    readable = false;
    emit({ kind: "pluginChanged", sequence: "1", instance: "local", plugin: "fixture-runs", files: ["runs/run-74c91b1d/run.json"] });
    await settle();
    await settle();
    readable = true;
    emit({ kind: "pluginChanged", sequence: "2", instance: "local", plugin: "fixture-runs", files: ["runs/run-74c91b1d/run.json"] });
    await screen.findByRole("treeitem", { name: /^Codex is signed out/ });
    await settle();
    expect(hiddenEntries()).toHaveLength(1);
    expect(screen.queryByRole("treeitem", { name: new RegExp(`^${failedTitle.replaceAll(".", "\\.")}`) })).not.toBeInTheDocument();
  });

  it("filters Needs you to the chats or one plugin, remembered on this device, with Command-J and search keeping to the filter", async () => {
    const chat = createdConversation({ id: "first", title: "Evaluation rows", provider: "codex", runStatus: "waiting", rollupStatus: "needsAttention", currentRunId: "run-first" });
    const conversations = { listConversations: vi.fn().mockResolvedValue({ items: [chat], nextCursor: null, cloud: "off" as const }) };
    const { api } = v2Api(undefined, conversations);
    const { store, unmount } = renderApp(api);
    await screen.findByRole("treeitem", { name: /^Codex is signed out/ });
    const filters = () => screen.getByRole("group", { name: "Show in Needs you" });
    expect(within(filters()).getAllByRole("button").map((chip) => chip.textContent)).toEqual(["All 4", "Chats 1", "Fixture runs 3"]);

    click(within(filters()).getByRole("button", { name: "Chats 1" }));
    expect(window.localStorage.getItem("prompting-time.needs-you-filter")).toBe("chats");
    expect(within(screen.getByRole("tree", { name: "Needs you" })).getAllByRole("treeitem").map((row) => row.getAttribute("aria-label"))).toEqual(["Evaluation rows, Codex, waiting for you"]);
    press("j");
    await waitFor(() => expect(store.getSnapshot().selectedConversationId).toBe("first"));
    press("j");
    await settle();
    expect(screen.queryByRole("main", { name: "Plugin" })).not.toBeInTheDocument();

    // Search finds only what the filter lists: under Chats, no run.
    const search = screen.getByRole("searchbox", { name: "Search work and chats" });
    fireEvent.input(search, { target: { value: "retries" } });
    flush();
    expect(screen.getByRole("region", { name: "Search results" })).toHaveTextContent("Nothing matches in Chats · Esc clears");
    fireEvent.keyDown(search, { key: "Enter" });
    flush();
    expect(screen.queryByRole("main", { name: "Plugin" })).not.toBeInTheDocument();
    fireEvent.keyDown(search, { key: "Escape" });
    flush();

    unmount();
    renderApp(v2Api(undefined, conversations).api);
    await screen.findByRole("treeitem", { name: /^Evaluation rows/ });
    expect(within(filters()).getByRole("button", { name: "Chats 1" })).toHaveAttribute("aria-pressed", "true");
    click(within(filters()).getByRole("button", { name: "Fixture runs 3" }));
    // The chat the filter leaves out is with its folder's chats.
    expect(within(screen.getByRole("tree", { name: "Chats · synthetic-project" })).getByRole("treeitem", { name: /^Evaluation rows/ })).toBeInTheDocument();
    press("j");
    expect(selected()).toMatch(/^Codex is signed out/);
  });

  it("runs a row's action with --item and the item's id, and one marked confirm only after the confirmation", async () => {
    const { api, pluginRequest } = v2Api();
    renderApp(api);
    fireEvent.click(await screen.findByRole("button", { name: `Actions for ${failedTitle}` }));
    const beforeRerun = pluginReads(api, "fixture-runs");
    fireEvent.click(await screen.findByRole("menuitem", { name: "Rerun" }));
    await waitFor(() => expect(pluginRequest).toHaveBeenCalledWith({ instance: "local", plugin: "fixture-runs", action: "rerun", args: ["--item", "run-74c91b1d"], confirmedFingerprint: null }));
    await waitFor(() => expect(document.querySelector(".app-notice")).toHaveTextContent(`Rerun · ${failedTitle}`));
    await readOnlyStatusOf(api, "fixture-runs", beforeRerun);

    fireEvent.click(screen.getByRole("button", { name: `Actions for ${failedTitle}` }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete run" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Delete run" });
    expect(await within(dialog).findByLabelText("What it will send")).toHaveTextContent("delete run-74c91b1d");
    expect(pluginRequest).toHaveBeenCalledWith({ instance: "local", plugin: "fixture-runs", action: "delete", args: ["--item", "run-74c91b1d"], confirmedFingerprint: null });
    expect(pluginRequest).not.toHaveBeenCalledWith(expect.objectContaining({ action: "delete", confirmedFingerprint: fingerprint }));

    const confirm = within(dialog).getByRole("button", { name: "Delete run" });
    await waitFor(() => expect(confirm).toBeEnabled());
    const beforeDelete = pluginReads(api, "fixture-runs");
    fireEvent.click(confirm);
    await waitFor(() => expect(pluginRequest).toHaveBeenCalledWith({ instance: "local", plugin: "fixture-runs", action: "delete", args: ["--item", "run-74c91b1d"], confirmedFingerprint: fingerprint }, expect.any(Function)));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    await readOnlyStatusOf(api, "fixture-runs", beforeDelete);
  });

  it("closes a row action's confirmation as the user confirms, shows its steps in a notice, refuses it again while it runs, and names a failure in a notice", async () => {
    let finish!: (result: ReturnType<typeof actionResult>) => void;
    let report: (step: string) => void = () => {};
    deleting = (_sent, onProgress) => new Promise((resolve) => {
      report = onProgress ?? report;
      finish = resolve;
    });
    const { api, pluginRequest } = v2Api();
    renderApp(api);
    const deleteFromMenu = async () => {
      fireEvent.click(await screen.findByRole("button", { name: `Actions for ${failedTitle}` }));
      fireEvent.click(await screen.findByRole("menuitem", { name: "Delete run" }));
    };
    await deleteFromMenu();
    const dialog = await screen.findByRole("alertdialog", { name: "Delete run" });
    const confirm = within(dialog).getByRole("button", { name: "Delete run" });
    await waitFor(() => expect(confirm).toBeEnabled());
    fireEvent.click(confirm);
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(pluginRequest).toHaveBeenCalledWith({ instance: "local", plugin: "fixture-runs", action: "delete", args: ["--item", "run-74c91b1d"], confirmedFingerprint: fingerprint }, expect.any(Function));
    expect(document.querySelector(".command-center")).not.toHaveAttribute("inert");

    // The notice, not the closed confirmation, shows the step the run last reported, and stays up while it runs.
    const shown = () => document.querySelector(".app-notice");
    await waitFor(() => expect(shown()).toHaveTextContent("Fixture runs · Delete run: Sending…"));
    expect(shown()).toHaveAttribute("role", "status");
    report("Deleting run-74c91b1d's records");
    await waitFor(() => expect(shown()).toHaveTextContent("Fixture runs · Delete run: Deleting run-74c91b1d's records…"));

    // While it runs, the row menu's Delete run is refused and previews nothing.
    const previews = () => pluginRequest.mock.calls.filter(([sent]) => sent.action === "delete" && sent.confirmedFingerprint === null).length;
    expect(previews()).toBe(1);
    await deleteFromMenu();
    await waitFor(() => expect(document.querySelector(".app-notice")).toHaveTextContent("Nothing ran: Fixture runs · Delete run is still running from your last confirmation."));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(previews()).toBe(1);

    finish(actionResult({ exitCode: 12, stderr: "fixture-runs: run-74c91b1d is still running\n" }));
    await waitFor(() => expect(document.querySelector(".app-notice")).toHaveTextContent("Fixture runs · Delete run failed: fixture-runs: run-74c91b1d is still running"));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  it("keeps a confirmed row action's step in a notice past the notice's time while it runs, and takes it down when it ran", async () => {
    let finish!: (result: ReturnType<typeof actionResult>) => void;
    let report: (step: string) => void = () => {};
    deleting = (_sent, onProgress) => new Promise((resolve) => {
      report = onProgress ?? report;
      finish = resolve;
    });
    const { api } = v2Api();
    renderApp(api);
    fireEvent.click(await screen.findByRole("button", { name: `Actions for ${failedTitle}` }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete run" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Delete run" });
    const confirm = within(dialog).getByRole("button", { name: "Delete run" });
    await waitFor(() => expect(confirm).toBeEnabled());
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      fireEvent.click(confirm);
      await vi.waitFor(() => expect(document.querySelector(".app-notice")).toHaveTextContent("Fixture runs · Delete run: Sending…"));
      report("Deleting run-74c91b1d's records.");
      await vi.waitFor(() => expect(document.querySelector(".app-notice")).toHaveTextContent("Fixture runs · Delete run: Deleting run-74c91b1d's records…"));
      await vi.advanceTimersByTimeAsync(60_000);
      expect(document.querySelector(".app-notice")).toHaveTextContent("Fixture runs · Delete run: Deleting run-74c91b1d's records…");
    } finally {
      vi.useRealTimers();
    }
    finish(actionResult({ stdout: "deleted\n" }));
    await waitFor(() => expect(document.querySelector(".app-notice")).not.toBeInTheDocument());
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  describe("bulk actions", () => {
    const second = { ...fixtureV2Status().items[0]!, id: "run-second", title: "Score last week's sessions", route: "/runs/run-second" };
    const status = () => actionResult({ stdout: JSON.stringify(fixtureV2Status({ items: [...fixtureV2Status().items, second] })) });
    const bar = () => screen.getByRole("group", { name: "Checked in Needs you" });
    const buttons = () => within(bar()).getAllByRole("button").map((button) => button.textContent || button.getAttribute("aria-label"));
    const check = (title: string, init: MouseEventInit = {}) => {
      fireEvent.click(screen.getByRole("checkbox", { name: `Select ${title}` }), init);
      flush();
    };
    const notice = () => document.querySelector(".app-notice");

    it("offers Hide for any checked entries and the row actions all checked items of one plugin share", async () => {
      const { api } = v2Api(status);
      renderApp(api);
      await screen.findByRole("treeitem", { name: /^Score last week's sessions/ });
      expect(screen.queryByRole("group", { name: "Checked in Needs you" })).not.toBeInTheDocument();
      check(failedTitle);
      expect(within(bar()).getByRole("status")).toHaveTextContent("1 selected");
      expect(buttons()).toEqual(["Hide", "Rerun", "Delete run", "Clear selection"]);
      // Tighten upload retries offers only Delete run.
      check("Tighten upload retries");
      expect(within(bar()).getByRole("status")).toHaveTextContent("2 selected");
      expect(buttons()).toEqual(["Hide", "Delete run", "Clear selection"]);
      // A blocker runs its action with no item, so with one checked only Hide applies.
      check("Codex is signed out");
      expect(buttons()).toEqual(["Hide", "Clear selection"]);
      expect(await axeViolations()).toEqual([]);
      fireEvent.keyDown(within(bar()).getByRole("button", { name: "Hide" }), { key: "Escape" });
      flush();
      expect(screen.queryByRole("group", { name: "Checked in Needs you" })).not.toBeInTheDocument();
    });

    it("hides every checked entry with one Undo", async () => {
      const { api } = v2Api(status);
      renderApp(api);
      await screen.findByRole("treeitem", { name: /^Score last week's sessions/ });
      check("Codex is signed out");
      check("Tighten upload retries", { shiftKey: true });
      click(within(bar()).getByRole("button", { name: "Hide" }));
      await waitFor(() => expect(notice()).toHaveTextContent("Hid 4"));
      expect(screen.queryByRole("group", { name: "Checked in Needs you" })).not.toBeInTheDocument();
      expect(screen.queryByRole("tree", { name: "Needs you" })).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Hidden · 4" })).toBeInTheDocument();
      click(within(notice() as HTMLElement).getByRole("button", { name: "Undo" }));
      expect(within(screen.getByRole("tree", { name: "Needs you" })).getAllByRole("treeitem")).toHaveLength(4);
    });

    it("runs an action once per checked item and says how many it ran and failed on", async () => {
      const { api, pluginRequest } = v2Api(status);
      const rerun = vi.fn(async (sent: PluginActionRequest) => (sent.args.includes("run-second")
        ? actionResult({ exitCode: 3, stderr: "fixture-runs: Codex is signed out\n" })
        : actionResult({ stdout: "queued again\n" })));
      pluginRequest.mockImplementation(async (sent) => (sent.action === "rerun" ? rerun(sent) : status()));
      renderApp(api);
      await screen.findByRole("treeitem", { name: /^Score last week's sessions/ });
      check(failedTitle);
      check("Score last week's sessions");
      const before = pluginReads(api, "fixture-runs");
      click(within(bar()).getByRole("button", { name: "Rerun" }));
      await waitFor(() => expect(notice()).toHaveTextContent("Rerun ran on 1, failed on 1: fixture-runs: Codex is signed out"));
      await readOnlyStatusOf(api, "fixture-runs", before);
      expect(notice()).toHaveAttribute("role", "alert");
      expect(rerun.mock.calls.map(([sent]) => sent.args)).toEqual([["--item", "run-74c91b1d"], ["--item", "run-second"]]);
      expect(screen.queryByRole("group", { name: "Checked in Needs you" })).not.toBeInTheDocument();
    });

    it("confirms a confirm action once for all checked items, then runs each with its own fingerprint", async () => {
      const { api, pluginRequest } = v2Api(status);
      renderApp(api);
      await screen.findByRole("treeitem", { name: /^Score last week's sessions/ });
      check(failedTitle);
      check("Score last week's sessions");
      check("Tighten upload retries");
      click(within(bar()).getByRole("button", { name: "Delete run" }));
      const dialog = await screen.findByRole("alertdialog", { name: "Delete run" });
      const shown = await within(dialog).findByRole("list", { name: "What it will send" });
      expect(within(shown).getAllByRole("listitem").map((item) => item.querySelector(".bulk-confirm-title")?.textContent)).toEqual([failedTitle, "Score last week's sessions", "Tighten upload retries"]);
      expect(dialog).toHaveTextContent("3 items: Fixture runs will send exactly this for 3 items.");
      expect(within(bar()).getByRole("status")).toHaveTextContent("Delete run · confirming 3");
      const confirm = within(dialog).getByRole("button", { name: "Delete run" });
      await waitFor(() => expect(confirm).toBeEnabled());
      fireEvent.click(confirm);
      await waitFor(() => expect(notice()).toHaveTextContent("Delete run ran on 3"));
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
      const deletes = pluginRequest.mock.calls.map(([sent]) => sent).filter((sent) => sent.action === "delete");
      expect(deletes.map((sent) => [sent.args[1], sent.confirmedFingerprint !== null])).toEqual([
        ["run-74c91b1d", false], ["run-second", false], ["run-review-2", false], ["run-74c91b1d", true], ["run-second", true], ["run-review-2", true],
      ]);
    });

    it("keeps the bulk confirmation as it is while the plugin briefly leaves the list", async () => {
      const { api, pluginRequest, emit } = v2Api(status);
      renderApp(api);
      await screen.findByRole("treeitem", { name: /^Score last week's sessions/ });
      check(failedTitle);
      check("Tighten upload retries");
      click(within(bar()).getByRole("button", { name: "Delete run" }));
      const dialog = await screen.findByRole("alertdialog", { name: "Delete run" });
      await within(dialog).findByRole("list", { name: "What it will send" });
      const previews = () => pluginRequest.mock.calls.filter(([sent]) => sent.action === "delete" && sent.confirmedFingerprint === null).length;
      expect(previews()).toBe(2);

      // A reinstall: the list is read between the old copy's removal and the new one's arrival.
      api.listPlugins = vi.fn(async () => []);
      emit({ kind: "pluginChanged", sequence: "1", instance: "local", plugin: "fixture-runs", files: null });
      await waitFor(() => expect(api.listPlugins).toHaveBeenCalled());
      await settle();
      api.listPlugins = vi.fn(async () => [fixtureV2Plugin()]);
      emit({ kind: "pluginChanged", sequence: "2", instance: "local", plugin: "fixture-runs", files: null });
      await waitFor(() => expect(api.listPlugins).toHaveBeenCalled());
      await settle();

      expect(screen.getByRole("alertdialog", { name: "Delete run" })).toBe(dialog);
      expect(previews()).toBe(2);
      const confirm = within(dialog).getByRole("button", { name: "Delete run" });
      await waitFor(() => expect(confirm).toBeEnabled());
      fireEvent.click(confirm);
      await waitFor(() => expect(notice()).toHaveTextContent("Delete run ran on 2"));
    });

    it("runs nothing when the user cancels the bulk confirmation", async () => {
      const { api, pluginRequest } = v2Api(status);
      renderApp(api);
      await screen.findByRole("treeitem", { name: /^Score last week's sessions/ });
      check(failedTitle);
      check("Tighten upload retries");
      click(within(bar()).getByRole("button", { name: "Delete run" }));
      const dialog = await screen.findByRole("alertdialog", { name: "Delete run" });
      await within(dialog).findByRole("list", { name: "What it will send" });
      fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
      await waitFor(() => expect(notice()).toHaveTextContent("Delete run cancelled 2"));
      expect(pluginRequest).not.toHaveBeenCalledWith(expect.objectContaining({ action: "delete", confirmedFingerprint: expect.any(String) }));
    });
  });

  it("opens a clicked row in the plugin's sandboxed page at its route, and sends Command-J's next row to the same page", async () => {
    const { api } = v2Api();
    renderApp(api);
    fireEvent.click(await screen.findByRole("treeitem", { name: new RegExp(`^${failedTitle.replaceAll(".", "\\.")}`) }));
    await settle();
    const page = pageFrame();
    expect(page.element).toHaveAttribute("sandbox", "allow-scripts allow-forms");
    expect(page.element).toHaveAttribute("src", "pt-plugin://fixture-runs/index.html");
    expect(selected()).toMatch(new RegExp(`^${failedTitle.replaceAll(".", "\\.")}`));
    // Nothing goes to the page before it says it is ready, nor for a message from another window.
    expect(page.posted).not.toHaveBeenCalled();
    await fromPage(window, { version: 2, type: "ready" });
    expect(page.posted).not.toHaveBeenCalled();
    await fromPage(page.window, { version: 2, type: "ready" });
    expect(page.posted.mock.calls).toEqual([
      [{ version: 2, type: "theme", mode: "light" }, "*"],
      [{ version: 2, type: "open", route: "/runs/run-74c91b1d" }, "*"],
    ]);

    press("j");
    await settle();
    expect(selected()).toMatch(/^Tighten upload retries/);
    expect(document.querySelector("iframe.plugin-frame")).toBe(page.element);
    expect(page.posted).toHaveBeenLastCalledWith({ version: 2, type: "open", route: "/runs/run-review-2" }, "*");

    // Opening the same row again shows it again, after the page may have moved on.
    click(rail()!);
    fireEvent.click(screen.getByRole("treeitem", { name: /^Tighten upload retries/ }));
    await settle();
    expect(page.posted).toHaveBeenCalledTimes(4);
    expect(page.posted).toHaveBeenLastCalledWith({ version: 2, type: "open", route: "/runs/run-review-2" }, "*");
  });

  describe("when the open item leaves Needs you", () => {
    const [failed, review, running] = fixtureV2Status().items as Array<Record<string, unknown>>;
    type State = { items: unknown[]; blockers?: unknown[]; broken?: boolean };
    /** v2Api whose status prints the state's items and blockers, or fails while it is broken. */
    function changingApi(state: State, overrides: Partial<AppApi> = {}) {
      return v2Api(() => (state.broken
        ? actionResult({ exitCode: 1, stderr: "status file is being written" })
        : actionResult({ stdout: JSON.stringify(fixtureV2Status({ items: state.items, ...(state.blockers ? { blockers: state.blockers } : {}) })) })), overrides);
    }
    /** The routes Prompting Time has opened in the page, in order. */
    const opened = (page: ReturnType<typeof pageFrame>) => page.posted.mock.calls.flatMap(([message]) => {
      const sent = message as { type: string; route?: string };
      return sent.type === "open" ? [sent.route] : [];
    });
    async function openPage(name: RegExp) {
      fireEvent.click(await screen.findByRole("treeitem", { name }));
      await settle();
      const page = pageFrame();
      await fromPage(page.window, { version: 2, type: "ready" });
      return page;
    }
    const changed = async (emit: (event: AppEvent) => void, sequence: string) => {
      emit({ kind: "pluginChanged", sequence, instance: "local", plugin: "fixture-runs", files: ["runs/run.json"] });
      await settle();
      await settle();
    };

    it("opens the next Needs you item in the same page, in Command-J's order", async () => {
      const state = { items: [failed, review, running] };
      const { api, emit } = changingApi(state);
      renderApp(api);
      const page = await openPage(/^Review this stack of PRs/);
      expect(page.posted).toHaveBeenLastCalledWith({ version: 2, type: "open", route: "/runs/run-74c91b1d" }, "*");

      // The plugin moves the failed run to Done, as after the user reran it from its page.
      state.items = [{ ...failed, group: "done" }, review, running];
      await changed(emit, "1");
      await waitFor(() => expect(selected()).toMatch(/^Tighten upload retries/));
      expect(document.querySelector("iframe.plugin-frame")).toBe(page.element);
      expect(page.posted).toHaveBeenLastCalledWith({ version: 2, type: "open", route: "/runs/run-review-2" }, "*");

      // The plugin drops the last item; next after it, wrapping around, is the blocker.
      state.items = [{ ...failed, group: "done" }, running];
      await changed(emit, "2");
      await waitFor(() => expect(selected()).toMatch(/^Codex is signed out/));
      expect(page.posted).toHaveBeenLastCalledWith({ version: 2, type: "open", route: "/providers" }, "*");
    });

    it("opens the next Needs you item when the user hides the one the page shows", async () => {
      const { api } = changingApi({ items: [failed, review, running] });
      renderApp(api);
      const page = await openPage(/^Review this stack of PRs/);
      click(rail()!);
      fireEvent.click(screen.getByRole("button", { name: `Actions for ${String(failed!.title)}` }));
      fireEvent.click(await screen.findByRole("menuitem", { name: "Hide" }));
      await waitFor(() => expect(selected()).toMatch(/^Tighten upload retries/));
      expect(page.posted).toHaveBeenLastCalledWith({ version: 2, type: "open", route: "/runs/run-review-2" }, "*");
    });

    it("stays for an item opened from another group, and when nothing is left in Needs you", async () => {
      const state: State = { items: [failed, review, running] };
      const { api, emit } = changingApi(state);
      renderApp(api);
      // Running lives in the plugin's page, so the palette's Work group opens it.
      await screen.findByRole("treeitem", { name: /^Tighten upload retries/ });
      press("k");
      const input = await screen.findByRole("combobox", { name: "Search conversations, work, and commands" });
      fireEvent.input(input, { target: { value: "Score yesterday's sessions" } });
      flush();
      fireEvent.keyDown(input, { key: "Enter" });
      flush();
      await settle();
      const page = pageFrame();
      await fromPage(page.window, { version: 2, type: "ready" });
      state.items = [failed, review, { ...running, group: "done" }];
      await changed(emit, "1");
      expect(opened(page)).toEqual(["/runs/run-running-3"]);

      click(rail()!);
      fireEvent.click(screen.getByRole("treeitem", { name: /^Tighten upload retries/ }));
      await settle();
      state.blockers = [];
      state.items = [];
      await changed(emit, "2");
      await waitFor(() => expect(document.querySelector('.all-work [role=treeitem][aria-label^="Tighten upload retries"]')).toBeNull());
      expect(document.querySelector("iframe.plugin-frame")).toBe(page.element);
      expect(opened(page)).toEqual(["/runs/run-running-3", "/runs/run-review-2"]);
    });

    it("stays while the plugin's status can't be read, though a chat waits on you", async () => {
      const state: State = { items: [failed, review, running] };
      const chat = createdConversation({ id: "first", title: "Evaluation rows", provider: "codex", runStatus: "waiting", rollupStatus: "needsAttention", currentRunId: "run-first" });
      const { api, emit } = changingApi(state, { listConversations: vi.fn().mockResolvedValue({ items: [chat], nextCursor: null, cloud: "off" as const }) });
      renderApp(api);
      const page = await openPage(/^Tighten upload retries/);
      state.broken = true;
      await changed(emit, "1");
      await waitFor(() => expect(document.querySelectorAll(".all-work [role=treeitem]")).toHaveLength(1));
      expect(selectedRow()).toBeUndefined();
      expect(document.querySelector("iframe.plugin-frame")).toBe(page.element);
      expect(opened(page)).toEqual(["/runs/run-review-2"]);
    });
  });

  it("tells the page whether the window is light or dark once it is ready, and again when that changes", async () => {
    const { api } = v2Api();
    renderApp(api);
    fireEvent.click(await screen.findByRole("treeitem", { name: /^Codex is signed out/ }));
    await settle();
    const page = pageFrame();
    await fromPage(page.window, { version: 2, type: "ready" });
    expect(page.posted.mock.calls[0]).toEqual([{ version: 2, type: "theme", mode: "light" }, "*"]);
    press("L", { shiftKey: true });
    await settle();
    expect(page.posted).toHaveBeenLastCalledWith({ version: 2, type: "theme", mode: "dark" }, "*");
  });

  it("runs the page's calls to declared actions only, a confirm action only after the confirmation, and tells the page what changed", async () => {
    const { api, pluginRequest, emit } = v2Api();
    renderApp(api);
    fireEvent.click(await screen.findByRole("treeitem", { name: /^Codex is signed out/ }));
    await settle();
    const page = pageFrame();
    await fromPage(page.window, { version: 2, type: "ready" });
    expect(page.posted).toHaveBeenLastCalledWith({ version: 2, type: "open", route: "/providers" }, "*");

    await fromPage(page.window, { version: 2, type: "call", id: 1, action: "status", args: [] });
    expect(page.posted).toHaveBeenLastCalledWith({ version: 2, type: "result", reply_to: 1, json: fixtureV2Status() }, "*");

    await fromPage(page.window, { version: 2, type: "call", id: 2, action: "rm-everything", args: [] });
    expect(page.posted).toHaveBeenLastCalledWith({ version: 2, type: "error", reply_to: 2, message: "Fixture runs declares no rm-everything action." }, "*");
    expect(pluginRequest).not.toHaveBeenCalledWith(expect.objectContaining({ action: "rm-everything" }));

    await fromPage(page.window, { version: 2, type: "call", id: 3, action: "delete", args: ["--item", "run-74c91b1d"] });
    const dialog = await screen.findByRole("alertdialog", { name: "Delete run" });
    expect(await within(dialog).findByLabelText("What it will send")).toHaveTextContent("delete run-74c91b1d");
    expect(pluginRequest).toHaveBeenCalledWith({ instance: "local", plugin: "fixture-runs", action: "delete", args: ["--item", "run-74c91b1d"], confirmedFingerprint: null });
    expect(pluginRequest).not.toHaveBeenCalledWith(expect.objectContaining({ action: "delete", confirmedFingerprint: fingerprint }));
    expect(page.posted).not.toHaveBeenCalledWith(expect.objectContaining({ reply_to: 3 }), "*");
    const confirm = within(dialog).getByRole("button", { name: "Delete run" });
    await waitFor(() => expect(confirm).toBeEnabled());
    fireEvent.click(confirm);
    await settle();
    await settle();
    expect(pluginRequest).toHaveBeenCalledWith({ instance: "local", plugin: "fixture-runs", action: "delete", args: ["--item", "run-74c91b1d"], confirmedFingerprint: fingerprint }, expect.any(Function));
    expect(page.posted).toHaveBeenLastCalledWith({ version: 2, type: "result", reply_to: 3, json: "deleted\n" }, "*");

    // Cancelling runs nothing for real and tells the page.
    await fromPage(page.window, { version: 2, type: "call", id: 4, action: "delete", args: ["--item", "run-review-2"] });
    fireEvent.click(within(await screen.findByRole("alertdialog", { name: "Delete run" })).getByRole("button", { name: "Cancel" }));
    await settle();
    expect(page.posted).toHaveBeenLastCalledWith({ version: 2, type: "error", reply_to: 4, message: "Nothing ran: the confirmation was cancelled.", stage: "cancelled" }, "*");
    expect(pluginRequest).not.toHaveBeenCalledWith(expect.objectContaining({ args: ["--item", "run-review-2"], confirmedFingerprint: fingerprint }));

    // A refusal at the preview shows in the confirmation, then tells the page its exit code and stderr.
    await fromPage(page.window, { version: 2, type: "call", id: 5, action: "delete", args: ["--item", "run-gone"] });
    const refused = await screen.findByRole("alertdialog", { name: "Delete run" });
    expect(await within(refused).findByRole("alert")).toHaveTextContent("Delete run stopped with exit code 10.");
    fireEvent.click(within(refused).getByRole("button", { name: "Close" }));
    await settle();
    expect(page.posted).toHaveBeenLastCalledWith({
      version: 2, type: "error", reply_to: 5, message: "fixture-runs: no run run-gone", stage: "preview", exit_code: 10, stderr: "fixture-runs: no run run-gone\n",
    }, "*");

    // The confirmation closes as the user confirms; a failed run still reaches the page, and a notice names it.
    let finish!: (result: ReturnType<typeof actionResult>) => void;
    deleting = () => new Promise((resolve) => {
      finish = resolve;
    });
    await fromPage(page.window, { version: 2, type: "call", id: 6, action: "delete", args: ["--item", "run-74c91b1d"] });
    const again = await screen.findByRole("alertdialog", { name: "Delete run" });
    const send = within(again).getByRole("button", { name: "Delete run" });
    await waitFor(() => expect(send).toBeEnabled());
    fireEvent.click(send);
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(page.posted).not.toHaveBeenCalledWith(expect.objectContaining({ reply_to: 6 }), "*");
    // A second confirm action from the page while it runs is refused, as while a confirmation is open.
    await fromPage(page.window, { version: 2, type: "call", id: 7, action: "delete", args: ["--item", "run-review-2"] });
    await settle();
    expect(page.posted).toHaveBeenLastCalledWith({ version: 2, type: "error", reply_to: 7, message: "Another action is waiting for your confirmation or still running." }, "*");
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    finish(actionResult({ exitCode: 12, stderr: "fixture-runs: run-74c91b1d is still running\n" }));
    await settle();
    await settle();
    expect(page.posted).toHaveBeenLastCalledWith({
      version: 2, type: "error", reply_to: 6, message: "fixture-runs: run-74c91b1d is still running", stage: "run", exit_code: 12, stderr: "fixture-runs: run-74c91b1d is still running\n",
    }, "*");
    expect(document.querySelector(".app-notice")).toHaveTextContent("Fixture runs · Delete run failed: fixture-runs: run-74c91b1d is still running");
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();

    emit({ kind: "pluginChanged", sequence: "1", instance: "local", plugin: "fixture-runs", files: ["runs/run-74c91b1d/run.json"] });
    emit({ kind: "pluginChanged", sequence: "2", instance: "local", plugin: "wooper", files: ["round.lock/round.json"] });
    await settle();
    expect(page.posted).toHaveBeenLastCalledWith({ version: 2, type: "changed", files: ["runs/run-74c91b1d/run.json"] }, "*");
  });
});

describe("the cloud switch", () => {
  const macChat = createdConversation({ id: "mac-1", title: "Mac question", projectRoot: null, rollupStatus: "needsAttention" });
  const cloudChat = createdConversation({ id: "cloud-1", title: "Cloud notes", projectRoot: null, instance: "cloud", updatedAt: "1" });
  /** An app whose Mac lists both instances' chats and Wooper, and whose cloud lists its own chat and a Wooper with reviews on a provider. */
  function cloudApi(overrides: Partial<AppApi> = {}) {
    return createApi({
      listConversations: vi.fn(async ({ instance }) => (instance === "cloud"
        ? { items: [cloudChat], nextCursor: null, cloud: "connected" as const }
        : { items: [cloudChat, macChat], nextCursor: null, cloud: "connected" as const })),
      listPlugins: vi.fn(async ({ instance }) => [fixturePlugin(instance === "cloud" ? { title: "Cloud Wooper" } : {})]),
      pluginRequest: vi.fn().mockResolvedValue(actionResult({ stdout: JSON.stringify(fixtureStatus()) })),
      loadExecutionSettings: vi.fn(async ({ instance }) => ({
        default: null,
        products: [{ section: "wooper", title: instance === "cloud" ? "Cloud Wooper" : "Wooper", default: null,
          jobs: [{ key: "review", label: "Reviews", provider: instance === "cloud" ? "coreweave" : "local", editable: true }], settings: [], sharesWith: null }],
        providers: [],
      })),
      ...overrides,
    });
  }

  it("puts the app in the cloud from the left bar: the cloud's chats and plugins only, with a quiet cloud, until it's off again", async () => {
    const api = cloudApi();
    renderApp(api);
    await screen.findByRole("treeitem", { name: /^Mac question, Mac/ });
    // On the Mac, Wooper's reviews run locally, so it has no cloud.
    expect(within(await screen.findByRole("button", { name: "Wooper" })).queryByRole("img")).toBeNull();
    expect(within(screen.getByRole("tree", { name: "Needs you" })).getByRole("treeitem", { name: /^Mac question/ })).toBeInTheDocument();
    const toggle = screen.getByRole("switch", { name: "Run tasks in the cloud" });
    expect(toggle).not.toBeChecked();
    expect(screen.queryByRole("img", { name: "In the cloud" })).toBeNull();

    click(toggle);
    const cloudWooper = (await screen.findByText("Cloud Wooper")).closest("button")!;
    // A quiet cloud beside the plugin whose reviews run on a provider.
    expect(within(cloudWooper).getByRole("img", { name: "Jobs run in the cloud" })).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("treeitem", { name: /^Mac question/ })).toBeNull());
    // Every chat is the cloud's, so no row says where it runs.
    expect(screen.getByRole("treeitem", { name: /^Cloud notes, / }).getAttribute("aria-label")).not.toMatch(/^Cloud notes, (Cloud|Mac),/);
    expect(screen.queryByRole("tree", { name: "Needs you" })).toBeNull();
    expect(screen.getByRole("switch", { name: "Run tasks in the cloud" })).toBeChecked();
    expect(screen.getByRole("img", { name: "In the cloud" })).toBeInTheDocument();
    expect(window.localStorage.getItem("prompting-time.run-in-cloud")).toBe("true");
    expect(api.listConversations).toHaveBeenLastCalledWith({ instance: "cloud", cursor: null, limit: expect.any(Number) });
    expect(api.listPlugins).toHaveBeenLastCalledWith({ instance: "cloud" });
    expect(api.loadExecutionSettings).toHaveBeenLastCalledWith({ instance: "cloud" });
    await waitFor(() => expect(api.pluginRequest).toHaveBeenLastCalledWith(expect.objectContaining({ instance: "cloud", plugin: "wooper", action: "status" })));
    expect(await axeViolations()).toEqual([]);

    click(screen.getByRole("switch", { name: "Run tasks in the cloud" }));
    expect(await screen.findByRole("treeitem", { name: /^Mac question, Mac/ })).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: "Wooper" })).toBeInTheDocument();
    expect(screen.queryByRole("img", { name: "In the cloud" })).toBeNull();
  });

  it("in the cloud, says Cloud unreachable rather than list the Mac's chats, and lists only the cloud's archived chats", async () => {
    window.localStorage.setItem("prompting-time.run-in-cloud", "true");
    const listArchivedConversations = vi.fn().mockResolvedValue({ items: [], nextCursor: null });
    const api = cloudApi({
      listConversations: vi.fn(async ({ instance }) => (instance === "cloud"
        ? { items: [], nextCursor: null, cloud: "unreachable" as const }
        : { items: [macChat], nextCursor: null, cloud: "unreachable" as const })),
      listArchivedConversations,
    });
    renderApp(api);
    expect(await screen.findByText("Cloud unreachable")).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Run tasks in the cloud" })).toBeChecked();
    expect(screen.queryByRole("treeitem", { name: /^Mac question/ })).toBeNull();
    expect(api.listConversations).not.toHaveBeenCalledWith(expect.objectContaining({ instance: "local" }));
    await waitFor(() => expect(listArchivedConversations).toHaveBeenCalled());
    expect(listArchivedConversations.mock.calls.map(([request]) => request.instance)).toEqual(["cloud"]);
  });

  it("in the cloud, installs a plugin from a release URL there, and offers no folder on this Mac", async () => {
    window.localStorage.setItem("prompting-time.run-in-cloud", "true");
    const installed = fixturePlugin({ title: "Cloud Wooper", source: { kind: "release", url: "https://releases.example.test/wooper-0.1.0.tar.gz", sha256: "d".repeat(64) } });
    const api = cloudApi({ installPlugin: vi.fn().mockResolvedValue({ kind: "installed", plugin: installed }) });
    renderApp(api);
    const plugins = await screen.findByRole("region", { name: "Plugins" });
    click(within(plugins).getByRole("button", { name: "Add plugin…" }));
    const folder = await screen.findByRole("menuitem", { name: /Run a plugin folder in place…/ });
    expect(folder).toHaveAttribute("aria-disabled", "true");
    expect(folder).toHaveTextContent("The cloud instance can't read files on this Mac.");
    expect(screen.queryByRole("menuitem", { name: /Install from a release archive…/ })).toBeNull();
    click(screen.getByRole("menuitem", { name: /^Install from a release URL…/ }));

    const dialog = await screen.findByRole("alertdialog", { name: "Install from a release URL" });
    expect(dialog).toHaveTextContent("The cloud instance downloads the archive");
    const install = within(dialog).getByRole("button", { name: "Install" });
    fireEvent.input(within(dialog).getByRole("textbox", { name: "Release URL" }), { target: { value: "http://releases.example.test/wooper-0.1.0.tar.gz" } });
    fireEvent.input(within(dialog).getByRole("textbox", { name: "SHA-256" }), { target: { value: "D".repeat(64) } });
    flush();
    expect(install).toBeDisabled();
    fireEvent.input(within(dialog).getByRole("textbox", { name: "Release URL" }), { target: { value: " https://releases.example.test/wooper-0.1.0.tar.gz " } });
    flush();
    click(install);

    await waitFor(() => expect(api.installPlugin).toHaveBeenCalledExactlyOnceWith({
      instance: "cloud",
      source: { kind: "release", url: "https://releases.example.test/wooper-0.1.0.tar.gz", sha256: "d".repeat(64) },
      access: null,
    }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(api.pickPluginArchive).not.toHaveBeenCalled();
    expect(api.pickPluginFolder).not.toHaveBeenCalled();
  });

  it("in the cloud, uploads an archive on this Mac with its SHA-256, counting the parts, then opens the plugin", async () => {
    window.localStorage.setItem("prompting-time.run-in-cloud", "true");
    const path = "/synthetic/release/wooper-0.1.0.tar.gz";
    const installed = fixturePlugin({ title: "Cloud Wooper", source: { kind: "archive", path: "/data/plugins/.staging/upload-e/wooper-0.1.0.tar.gz", sha256: "e".repeat(64) } });
    let finish: (plugin: PluginInstall) => void = () => {};
    let report: (step: string) => void = () => {};
    const api = cloudApi({
      pickPluginArchive: vi.fn().mockResolvedValue(path),
      uploadPlugin: vi.fn((_request: unknown, onProgress?: (step: string) => void) => {
        report = onProgress!;
        return new Promise<PluginInstall>((resolve) => { finish = resolve; });
      }),
    });
    renderApp(api);
    const plugins = await screen.findByRole("region", { name: "Plugins" });
    click(within(plugins).getByRole("button", { name: "Add plugin…" }));
    click(await screen.findByRole("menuitem", { name: "Upload an archive…" }));

    const dialog = await screen.findByRole("alertdialog", { name: "Upload an archive" });
    expect(dialog).toHaveTextContent(path);
    expect(dialog).toHaveTextContent("sends the archive to the cloud instance in checked parts");
    const upload = within(dialog).getByRole("button", { name: "Upload and install" });
    expect(upload).toBeDisabled();
    fireEvent.input(within(dialog).getByRole("textbox", { name: "SHA-256" }), { target: { value: "E".repeat(64) } });
    flush();
    click(upload);

    await waitFor(() => expect(api.uploadPlugin).toHaveBeenCalledExactlyOnceWith({ path, sha256: "e".repeat(64), access: null }, expect.any(Function)));
    expect(within(dialog).getByRole("button", { name: "Uploading…" })).toBeDisabled();
    report("Sent 1 of 2 parts");
    flush();
    expect(dialog).toHaveTextContent("Sent 1 of 2 parts");
    report("Installing the plugin");
    flush();
    expect(dialog).toHaveTextContent("Installing the plugin");
    expect(dialog).not.toHaveTextContent("Sent 1 of 2 parts");
    finish({ kind: "installed", plugin: installed });

    expect(await screen.findByRole("heading", { name: "Cloud Wooper", level: 1 })).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(api.installPlugin).not.toHaveBeenCalled();
  });

  it("shows no switch while no cloud instance is set up", async () => {
    renderApp(createApi());
    await screen.findByRole("treeitem", { name: /Auth refactor/ });
    expect(screen.queryByRole("switch", { name: "Run tasks in the cloud" })).toBeNull();
  });
});

describe("appearance", () => {
  /** A dark or light macOS whose setting the test changes, as matchMedia reports it. */
  function systemAppearance(dark: boolean) {
    const listeners = new Set<() => void>();
    const darkQuery = { get matches() { return dark; }, addEventListener: (_: string, listener: () => void) => listeners.add(listener), removeEventListener: (_: string, listener: () => void) => listeners.delete(listener) };
    vi.stubGlobal("matchMedia", vi.fn((query: string) => (query === "(prefers-color-scheme: dark)" ? darkQuery : { matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() })));
    return (next: boolean) => {
      dark = next;
      listeners.forEach((listener) => listener());
      flush();
    };
  }
  const theme = () => document.documentElement.getAttribute("data-theme");
  const runCommand = async (label: string) => {
    press("k");
    const input = await screen.findByRole("combobox", { name: "Search conversations, work, and commands" });
    fireEvent.input(input, { target: { value: label } });
    flush();
    fireEvent.keyDown(input, { key: "Enter" });
    flush();
  };
  it("follows macOS until the user chooses, and as macOS changes", async () => {
    const setSystemDark = systemAppearance(true);
    renderApp(createApi());
    await screen.findByRole("treeitem", { name: /Auth refactor/ });
    expect(theme()).toBe("dark");
    setSystemDark(false);
    expect(theme()).toBe("light");
    expect(window.localStorage.getItem("prompting-time.theme")).toBeNull();
  });

  /** Settings' Appearance, from the sidebar's Settings. */
  const appearanceSelect = async () => {
    click(screen.getByRole("button", { name: "Settings" }));
    return screen.findByRole<HTMLSelectElement>("combobox", { name: "Appearance" });
  };

  it("keeps the choice from Settings' Appearance on this device, over macOS's, with no toolbar button for it", async () => {
    const setSystemDark = systemAppearance(false);
    const { unmount } = renderApp(createApi());
    await screen.findByRole("treeitem", { name: /Auth refactor/ });
    expect(screen.queryByRole("button", { name: /^Appearance/ })).toBeNull();
    const appearance = await appearanceSelect();
    expect(appearance).toHaveValue("system");
    expect([...appearance.options].map((option) => option.textContent)).toEqual(["System", "Light", "Dark"]);
    fireEvent.change(appearance, { target: { value: "dark" } });
    flush();
    await waitFor(() => expect(theme()).toBe("dark"));
    expect(window.localStorage.getItem("prompting-time.theme")).toBe("dark");
    setSystemDark(true);
    setSystemDark(false);
    expect(theme()).toBe("dark");

    unmount();
    document.documentElement.removeAttribute("data-theme");
    renderApp(createApi());
    await screen.findByRole("treeitem", { name: /Auth refactor/ });
    expect(theme()).toBe("dark");
    expect(await appearanceSelect()).toHaveValue("dark");
  });

  it("takes the View menu's Appearance, and shows that menu the choice however it was made", async () => {
    systemAppearance(false);
    let menu: (command: MenuBarCommand) => void = () => {};
    const api = createApi({
      listenToMenuBar: vi.fn(async (next: (command: MenuBarCommand) => void) => {
        menu = next;
        return () => {};
      }),
    });
    renderApp(api);
    await screen.findByRole("treeitem", { name: /Auth refactor/ });
    await waitFor(() => expect(api.showAppearance).toHaveBeenLastCalledWith("system"));
    menu({ kind: "appearance", choice: "dark" });
    flush();
    expect(theme()).toBe("dark");
    expect(window.localStorage.getItem("prompting-time.theme")).toBe("dark");
    await waitFor(() => expect(api.showAppearance).toHaveBeenLastCalledWith("dark"));
    // A click on the checked item unchecks it in macOS's menu, so the same choice checks it again.
    const calls = vi.mocked(api.showAppearance).mock.calls.length;
    menu({ kind: "appearance", choice: "dark" });
    flush();
    await waitFor(() => expect(api.showAppearance).toHaveBeenCalledTimes(calls + 1));
    expect(api.showAppearance).toHaveBeenLastCalledWith("dark");
    press("L", { shiftKey: true });
    expect(theme()).toBe("light");
    await waitFor(() => expect(api.showAppearance).toHaveBeenLastCalledWith("light"));
  });

  it("switches light and dark with ⇧⌘L and from the palette, and goes back to macOS's from the palette", async () => {
    systemAppearance(true);
    renderApp(createApi());
    await screen.findByRole("treeitem", { name: /Auth refactor/ });
    press("L", { shiftKey: true });
    expect(theme()).toBe("light");
    expect(window.localStorage.getItem("prompting-time.theme")).toBe("light");
    press("L", { shiftKey: true });
    expect(theme()).toBe("dark");
    // The palette runs its choice once it has closed and given the focus back.
    await runCommand("Switch to light mode");
    await waitFor(() => expect(theme()).toBe("light"));
    await runCommand("Appearance: System");
    await waitFor(() => expect(theme()).toBe("dark"));
    expect(window.localStorage.getItem("prompting-time.theme")).toBe("system");
  });
});

describe("command palette", () => {
  async function openWorkspace(items = [
    createdConversation({ id: "a", title: "Alpha", projectRoot: "/projects/compiler" }),
    createdConversation({ id: "b", title: "Beta", projectRoot: "/projects/renderer" }),
  ]) {
    const api = createApi({ listConversations: vi.fn().mockResolvedValue({ items, nextCursor: null, cloud: "off" as const }) });
    const view = renderApp(api);
    await screen.findByRole("treeitem", { name: /Alpha/ });
    return view;
  }
  const combobox = () => screen.findByRole("combobox", { name: "Search conversations, work, and commands" });

  it("opens with ⌘K, searches conversations by project path, and opens the chosen one", async () => {
    const { store } = await openWorkspace();
    press("k");
    const input = await combobox();
    expect(screen.getByRole("option", { name: /Alpha.*Current/ })).toBeVisible();
    fireEvent.input(input, { target: { value: "renderer" } });
    flush();
    expect(screen.queryByRole("option", { name: /Alpha/ })).not.toBeInTheDocument();
    fireEvent.keyDown(input, { key: "Enter" });
    flush();
    await waitFor(() => expect(store.getSnapshot().selectedConversationId).toBe("b"));
    expect(screen.queryByRole("combobox", { name: "Search conversations, work, and commands" })).not.toBeInTheDocument();
  });

  it("toggles closed with ⌘K and ignores composition and held keys", async () => {
    await openWorkspace();
    press("k", { isComposing: true });
    press("k", { repeat: true });
    await settle();
    expect(screen.queryByRole("combobox", { name: "Search conversations, work, and commands" })).not.toBeInTheDocument();
    press("k");
    await combobox();
    press("k");
    await waitFor(() => expect(screen.queryByRole("combobox", { name: "Search conversations, work, and commands" })).not.toBeInTheDocument());
  });

  it("leaves Ctrl+K and Shift+Ctrl+L to the text field, where macOS's Ctrl+K deletes to the end of the line", async () => {
    await openWorkspace();
    const theme = () => document.documentElement.getAttribute("data-theme");
    const before = theme();
    const message = await screen.findByRole("textbox", { name: "Message" });
    for (const init of [{ ctrlKey: true }, { ctrlKey: true, metaKey: true }]) {
      expect(fireEvent.keyDown(message, { key: "k", ...init })).toBe(true);
      expect(fireEvent.keyDown(message, { key: "L", shiftKey: true, ...init })).toBe(true);
    }
    flush();
    await settle();
    expect(screen.queryByRole("combobox", { name: "Search conversations, work, and commands" })).not.toBeInTheDocument();
    expect(theme()).toBe(before);
  });

  it("runs layout commands after closing and names disabled ones", async () => {
    await openWorkspace();
    click(screen.getByRole("button", { name: "Search" }));
    const input = await combobox();
    expect(screen.getByRole("option", { name: /Go to parent conversation/ })).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByRole("option", { name: /Next item waiting on you/ })).toHaveAttribute("aria-disabled", "true");
    fireEvent.input(input, { target: { value: "show inspector" } });
    flush();
    fireEvent.keyDown(input, { key: "Enter" });
    flush();
    expect(await screen.findByRole("complementary", { name: "Inspector" })).toBeVisible();
  });

  it("keeps All work folded while choosing another chat, until « or ⌘K unfolds it", async () => {
    const { store } = await openWorkspace();
    click(screen.getByRole("button", { name: "Fold All work" }));
    press("k");
    let input = await combobox();
    fireEvent.input(input, { target: { value: "Beta" } });
    flush();
    fireEvent.keyDown(input, { key: "Enter" });
    flush();
    await waitFor(() => expect(store.getSnapshot().selectedConversationId).toBe("b"));
    expect(screen.queryByRole("complementary", { name: "All work" })).not.toBeInTheDocument();
    expect(rail()).toBeVisible();
    press("k");
    input = await combobox();
    fireEvent.input(input, { target: { value: "unfold all work" } });
    flush();
    fireEvent.keyDown(input, { key: "Enter" });
    flush();
    expect(await screen.findByRole("complementary", { name: "All work" })).toBeVisible();
    expect(rail()).toBeNull();
  });

  it("does not open while the workspace is loading", async () => {
    let finish!: (value: ConversationPage) => void;
    renderApp(createApi({ listConversations: vi.fn(() => new Promise<ConversationPage>((resolve) => { finish = resolve; })) }));
    press("k");
    await settle();
    expect(screen.queryByRole("combobox", { name: "Search conversations, work, and commands" })).not.toBeInTheDocument();
    finish({ items: [createdConversation({ id: "a", title: "Alpha" })], nextCursor: null, cloud: "off" as const });
    await screen.findByRole("treeitem", { name: /Alpha/ });
    press("k");
    expect(await combobox()).toBeVisible();
  });
});

describe("App", () => {
  it("renders the shell with All work, the queue, and provider details in the inspector", async () => {
    renderApp(createApi());
    expect(await screen.findByRole("treeitem", { name: /Auth refactor/ })).toBeVisible();
    expect(screen.getByRole("heading", { level: 1, name: "Auth refactor" })).toBeVisible();
    expect(within(screen.getByRole("banner")).getByText(/Codex · queued/)).toBeVisible();
    click(screen.getByRole("button", { name: "Show inspector" }));
    expect(screen.getByRole("complementary", { name: "All work" })).toBeVisible();
    expect(screen.getByRole("main", { name: "Conversation workspace" })).toBeVisible();
    expect(screen.getByRole("complementary", { name: "Inspector" })).toBeVisible();
    expect(screen.getByRole("button", { name: "1 message queued" })).toBeVisible();
    expect(await screen.findByText("Codex 0.144.1")).toBeVisible();
    expect(screen.getByText(/Claude unavailable/)).toBeVisible();
  });

  it("says what is queued under the search, and opens the chat that holds it", async () => {
    const queued = (id: string, title: string) => createdConversation({ id, title, provider: "codex", runStatus: "queued", rollupStatus: "active", currentRunId: `run-${id}` });
    const idle = createdConversation({ id: "idle", title: "Idle chat", provider: "codex", runStatus: "completed", rollupStatus: "completed", currentRunId: "run-idle" });
    const { store } = renderApp(createApi({ listConversations: vi.fn().mockResolvedValue({ items: [idle, queued("q1", "First queued"), queued("q2", "Second queued")], nextCursor: null, cloud: "off" as const }) }));
    await screen.findByRole("treeitem", { name: /Idle chat/ });
    expect(store.getSnapshot().selectedConversationId).toBe("idle");
    const label = screen.getByRole("button", { name: "2 messages queued" });
    click(label);
    await settle();
    expect(store.getSnapshot().selectedConversationId).toBe("q1");
    // Again: the next chat with a queued message, then back to the first.
    click(label);
    await settle();
    expect(store.getSnapshot().selectedConversationId).toBe("q2");
    click(label);
    await settle();
    expect(store.getSnapshot().selectedConversationId).toBe("q1");
  });

  it("reads its store once, even when the prop is written as a call", async () => {
    const api = createApi();
    render(() => <App store={createAppStore(api)} />);
    expect(await screen.findByRole("treeitem", { name: /Auth refactor/ })).toBeVisible();
    expect(api.listConversations).toHaveBeenCalledOnce();
  });

  it("filters by status and folds All work to its rail and back", async () => {
    renderApp(createApi());
    await screen.findByRole("treeitem", { name: /Auth refactor/ });
    const filter = screen.getByRole("button", { name: "Filter conversations: All statuses" });
    filter.focus();
    click(filter);
    const menu = await screen.findByRole("menu", { name: "Filter conversations: All statuses" });
    expect(screen.getByRole("menuitemradio", { name: "All statuses" })).toHaveAttribute("aria-checked", "true");
    for (let step = 0; step < 6; step += 1) fireEvent.keyDown(menu, { key: "ArrowDown" });
    await waitFor(() => expect(screen.getByRole("menuitemradio", { name: "Completed" })).toHaveAttribute("data-highlighted"));
    fireEvent.keyDown(menu, { key: "Enter" });
    await waitFor(() => expect(screen.queryByRole("treeitem", { name: /Auth refactor/ })).not.toBeInTheDocument());
    expect(screen.getByRole("button", { name: "Filter conversations: Completed" })).toBeVisible();
    click(screen.getByRole("button", { name: "Fold All work" }));
    expect(screen.getByRole("button", { name: "All work" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("complementary", { name: "All work" })).not.toBeInTheDocument();
    click(screen.getByRole("button", { name: "All work" }));
    click(screen.getByRole("button", { name: "Filter conversations: Completed" }));
    expect(await screen.findByRole("menuitemradio", { name: "Completed" })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("menuitemradio", { name: "All statuses" })).toHaveAttribute("aria-checked", "false");
  });

  it("starts with the inspector closed and keeps explicit toggles across conversation changes", async () => {
    const api = createApi();
    const other = createdConversation({ id: "c2", title: "Other conversation" });
    const initial = await api.listConversations({ instance: "local", cursor: null, limit: 40 });
    api.listConversations = vi.fn().mockResolvedValue({ items: [...initial.items, other], nextCursor: null, cloud: "off" as const });
    const { store } = renderApp(api);
    await screen.findByRole("treeitem", { name: /Auth refactor/ });
    expect(screen.getByRole("button", { name: "Show inspector" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("complementary", { name: "Inspector" })).not.toBeInTheDocument();
    expect(api.loadDiagnostics).not.toHaveBeenCalled();
    await store.selectConversation("c2");
    await settle();
    expect(screen.queryByRole("complementary", { name: "Inspector" })).not.toBeInTheDocument();
    click(screen.getByRole("button", { name: "Show inspector" }));
    expect(screen.getByRole("complementary", { name: "Inspector" })).toBeVisible();
    await store.selectConversation("c1");
    await settle();
    expect(screen.getByRole("button", { name: "Hide inspector" })).toHaveAttribute("aria-expanded", "true");
    click(screen.getByRole("button", { name: "Hide inspector" }));
    expect(screen.queryByRole("complementary", { name: "Inspector" })).not.toBeInTheDocument();
  });

  it("shows a recoverable synchronization error", async () => {
    renderApp(createApi({ listConversations: vi.fn().mockRejectedValueOnce(new Error("Bridge disconnected")).mockResolvedValue({ items: [], nextCursor: null, cloud: "off" as const }) }));
    expect(await screen.findByText("Bridge disconnected")).toBeVisible();
    click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("No conversation selected")).toBeVisible();
  });

  it("keeps the startup diagnostic and recovery action when services are unavailable", async () => {
    renderApp(createApi({
      getBootstrap: vi.fn().mockResolvedValueOnce({
        providers: [],
        startupDiagnostic: { code: "storage-error", message: "Cannot open database", action: "Check Application Support permissions and restart" },
      }).mockResolvedValue({ providers: [] }),
      listConversations: vi.fn()
        .mockRejectedValueOnce(new BridgeError("startup-unavailable", "Application services are unavailable.", null))
        .mockResolvedValue({ items: [], nextCursor: null, cloud: "off" as const }),
    }));
    expect(await screen.findByText("Application services are unavailable.")).toBeVisible();
    expect(screen.getByText("Cannot open database")).toBeVisible();
    expect(screen.getByText("Check Application Support permissions and restart")).toBeVisible();
    click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("No conversation selected")).toBeVisible();
    expect(screen.queryByText("Cannot open database")).not.toBeInTheDocument();
  });

  it("has no detectable axe violations with every pane open", async () => {
    renderApp(createApi());
    await screen.findByRole("heading", { name: "Timeline" });
    click(screen.getByRole("button", { name: "Show inspector" }));
    await screen.findByText("Codex 0.144.1");
    expect(await axeViolations({ page: true })).toEqual([]);
  });

  it("gives focus back to the inspector trigger when the inspector closes", async () => {
    renderApp(createApi());
    await screen.findByRole("heading", { name: "Timeline" });
    click(screen.getByRole("button", { name: "Show inspector" }));
    click(screen.getByRole("button", { name: "Close inspector" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Show inspector" })).toHaveFocus());
  });

  it("moves focus into the narrow inspector overlay, keeps Tab inside, and restores the trigger", async () => {
    mediaQueries(narrowQuery);
    renderApp(createApi());
    await screen.findByRole("heading", { name: "Timeline" });
    const trigger = screen.getByRole("button", { name: "Show inspector" });
    click(trigger);
    const close = await screen.findByRole("button", { name: "Close inspector" });
    await waitFor(() => expect(close).toHaveFocus());
    expect(screen.getByRole("main", { name: "Conversation workspace" })).toHaveAttribute("inert");
    press("k");
    await settle();
    expect(screen.queryByRole("combobox", { name: "Search conversations, work, and commands" })).not.toBeInTheDocument();
    fireEvent.keyDown(screen.getByRole("complementary", { name: "Inspector" }), { key: "Tab", shiftKey: true });
    expect(document.activeElement).not.toBe(trigger);
    fireEvent.keyDown(screen.getByRole("complementary", { name: "Inspector" }), { key: "Escape" });
    flush();
    await waitFor(() => expect(screen.getByRole("button", { name: "Show inspector" })).toHaveFocus());
    expect(screen.getByRole("main", { name: "Conversation workspace" })).not.toHaveAttribute("inert");
  });
});

describe("composer and drafts", () => {
  const input = (element: Element, value: string) => {
    fireEvent.input(element, { target: { value } });
    flush();
  };
  async function openDrafts(overrides: Partial<AppApi> = {}) {
    const conversations = [createdConversation({ id: "a", title: "Draft A" }), createdConversation({ id: "b", title: "Draft B" })];
    const api = createApi({
      listConversations: vi.fn().mockResolvedValue({ items: conversations, nextCursor: null, cloud: "off" as const }),
      loadConversation: vi.fn(async ({ conversationId }) => conversations.find(({ id }) => id === conversationId)!),
      ...overrides,
    });
    const view = renderApp(api);
    await screen.findByRole("textbox", { name: "Message" });
    return { ...view, api, select: async (id: string) => { await view.store.selectConversation(id); await settle(); } };
  }

  it("keeps independent raw Markdown drafts across switching and refresh", async () => {
    const { store, select } = await openDrafts();
    const draft = "    code\n\n**raw Markdown**\n";
    input(screen.getByLabelText("Message"), draft);
    await select("b");
    expect(screen.getByLabelText("Message")).toHaveValue("");
    input(screen.getByLabelText("Message"), "B draft");
    await select("a");
    expect(screen.getByLabelText("Message")).toHaveValue(draft);
    await store.retry();
    await settle();
    expect(screen.getByLabelText("Message")).toHaveValue(draft);
    await select("b");
    expect(screen.getByLabelText("Message")).toHaveValue("B draft");
  });

  it("keeps a reopened send pending and clears only its accepted draft", async () => {
    let finish!: (value: Awaited<ReturnType<AppApi["submitMessage"]>>) => void;
    const submitMessage = vi.fn<AppApi["submitMessage"]>(() => new Promise((resolve) => { finish = resolve; }));
    const { select } = await openDrafts({ submitMessage });
    input(screen.getByLabelText("Message"), "A draft");
    click(screen.getByRole("button", { name: "Send" }));
    await select("b");
    input(screen.getByLabelText("Message"), "B draft");
    await select("a");
    expect(screen.getByLabelText("Message")).toHaveValue("A draft");
    expect(screen.getByLabelText("Message")).toBeDisabled();
    fireEvent.keyDown(screen.getByLabelText("Message"), { key: "Enter" });
    expect(submitMessage).toHaveBeenCalledTimes(1);
    await select("b");
    finish({ runId: "run", status: "queued", provider: "codex", duplicate: false, routingExplanation: "test", thinkingDecision: { preference: { kind: "auto" }, requestedEffort: "high", reason: "fixture" } });
    await settle();
    expect(screen.getByLabelText("Message")).toHaveValue("B draft");
    await select("a");
    expect(screen.getByLabelText("Message")).toHaveValue("");
  });

  it.each(["outcome-unknown", "invalid-request"])("keeps a failed draft after switching away and retries %s with the right command identity", async (code) => {
    let fail!: (reason: Error) => void;
    const submitMessage = vi.fn<AppApi["submitMessage"]>(() => new Promise((_, reject) => { fail = reject; }));
    const { select } = await openDrafts({ submitMessage });
    await chooseAi("Codex");
    input(screen.getByLabelText("Message"), "A draft");
    click(screen.getByRole("button", { name: "Send" }));
    await select("b");
    fail(new BridgeError(code, "Send failed", null));
    await settle();
    await select("a");
    expect(screen.getByLabelText("Message")).toHaveValue("A draft");
    expect(screen.getByRole("alert")).toHaveTextContent("Send failed");
    click(screen.getByRole("button", { name: code === "outcome-unknown" ? "Retry send" : "Send" }));
    await waitFor(() => expect(submitMessage).toHaveBeenCalledTimes(2));
    const [first, retry] = submitMessage.mock.calls.map(([request]) => request);
    if (code === "outcome-unknown") expect(retry).toEqual(first);
    else expect(retry!.commandId).not.toBe(first!.commandId);
  });

  it("keeps child Enter and controls from submitting to the parent", async () => {
    const api = createApi();
    const { store } = renderApp(api);
    input(await screen.findByRole("textbox", { name: "Message" }), "Parent draft");
    await store.selectConversation("child-1");
    await settle();
    expect(screen.getByText("Recorded child activity is read-only.")).toBeVisible();
    expect(screen.queryByRole("textbox", { name: "Message" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Send" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Interrupt/ })).not.toBeInTheDocument();
    fireEvent.keyDown(screen.getByRole("main", { name: "Conversation workspace" }), { key: "Enter" });
    store.setDraft("child-1", "Unsupported child draft");
    expect(await store.submitDraft("child-1", null, null)).toBe(false);
    expect(api.submitMessage).not.toHaveBeenCalled();
    expect(store.getSnapshot().draftsById.c1?.text).toBe("Parent draft");
  });

  it("returns to the parent with its provider choice, preview, and exact draft", async () => {
    const api = createApi({ getBootstrap: vi.fn().mockResolvedValue({ providers: [
      { id: "codex", installed: true, available: true, version: "1", diagnostic: null, capabilities: ["interruption"] },
      { id: "claude", installed: true, available: true, version: "2", diagnostic: null, capabilities: ["interruption"] },
    ] }), listConversations: vi.fn().mockResolvedValue({ items: [createdConversation({ id: "c1", title: "Auth refactor", hasChildren: true })], nextCursor: null, cloud: "off" as const }) });
    const { store } = renderApp(api);
    const draft = "    indented code\n\nKeep **parent draft**\n";
    input(await screen.findByRole("textbox", { name: "Message" }), draft);
    await chooseAi("Claude");
    click(screen.getByRole("button", { name: "Preview Markdown" }));
    await store.selectConversation("child-1");
    await settle();
    click(within(screen.getByRole("navigation", { name: "Conversation ancestry" })).getByRole("button", { name: "Auth refactor" }));
    await screen.findByRole("region", { name: "Message preview" });
    expect(agentPicker()).toHaveAttribute("title", expect.stringMatching(/^Claude · /));
    expect(screen.getByRole("region", { name: "Message preview" })).toHaveTextContent("parent draft");
    click(screen.getByRole("button", { name: "Edit Markdown" }));
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveValue(draft);
    expect(api.submitMessage).not.toHaveBeenCalled();
  });

  it("lets the ⌘K palette take Esc before Esc in the message interrupts the run", async () => {
    const api = createApi({ getBootstrap: vi.fn().mockResolvedValue({ providers: [
      { id: "codex", installed: true, available: true, version: "1", diagnostic: null, capabilities: ["interruption"] },
      { id: "claude", installed: true, available: true, version: "2", diagnostic: null, capabilities: ["interruption"] },
    ] }) });
    renderApp(api);
    const message = await screen.findByRole("textbox", { name: "Message" });
    message.focus();
    press("k");
    const search = await screen.findByRole("combobox", { name: "Search conversations, work, and commands" });
    await waitFor(() => expect(search).toHaveFocus());
    fireEvent.keyDown(search, { key: "Escape" });
    await waitFor(() => expect(message).toHaveFocus());
    expect(api.interruptRun).not.toHaveBeenCalled();
    fireEvent.keyDown(message, { key: "Escape" });
    flush();
    await waitFor(() => expect(api.interruptRun).toHaveBeenCalledExactlyOnceWith({ instance: "local", conversationId: "c1", runId: "run-1" }));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  it.each([false, true])("gives back app interaction after canceling an interruption (preview: %s)", async (preview) => {
    renderApp(createApi({ getBootstrap: vi.fn().mockResolvedValue({ providers: [
      { id: "codex", installed: true, available: true, version: "1", diagnostic: null, capabilities: ["interruption"] },
      { id: "claude", installed: true, available: true, version: "2", diagnostic: null, capabilities: ["interruption"] },
    ] }) }));
    const provider = await screen.findByRole("button", { name: /^Agent: / });
    if (preview) {
      input(screen.getByRole("textbox", { name: "Message" }), "**keep draft**");
      click(screen.getByRole("button", { name: "Preview Markdown" }));
      click(screen.getByRole("button", { name: "Interrupt Codex" }));
    } else {
      await chooseAi("Claude");
    }
    const dialog = await screen.findByRole("alertdialog", { name: preview ? "Interrupt Codex" : "Interrupt Codex to switch provider" });
    expect(document.querySelector(".app-shell")).toHaveAttribute("inert");
    expect(document.querySelector(".app-shell")).not.toContainElement(dialog);
    press("k");
    await settle();
    expect(screen.queryByRole("combobox", { name: "Search conversations, work, and commands" })).not.toBeInTheDocument();
    click(within(dialog).getByRole("button", { name: "Keep Codex running" }));
    await waitFor(() => expect(document.querySelector(".app-shell")).not.toHaveAttribute("inert"));
    await waitFor(() => expect(provider).toHaveFocus());
    if (preview) expect(screen.getByRole("region", { name: "Message preview" })).toHaveTextContent("keep draft");
  });
});

describe("creating and archiving", () => {
  function deferred<T>() {
    let resolve!: (value: T) => void;
    let reject!: (reason: Error) => void;
    const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
    return { promise, resolve, reject };
  }

  async function openChooser(overrides: Partial<AppApi> = {}, inspectorOpen = false) {
    const api = createApi(overrides);
    const view = renderApp(api);
    const trigger = await screen.findByRole("button", { name: "New chat" });
    if (inspectorOpen) click(screen.getByRole("button", { name: "Show inspector" }));
    click(trigger);
    const dialog = screen.getByRole("dialog", { name: "New chat" });
    return { ...view, api, trigger, dialog, choose: within(dialog).getByRole("button", { name: "Another folder…" }) };
  }

  it("chooses a Git folder and creates an empty Best fit conversation from an empty install", async () => {
    const { api, dialog, choose, store } = await openChooser({ listConversations: vi.fn().mockResolvedValue({ items: [], nextCursor: null, cloud: "off" as const }) });
    expect(choose).toHaveFocus();
    expect(within(dialog).queryByLabelText("Title")).not.toBeInTheDocument();
    expect(dialog).toHaveAccessibleDescription("Where should the agent work?");
    click(choose);
    await waitFor(() => expect(api.createConversation).toHaveBeenCalledWith({
      instance: "local",
      title: "synthetic-project", objective: "", constraints: [],
      workspace: { kind: "isolated", path: "/tmp/synthetic-project" }, routingProfile: "bestFit",
    }));
    await waitFor(() => expect(dialog).not.toBeInTheDocument());
    expect(store.getSnapshot().selectedConversationId).toBe("new-1");
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Message" })).toHaveFocus());
    expect(api.submitMessage).not.toHaveBeenCalled();
  });

  it("lists the recent chats' folders first, and creates in one without the picker", async () => {
    const items = [
      createdConversation({ id: "a", title: "Alpha", projectRoot: "/projects/compiler" }),
      createdConversation({ id: "b", title: "Beta", projectRoot: "/projects/renderer" }),
      createdConversation({ id: "c", title: "Gamma", projectRoot: "/projects/compiler" }),
      createdConversation({ id: "d", title: "Delta", projectRoot: null }),
    ];
    const { api, dialog } = await openChooser({ listConversations: vi.fn().mockResolvedValue({ items, nextCursor: null, cloud: "off" as const }), inspectProject: vi.fn().mockResolvedValue({ isGit: true }) });
    expect(within(dialog).getAllByRole("button").map((button) => button.textContent)).toEqual([
      "compiler/projects/compiler", "renderer/projects/renderer", "Another folder…", "No folder· for questions that don't need code", "Advanced", "Cancel",
    ]);
    expect(within(dialog).getByRole("button", { name: /^compiler/ })).toHaveFocus();
    expect(within(dialog).queryByLabelText("In a Git folder, work in")).not.toBeInTheDocument();
    click(within(dialog).getByRole("button", { name: /^renderer/ }));
    await waitFor(() => expect(api.createConversation).toHaveBeenCalledWith({
      instance: "local",
      title: "renderer", objective: "", constraints: [], workspace: { kind: "isolated", path: "/projects/renderer" }, routingProfile: "bestFit",
    }));
    expect(api.pickProjectDirectory).not.toHaveBeenCalled();
  });

  it("gives focus back to Another folder when the native picker is canceled", async () => {
    const { api, choose, dialog } = await openChooser({ pickProjectDirectory: vi.fn().mockResolvedValue(null) });
    click(choose);
    await waitFor(() => expect(choose).toBeEnabled());
    await waitFor(() => expect(choose).toHaveFocus());
    expect(api.inspectProject).not.toHaveBeenCalled();
    expect(api.createConversation).not.toHaveBeenCalled();
    expect(within(dialog).queryByRole("alert")).not.toBeInTheDocument();
  });

  it.each(["picker", "preflight", "preparation"] as const)("recovers from %s errors without falling back", async (stage) => {
    const failing = vi.fn().mockRejectedValueOnce(new Error("Directory is unavailable"));
    const overrides: Partial<AppApi> = stage === "picker"
      ? { pickProjectDirectory: failing.mockResolvedValue("/tmp/synthetic-project") }
      : stage === "preflight"
        ? { inspectProject: failing.mockResolvedValue({ isGit: true }) }
        : { createConversation: failing.mockResolvedValue(createdConversation()) };
    const { api, dialog, choose } = await openChooser(overrides);
    click(choose);
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("Directory is unavailable");
    expect(api.createConversation).toHaveBeenCalledTimes(stage === "preparation" ? 1 : 0);
    click(choose);
    expect(within(dialog).queryByRole("alert")).not.toBeInTheDocument();
    await waitFor(() => expect(dialog).not.toBeInTheDocument());
    expect(api.createConversation).toHaveBeenLastCalledWith(expect.objectContaining({ workspace: { kind: "isolated", path: "/tmp/synthetic-project" } }));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("uses a non-Git folder directly despite the isolation default", async () => {
    const { api, choose } = await openChooser({ inspectProject: vi.fn().mockResolvedValue({ isGit: false }) });
    click(choose);
    await waitFor(() => expect(api.createConversation).toHaveBeenCalledWith(expect.objectContaining({ workspace: { kind: "direct", path: "/tmp/synthetic-project" } })));
  });

  it.each(["bestFit", "usageBalance"] as const)("honors Current checkout and the %s routing choice", async (routingProfile) => {
    const { api, choose, dialog } = await openChooser();
    click(within(dialog).getByRole("button", { name: "Advanced" }));
    fireEvent.change(within(dialog).getByLabelText("In a Git folder, work in"), { target: { value: "direct" } });
    fireEvent.change(within(dialog).getByLabelText("Routing profile"), { target: { value: routingProfile } });
    flush();
    click(choose);
    await waitFor(() => expect(api.createConversation).toHaveBeenCalledWith(expect.objectContaining({ routingProfile, workspace: { kind: "direct", path: "/tmp/synthetic-project" } })));
  });

  it.each([["/tmp/synthetic-project///", "synthetic-project"], ["/", "New chat"]])("titles %s as %s", async (path, title) => {
    const { api, choose } = await openChooser({ pickProjectDirectory: vi.fn().mockResolvedValue(path) });
    click(choose);
    await waitFor(() => expect(api.createConversation).toHaveBeenCalledWith(expect.objectContaining({ title })));
  });

  it("starts a chat on the cloud when Run tasks in the cloud is on, with no folder to pick there", async () => {
    window.localStorage.setItem("prompting-time.run-in-cloud", "true");
    const createConversation = vi.fn(async () => createdConversation({ id: "new-1", instance: "cloud" }));
    renderApp(createApi({ listConversations: vi.fn().mockResolvedValue({ items: [], nextCursor: null, cloud: "connected" as const }), createConversation }));
    click(await screen.findByRole("button", { name: "New chat" }));
    const dialog = screen.getByRole("dialog", { name: "New chat" });
    const where = within(dialog).getByRole("combobox", { name: "Where it runs" });
    expect(where).toHaveValue("cloud");
    expect(within(dialog).queryByRole("button", { name: "Another folder…" })).not.toBeInTheDocument();
    click(within(dialog).getByRole("button", { name: /^No folder/ }));
    await waitFor(() => expect(createConversation).toHaveBeenCalledWith(expect.objectContaining({ instance: "cloud", workspace: { kind: "projectless" } })));
  });

  it("starts a cloud chat on a repo and branch, or its default branch when none is given", async () => {
    window.localStorage.setItem("prompting-time.run-in-cloud", "true");
    const createConversation = vi.fn(async () => createdConversation({ id: "new-1", instance: "cloud" }));
    renderApp(createApi({ listConversations: vi.fn().mockResolvedValue({ items: [], nextCursor: null, cloud: "connected" as const }), createConversation }));
    click(await screen.findByRole("button", { name: "New chat" }));
    let dialog = screen.getByRole("dialog", { name: "New chat" });
    const start = within(dialog).getByRole("button", { name: "Start on this repo" });
    expect(start).toBeDisabled();
    expect(within(dialog).getByRole("textbox", { name: "Repo" })).toHaveFocus();
    fireEvent.input(within(dialog).getByRole("textbox", { name: "Repo" }), { target: { value: " example-org/widgets " } });
    fireEvent.input(within(dialog).getByRole("textbox", { name: "Branch" }), { target: { value: "fix-login" } });
    flush();
    click(start);
    await waitFor(() => expect(createConversation).toHaveBeenCalledWith(expect.objectContaining({ instance: "cloud", title: "widgets", workspace: { kind: "remote", repository: "example-org/widgets", gitRef: "fix-login" } })));
    await waitFor(() => expect(dialog).not.toBeInTheDocument());

    click(screen.getByRole("button", { name: "New chat" }));
    dialog = screen.getByRole("dialog", { name: "New chat" });
    fireEvent.input(within(dialog).getByRole("textbox", { name: "Repo" }), { target: { value: "example-org/gadgets" } });
    flush();
    fireEvent.submit(within(dialog).getByRole("textbox", { name: "Repo" }).closest("form")!);
    await waitFor(() => expect(createConversation).toHaveBeenLastCalledWith(expect.objectContaining({ workspace: { kind: "remote", repository: "example-org/gadgets", gitRef: null } })));
  });

  it("asks nowhere about the cloud while none is set up", async () => {
    window.localStorage.setItem("prompting-time.run-in-cloud", "true");
    const { dialog } = await openChooser();
    expect(within(dialog).queryByRole("combobox", { name: "Where it runs" })).not.toBeInTheDocument();
    click(within(dialog).getByRole("button", { name: /^No folder/ }));
  });

  it("creates without a folder and sends only the ordinary first message", async () => {
    const submitMessage = vi.fn().mockResolvedValue({});
    const { api, dialog } = await openChooser({ submitMessage });
    click(within(dialog).getByRole("button", { name: /^No folder/ }));
    await waitFor(() => expect(dialog).not.toBeInTheDocument());
    expect(api.createConversation).toHaveBeenCalledWith({ instance: "local", title: "New chat", objective: "", constraints: [], workspace: { kind: "projectless" }, routingProfile: "bestFit" });
    expect(api.pickProjectDirectory).not.toHaveBeenCalled();
    expect(api.inspectProject).not.toHaveBeenCalled();
    fireEvent.input(await screen.findByRole("textbox", { name: "Message" }), { target: { value: "Explain the synthetic project" } });
    flush();
    click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(submitMessage).toHaveBeenCalledWith({
      instance: "local", conversationId: "new-1", text: "Explain the synthetic project", providerOverride: null, commandId: expect.any(String),
      thinking: { kind: "auto" }, contextBudget: { kind: "tokens", tokens: 300000 },
    }));
  });

  it.each(["picker", "preflight"] as const)("ignores a late %s result after the app goes away", async (stage) => {
    const picker = deferred<string | null>();
    const preflight = deferred<{ isGit: boolean }>();
    const { api, choose, unmount } = await openChooser(stage === "picker"
      ? { pickProjectDirectory: vi.fn().mockReturnValue(picker.promise) }
      : { inspectProject: vi.fn().mockReturnValue(preflight.promise) });
    click(choose);
    if (stage === "preflight") await waitFor(() => expect(api.inspectProject).toHaveBeenCalledTimes(1));
    unmount();
    picker.resolve("/tmp/synthetic-project");
    preflight.resolve({ isGit: true });
    await settle();
    expect(api.createConversation).not.toHaveBeenCalled();
    if (stage === "picker") expect(api.inspectProject).not.toHaveBeenCalled();
  });

  it.each(["folder", "projectless"] as const)("admits only one same-tick operation starting with %s", async (intent) => {
    const picker = deferred<string | null>();
    const creation = deferred<ConversationSummary>();
    const { api, choose, dialog } = await openChooser({
      pickProjectDirectory: vi.fn().mockReturnValue(picker.promise),
      createConversation: vi.fn().mockReturnValue(creation.promise),
    });
    const projectless = within(dialog).getByRole("button", { name: /^No folder/ });
    for (const button of intent === "folder" ? [choose, choose, projectless] : [projectless, projectless, choose]) {
      button.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    }
    expect(api.pickProjectDirectory).toHaveBeenCalledTimes(intent === "folder" ? 1 : 0);
    expect(api.createConversation).toHaveBeenCalledTimes(intent === "projectless" ? 1 : 0);
    picker.resolve("/tmp/synthetic-project");
    await settle();
    expect(api.createConversation).toHaveBeenCalledTimes(1);
    creation.resolve(createdConversation());
    await settle();
  });

  it("keeps options and Cancel disabled through the picker, the folder check, and creation", async () => {
    const picker = deferred<string | null>();
    const preflight = deferred<{ isGit: boolean }>();
    const creation = deferred<ConversationSummary>();
    const { choose, dialog } = await openChooser({
      pickProjectDirectory: vi.fn().mockReturnValue(picker.promise),
      inspectProject: vi.fn().mockReturnValue(preflight.promise),
      createConversation: vi.fn().mockReturnValue(creation.promise),
    });
    click(within(dialog).getByRole("button", { name: "Advanced" }));
    click(choose);
    const checkBusy = () => {
      expect(dialog).toHaveAttribute("aria-busy", "true");
      for (const control of within(dialog).getAllByRole("button")) expect(control).toBeDisabled();
      for (const control of within(dialog).getAllByRole("combobox")) expect(control).toBeDisabled();
      fireEvent.keyDown(dialog, { key: "Escape" });
      flush();
      expect(dialog).toBeInTheDocument();
      expect(fireEvent.keyDown(dialog, { key: "Tab" })).toBe(false);
    };
    checkBusy();
    picker.resolve("/tmp/synthetic-project");
    await settle();
    checkBusy();
    preflight.resolve({ isGit: true });
    await settle();
    checkBusy();
    creation.resolve(createdConversation());
    await settle();
  });

  it("keeps Tab inside the chooser, over only the Advanced controls shown, and gives focus back on Cancel", async () => {
    const { dialog, choose, trigger } = await openChooser();
    const advanced = within(dialog).getByRole("button", { name: "Advanced" });
    const cancel = within(dialog).getByRole("button", { name: "Cancel" });
    expect(advanced).toHaveAttribute("aria-expanded", "false");
    expect(within(dialog).queryByLabelText("In a Git folder, work in")).not.toBeInTheDocument();
    choose.focus();
    fireEvent.keyDown(dialog, { key: "Tab", shiftKey: true });
    expect(cancel).toHaveFocus();
    fireEvent.keyDown(dialog, { key: "Tab" });
    expect(choose).toHaveFocus();
    click(advanced);
    expect(advanced).toHaveAttribute("aria-expanded", "true");
    expect(within(dialog).getByLabelText("In a Git folder, work in")).toBeVisible();
    click(cancel);
    await waitFor(() => expect(trigger).toHaveFocus());
  });

  it("closes a narrow inspector overlay and focuses the new conversation's message", async () => {
    mediaQueries(narrowQuery);
    const { dialog } = await openChooser({}, true);
    expect(document.querySelector(".command-center")).toHaveAttribute("inert");
    click(within(dialog).getByRole("button", { name: /^No folder/ }));
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Message" })).toHaveFocus());
    expect(screen.queryByRole("complementary", { name: "Inspector" })).not.toBeInTheDocument();
    expect(document.querySelector(".command-center")).not.toHaveAttribute("inert");
  });

  it("keeps an existing conversation's Usage balance routing after creating a Best fit one", async () => {
    const saved = createdConversation({ id: "saved", title: "Saved Usage balance", routingProfile: "usageBalance" });
    const { store, dialog } = await openChooser({ listConversations: vi.fn().mockResolvedValue({ items: [saved], nextCursor: null, cloud: "off" as const }) });
    click(within(dialog).getByRole("button", { name: /^No folder/ }));
    await waitFor(() => expect(dialog).not.toBeInTheDocument());
    expect(store.getSnapshot().conversationsById.saved!.routingProfile).toBe("usageBalance");
    await store.selectConversation("saved");
    await settle();
    expect(agentPicker()).toHaveAccessibleName("Agent: Auto · Usage balance");
  });

  it("asks before archiving the current conversation, then clears the workspace", async () => {
    const archiveConversation = vi.fn().mockResolvedValue(undefined);
    renderApp(createApi({ archiveConversation }));
    const more = await screen.findByRole("button", { name: "More" });
    click(more);
    click(await screen.findByRole("menuitem", { name: "Archive conversation" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Archive Auth refactor" });
    expect(document.querySelector(".command-center")).toHaveAttribute("inert");
    expect(archiveConversation).not.toHaveBeenCalled();
    click(within(dialog).getByRole("button", { name: "Confirm archive" }));
    await waitFor(() => expect(archiveConversation).toHaveBeenCalledWith({ instance: "local", conversationId: "c1" }));
    expect(await screen.findByText("No conversation selected")).toBeVisible();
  });

  it("closes the archive confirmation on Escape or Keep conversation without archiving", async () => {
    const archiveConversation = vi.fn();
    renderApp(createApi({ archiveConversation }));
    const more = await screen.findByRole("button", { name: "More" });
    click(more);
    click(await screen.findByRole("menuitem", { name: "Archive conversation" }));
    fireEvent.keyDown(await screen.findByRole("alertdialog", { name: "Archive Auth refactor" }), { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    click(more);
    click(await screen.findByRole("menuitem", { name: "Archive conversation" }));
    click(within(await screen.findByRole("alertdialog", { name: "Archive Auth refactor" })).getByRole("button", { name: "Keep conversation" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(document.querySelector(".command-center")).not.toHaveAttribute("inert");
    expect(archiveConversation).not.toHaveBeenCalled();
  });

  it("resizes All work by dragging its edge or with the arrow keys, within 220 to 520 pixels, and keeps the width across launches", async () => {
    const first = renderApp(createApi());
    const edge = await screen.findByRole("separator", { name: "Resize All work" });
    const pane = () => screen.getByRole("complementary", { name: "All work" });
    expect(edge).toHaveAttribute("aria-valuenow", "300");
    expect(pane().style.getPropertyValue("--sidebar-width")).toBe("300px");
    fireEvent.keyDown(edge, { key: "ArrowRight" });
    flush();
    await settle();
    expect(edge).toHaveAttribute("aria-valuenow", "316");
    expect(window.localStorage.getItem("prompting-time.sidebar-width")).toBe("316");
    fireEvent.pointerDown(edge, { clientX: 100, pointerId: 1 });
    fireEvent.pointerMove(edge, { clientX: 500, pointerId: 1 });
    flush();
    expect(pane().style.getPropertyValue("--sidebar-width")).toBe("520px");
    fireEvent.pointerMove(edge, { clientX: -400, pointerId: 1 });
    flush();
    expect(edge).toHaveAttribute("aria-valuenow", "220");
    fireEvent.pointerMove(edge, { clientX: 150, pointerId: 1 });
    fireEvent.pointerUp(edge, { clientX: 150, pointerId: 1 });
    flush();
    expect(window.localStorage.getItem("prompting-time.sidebar-width")).toBe("366");

    first.unmount();
    renderApp(createApi());
    expect(await screen.findByRole("separator", { name: "Resize All work" })).toHaveAttribute("aria-valuenow", "366");
  });

  it("keeps Search in the header and moves New chat there when All work is folded", async () => {
    renderApp(createApi());
    await screen.findByRole("heading", { level: 1, name: "Auth refactor" });
    expect(screen.getAllByRole("button", { name: "New chat" })).toHaveLength(1);
    expect(screen.getByRole("complementary", { name: "All work" })).toContainElement(screen.getByRole("button", { name: "New chat" }));
    expect(screen.getByRole("banner")).toContainElement(screen.getByRole("button", { name: "Search" }));
    // Its tooltip and aria-keyshortcuts give the palette's key.
    expect(screen.getByRole("button", { name: "Search" })).toHaveAttribute("aria-keyshortcuts", "Meta+K");
    click(screen.getByRole("button", { name: "Fold All work" }));
    expect(screen.getAllByRole("button", { name: "Search" })).toHaveLength(1);
    const create = screen.getByRole("button", { name: "New chat" });
    expect(screen.getByRole("banner")).toContainElement(create);
    click(create);
    click(within(screen.getByRole("dialog", { name: "New chat" })).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "New chat" })).toHaveFocus());
  });
});

describe("palette and the composer", () => {
  async function openWorkspace(items = [
    createdConversation({ id: "a", title: "Alpha", projectRoot: "/projects/compiler" }),
    createdConversation({ id: "b", title: "Beta", projectRoot: "/projects/renderer" }),
  ]) {
    const view = renderApp(createApi({ listConversations: vi.fn().mockResolvedValue({ items, nextCursor: null, cloud: "off" as const }) }));
    await screen.findByRole("button", { name: "New chat" });
    return view;
  }
  async function openPalette() {
    click(screen.getByRole("button", { name: "Search" }));
    return screen.findByRole("combobox", { name: "Search conversations, work, and commands" });
  }
  const choose = (search: HTMLElement, text: string) => {
    fireEvent.input(search, { target: { value: text } });
    flush();
    fireEvent.keyDown(search, { key: "Enter" });
    flush();
  };

  it("opens over the message with ⌘K, and Escape gives back focus, selection, and the raw draft", async () => {
    await openWorkspace();
    const message = screen.getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement;
    fireEvent.input(message, { target: { value: "Raw **draft**\n\nkeep" } });
    flush();
    message.focus();
    message.setSelectionRange(4, 9);
    press("k");
    const search = await screen.findByRole("combobox", { name: "Search conversations, work, and commands" });
    await waitFor(() => expect(search).toHaveFocus());
    fireEvent.keyDown(search, { key: "Escape" });
    await waitFor(() => expect(message).toHaveFocus());
    expect(message).toHaveValue("Raw **draft**\n\nkeep");
    expect([message.selectionStart, message.selectionEnd]).toEqual([4, 9]);
  });

  it("opens a conversation from search with its own draft and focuses its message", async () => {
    const { store } = await openWorkspace();
    fireEvent.input(screen.getByRole("textbox", { name: "Message" }), { target: { value: "Alpha draft" } });
    flush();
    choose(await openPalette(), "renderer");
    await waitFor(() => expect(store.getSnapshot().selectedConversationId).toBe("b"));
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Message" })).toHaveFocus());
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveValue("");
    choose(await openPalette(), "Alpha");
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Message" })).toHaveValue("Alpha draft"));
  });

  it.each(["Focus message", "Alpha"])("leaves preview and focuses the raw message through %s", async (command) => {
    await openWorkspace();
    fireEvent.input(screen.getByRole("textbox", { name: "Message" }), { target: { value: "**preserved**" } });
    flush();
    click(screen.getByRole("button", { name: "Preview Markdown" }));
    choose(await openPalette(), command);
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Message" })).toHaveFocus());
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveValue("**preserved**");
  });

  it("opens the chooser from New chat and focuses the new message after creating", async () => {
    await openWorkspace();
    choose(await openPalette(), "New chat");
    const dialog = await screen.findByRole("dialog", { name: "New chat" });
    await waitFor(() => expect(within(dialog).getByRole("button", { name: /^compiler/ })).toHaveFocus());
    expect(screen.queryByRole("combobox", { name: "Search conversations, work, and commands" })).not.toBeInTheDocument();
    press("k");
    await settle();
    expect(screen.queryByRole("combobox", { name: "Search conversations, work, and commands" })).not.toBeInTheDocument();
    click(within(dialog).getByRole("button", { name: /^No folder/ }));
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Message" })).toHaveFocus());
  });

  it("disables Focus message in an empty workspace", async () => {
    await openWorkspace([]);
    await openPalette();
    expect(screen.getByRole("option", { name: /Focus message/ })).toHaveAttribute("aria-disabled", "true");
  });
});

function createdConversation(overrides: Partial<ConversationSummary> = {}): ConversationSummary {
  return {
    instance: "local", updatedAt: "0", contextBudget: { kind: "tokens", tokens: 300000 }, runContextBudget: null, thinkingPreference: { kind: "auto" }, thinkingDecision: null, thinkingConfiguration: null,
    id: "new-1", title: "synthetic-project", routingProfile: "bestFit", workspaceId: "w-1",
    parentId: null, hasChildren: false, summary: null,
    capabilities: { canSend: true, canInterrupt: true, canArchive: true, canRoute: true, canRebuildWorktree: false, unavailableReason: null },
    archived: false, projectRoot: "/tmp/synthetic-project", remote: null, currentRunId: null, provider: null,
    runStatus: null, rollupStatus: null, newestPendingApprovalId: null, restoredFrom: null, handoff: null,
    ...overrides,
  };
}


function createApi(overrides: Partial<AppApi> = {}): AppApi {
  const root = createdConversation({ id: "c1", title: "Auth refactor", projectRoot: null, workspaceId: null,
    hasChildren: true, currentRunId: "run-1", provider: "codex", runStatus: "queued", rollupStatus: "active" });
  const child = createdConversation({ ...root, id: "child-1", title: "Reviewer", parentId: "c1",
    hasChildren: false, summary: "Reviewing", provider: "claude", runStatus: "running",
    capabilities: { canSend: false, canInterrupt: false, canArchive: false, canRoute: false,
      canRebuildWorktree: false, unavailableReason: "Recorded child activity is read-only." } });
  return {
    ...noPlugins(),
    setContextBudget: vi.fn(), setThinkingPreference: vi.fn(),
    setModelChoice: vi.fn(), setRoutingProfile: vi.fn(), listModelChoices: vi.fn(),
    getBootstrap: vi.fn().mockResolvedValue({
      providers: [
        {
          id: "codex",
          installed: true,
          available: true,
          version: "0.144.1",
          diagnostic: null,
          capabilities: [],
        },
        {
          id: "claude",
          installed: true,
          available: false,
          version: "2.1.205",
          diagnostic: "Claude protocol gate has not passed.",
          capabilities: [],
        },
      ],
    }),
    listConversations: vi.fn().mockResolvedValue({ items: [root], nextCursor: null, cloud: "off" as const }),
    loadConversation: vi.fn(async ({ conversationId }) => conversationId === child.id ? child : root),
    listChildConversations: vi.fn(async ({ parentId }) => ({ items: parentId === root.id ? [child] : [], nextCursor: null, cloud: "off" as const })),
    loadConversationPath: vi.fn(async ({ conversationId }) => ({
      items: conversationId === child.id ? [root, child] : [root], truncated: false, ownerConversationId: root.id,
    })),
    loadTimeline: vi.fn().mockResolvedValue({
      items: [], nextCursor: null, approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null,
    }),
    loadDiagnostics: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    loadEventDetail: vi.fn(),
    loadApprovals: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    loadApprovalDetail: vi.fn(),
    loadApprovalQuestions: vi.fn(),
    submitMessage: vi.fn(),
    steerRun: vi.fn(),
    respondToApproval: vi.fn(),
    interruptRun: vi.fn(),
    inspectWorkspace: vi.fn().mockResolvedValue({
      workspace: { mode: "projectless", changes: [], truncated: false },
      executionPath: "/tmp/prompting-time/conversation-1",
      ownedWorktree: false,
      cleanup: { eligible: false, blocker: "notOwned" },
      currentRun: { id: "run-1", provider: "codex", status: "queued" },
      routing: null,
      handoff: null,
      activeDescendantCount: 1,
    }),
    inspectProject: vi.fn().mockResolvedValue({ isGit: true }),
    pickProjectDirectory: vi.fn().mockResolvedValue("/tmp/synthetic-project"),
    listRunAudits: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    loadRunAudit: vi.fn(),
    createConversation: vi.fn().mockResolvedValue(createdConversation()),
    archiveConversation: vi.fn(),
    listArchivedConversations: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    restoreConversation: vi.fn(), rebuildWorktree: vi.fn(), answerEnvironmentProposal: vi.fn(),
    listenToAppEvents: vi.fn().mockResolvedValue(() => {}),
    ...overrides,
  };
}

describe("the cloud's secrets in Needs you", () => {
  it("lists a stale secret while the cloud is connected, and opens Settings' Secrets on a click", async () => {
    const stale = { name: "EXAMPLE_TOKEN", usedBy: [], source: { kind: "paste" as const }, sourceText: null, sourceSha256: null, everySeconds: 86400,
      savedAt: "1700000000", expiresAt: null, status: "stale" as const, error: null, approvedHere: null };
    renderApp(createApi({
      listConversations: vi.fn().mockResolvedValue({ items: [], nextCursor: null, cloud: "connected" as const }),
      listSecrets: vi.fn().mockResolvedValue({ rows: [stale], unmanaged: [] }),
    }));
    fireEvent.click(await screen.findByRole("treeitem", { name: "EXAMPLE_TOKEN is stale, Cloud secret · Settings" }));
    flush();
    expect(screen.getByRole("main", { name: "Settings" })).toBeInTheDocument();
    expect(await screen.findByRole("heading", { name: "Secrets" })).toBeInTheDocument();
  });
});
