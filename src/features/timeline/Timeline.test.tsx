import { fireEvent, screen, waitFor, within } from "@testing-library/dom";
import { createSignal, flush, Show } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { ConversationSummary, TimelineItem, TimelinePage } from "../../bridge/types";
import type { ConversationActions } from "../../app/store";
import { Timeline, type TimelineViewState } from "./Timeline";
import { TimelineEntry } from "./TimelineEntry";
import { render, settle } from "../../test/render";

function event(overrides: Partial<TimelineItem> & Pick<TimelineItem, "id" | "sequence">): TimelineItem {
  return {
    conversationId: "conversation-1",
    runId: "run-1",
    agentId: "root",
    kind: "message",
    presentation: "normal",
    role: "assistant",
    content: "Done",
    operation: null, contentBytes: "4",
    truncated: false,
    provider: "codex",
    ...overrides,
  };
}

function actions(overrides: Partial<ConversationActions> = {}): ConversationActions {
  return {
    loadDiagnostics: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    loadTimeline: vi.fn().mockResolvedValue({
      items: [
        event({ id: "user-1", sequence: "1", role: "user", content: "Please inspect this" }),
        event({ id: "assistant-1", sequence: "2", provider: "claude", content: "I found it" }),
        event({ id: "tool-1", sequence: "3", kind: "tool", role: null, content: "12 files", truncated: true }),
      ],
      nextCursor: "older-page",
      approvals: [],
      approvalsTruncated: false,
      activeCompaction: null, approvalsNextCursor: null,
    }),
    loadEventDetail: vi.fn().mockResolvedValue({
      id: "tool-1",
      content: "Complete bounded tool output",
      operation: null, contentBytes: "28",
      truncated: false,
    }),
    loadApprovals: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    loadApprovalDetail: vi.fn(),
    loadApprovalQuestions: vi.fn(),
    submitMessage: vi.fn(),
    steerRun: vi.fn(),
    respondToApproval: vi.fn(),
    interruptRun: vi.fn(),
    inspectWorkspace: vi.fn(),
    ...overrides,
  };
}

function conversation(overrides: Partial<ConversationSummary> = {}): ConversationSummary {
  return { instance: "local", updatedAt: "0", contextBudget: { kind: "tokens", tokens: 300000 }, runContextBudget: null, thinkingPreference: { kind: "auto" }, thinkingDecision: null, thinkingConfiguration: null, id: "conversation-1", title: "Work", parentId: null, hasChildren: false, summary: null, workspaceId: null, archived: false, projectRoot: null, remote: null, routingProfile: "balanced", currentRunId: "run-1", provider: "codex", runStatus: "running", rollupStatus: "active", newestPendingApprovalId: null, restoredFrom: null, handoff: null, capabilities: { canSend: true, canInterrupt: true, canArchive: true, canRoute: true, canRebuildWorktree: false, unavailableReason: null }, ...overrides };
}


type TimelineMount = { conversation: ConversationSummary; refreshVersion: number; actions: ConversationActions; viewStates?: Map<string, TimelineViewState> };

/** Renders the Timeline as App does: a new one per conversation, updated in place otherwise. */
function renderTimeline(initial: TimelineMount) {
  const [mounted, setMounted] = createSignal(initial);
  const view = render(() => (
    <Show when={mounted().conversation.id} keyed>
      {(id: string) => <Timeline conversation={{ ...mounted().conversation, id }} refreshVersion={mounted().refreshVersion} actions={mounted().actions} viewStates={mounted().viewStates} />}
    </Show>
  ));
  return { ...view, rerender(next: TimelineMount) { setMounted(next); flush(); } };
}

/** Settles after a test resolves a pending request. */
async function act(run: () => unknown) {
  await run();
  await settle();
}

const click = (element: Element) => {
  fireEvent.click(element);
  flush();
};
const scroll = (element: Element) => {
  fireEvent.scroll(element);
  flush();
};

describe("Timeline", () => {
  const compaction = { runId: "run-1", agentId: "root", provider: "codex" as const };

  it("ignores compaction snapshots on older pages and clears on newest refresh failure", async () => {
    const loadTimeline = vi.fn()
      .mockResolvedValueOnce({ ...timelinePage([], "older"), activeCompaction: compaction })
      .mockResolvedValueOnce({ ...timelinePage([event({ id: "old", sequence: "1", content: "older result" })], null), activeCompaction: null })
      .mockRejectedValueOnce(new Error("Refresh unavailable"));
    const api = actions({ loadTimeline });
    const view = renderTimeline({ conversation: conversation(), refreshVersion: 0, actions: api });
    await screen.findByText("Compacting…");
    click(screen.getByRole("button", { name: "Load older activity" }));
    await screen.findByText("older result");
    expect(screen.getAllByText("Compacting…")).toHaveLength(1);
    view.rerender({ conversation: conversation(), refreshVersion: 1, actions: api });
    await screen.findByText("Refresh unavailable");
    expect(screen.queryByText("Compacting…")).not.toBeInTheDocument();
  });

  it("clears on an explicit inactive snapshot and hides cached activity for terminal or changed runs", async () => {
    const api = actions({ loadTimeline: vi.fn().mockResolvedValue({ ...timelinePage([], null), activeCompaction: compaction }) });
    const view = renderTimeline({ conversation: conversation(), refreshVersion: 0, actions: api });
    await screen.findByText("Compacting…");
    view.rerender({ conversation: conversation({ runStatus: "completed" }), refreshVersion: 0, actions: api });
    expect(screen.queryByText("Compacting…")).not.toBeInTheDocument();
    view.rerender({ conversation: conversation({ currentRunId: "run-2" }), refreshVersion: 0, actions: api });
    expect(screen.queryByText("Compacting…")).not.toBeInTheDocument();
    vi.mocked(api.loadTimeline).mockResolvedValue(timelinePage([], null));
    view.rerender({ conversation: conversation(), refreshVersion: 1, actions: api });
    await waitFor(() => expect(screen.queryByText("Compacting…")).not.toBeInTheDocument());
  });

  it("discards a stale child load after navigating to its parent", async () => {
    let resolveChild!: (page: ReturnType<typeof timelinePage>) => void;
    const loadTimeline = vi.fn().mockImplementationOnce(() => new Promise<ReturnType<typeof timelinePage>>(resolve => { resolveChild = resolve; }))
      .mockResolvedValue(timelinePage([], null));
    const api = actions({ loadTimeline });
    const view = renderTimeline({ conversation: conversation({ id: "child", parentId: "parent" }), refreshVersion: 0, actions: api });
    await waitFor(() => expect(loadTimeline).toHaveBeenCalledTimes(1));
    view.rerender({ conversation: conversation({ id: "parent" }), refreshVersion: 0, actions: api });
    await act(async () => resolveChild({ ...timelinePage([], null), activeCompaction: compaction }));
    await waitFor(() => expect(loadTimeline).toHaveBeenCalledTimes(2));
    await screen.findByText("No activity yet.");
    expect(screen.queryByText("Compacting…")).not.toBeInTheDocument();
  });

  it("does not cache a child's compaction when navigating to its parent", async () => {
    const loadTimeline = vi.fn().mockResolvedValueOnce({ ...timelinePage([], null), activeCompaction: compaction }).mockResolvedValue(timelinePage([], null));
    const api = actions({ loadTimeline });
    const view = renderTimeline({ conversation: conversation({ id: "child", parentId: "parent" }), refreshVersion: 0, actions: api });
    await screen.findByText("Compacting…");
    view.rerender({ conversation: conversation({ id: "parent" }), refreshVersion: 0, actions: api });
    expect(screen.queryByText("Compacting…")).not.toBeInTheDocument();
    await screen.findByText("No activity yet.");
  });
  it("shows active compaction even when its start is outside the retained page", async () => {
    const api = actions({ loadTimeline: vi.fn().mockResolvedValue({ ...timelinePage([], null), activeCompaction: { runId: "run-1", agentId: "root", provider: "codex" } }) });
    renderTimeline({ conversation: conversation(), refreshVersion: 0, actions: api });
    expect(await screen.findByText("Compacting…")).toHaveAttribute("role", "status");
  });
  it("explains missing recorded child history without greeting or duplicate activity cards", async () => {
    const api = actions({ loadTimeline: vi.fn().mockResolvedValue(timelinePage([], null)) });
    const child: ConversationSummary = { instance: "local", updatedAt: "0", contextBudget: { kind: "tokens", tokens: 300000 }, runContextBudget: null, thinkingPreference: { kind: "auto" }, thinkingDecision: null, thinkingConfiguration: null, id: "reviewer", title: "Reviewer", parentId: "conversation-1", hasChildren: true, summary: null, workspaceId: null, archived: false, projectRoot: null, remote: null, routingProfile: "balanced", currentRunId: "run-1", provider: "claude", runStatus: "completed", rollupStatus: "completed", newestPendingApprovalId: null, restoredFrom: null, handoff: null, capabilities: { canSend: false, canInterrupt: false, canArchive: false, canRoute: false, canRebuildWorktree: false, unavailableReason: "Recorded activity only." } };
    renderTimeline({ conversation: child, refreshVersion: 0, actions: api });
    expect(await screen.findByText("No recorded activity is available.")).toBeVisible();
    expect(screen.queryByText(/captured activity may be incomplete/i)).not.toBeInTheDocument();
    expect(api.loadTimeline).toHaveBeenCalledWith({ conversationId: "reviewer", cursor: null, limit: 80 });
    expect(screen.queryByText(/Start with a message|Agent activity/)).not.toBeInTheDocument();
  });
  const operation = (id: string, status: "running" | "succeeded" | "failed" = "succeeded", detailRevision = "1") => event({ id, sequence: id, kind: "tool", role: null, content: `Run check ${id}`, operation: { status, hasDetails: true, detailRevision, durationMs: null, exitCode: null, truncated: false, conflicted: false } });

  it("keeps running and failed operations visible while counting completed loaded operations", async () => {
    const api = actions({ loadTimeline: vi.fn().mockResolvedValue(timelinePage([operation("1"), operation("2"), operation("3", "running"), operation("4", "failed")], null)) });
    renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    expect(await screen.findByText("Running")).toBeVisible();
    expect(screen.getByText("Failed")).toBeVisible();
    const completed = screen.getByRole("button", { name: /Show 2 completed operations/ });
    expect(screen.queryByText("Run check 1")).not.toBeInTheDocument();
    click(completed);
    expect(screen.getByText("Run check 1")).toBeVisible();
    expect(api.loadEventDetail).not.toHaveBeenCalled();
  });

  it("keeps operation disclosure open when completion moves it into a group", async () => {
    const loadTimeline = vi.fn().mockResolvedValueOnce(timelinePage([operation("1", "running")], null)).mockResolvedValueOnce(timelinePage([operation("1", "succeeded", "2")], null));
    const loadEventDetail = vi.fn().mockImplementation(() => Promise.resolve({ id: "1", content: "Run check 1", contentBytes: "11", truncated: false, operation: { title: "Run check 1", status: "succeeded", input: "check", output: "captured output", error: null, context: null, durationMs: null, exitCode: 0, truncated: false, conflicted: false, detailRevision: loadEventDetail.mock.calls.length === 1 ? "1" : "2" } }));
    const api = actions({ loadTimeline, loadEventDetail });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    const disclosure = await screen.findByRole("button", { name: "Show details" });
    disclosure.focus();
    click(disclosure);
    await screen.findByText("captured output");
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    await screen.findByText("Succeeded");
    expect(screen.getByRole("button", { name: "Hide details" })).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("button", { name: "Hide details" })).toHaveFocus();
    expect(await screen.findByText("captured output")).toBeVisible();
    click(screen.getByRole("button", { name: "Hide details" }));
    expect(screen.getByText("Run check 1")).toBeVisible();
    expect(screen.getByRole("button", { name: "Show details" })).toHaveAttribute("aria-expanded", "false");
  });

  it("refreshes operations in retained fixed pages with original opaque cursors", async () => {
    let revision = "1";
    const loadTimeline = vi.fn(({ cursor }) => Promise.resolve(timelinePage(cursor ? [operation("1", revision === "1" ? "running" : "failed", revision)] : [event({ id: "newest", sequence: "90", content: "Newest answer" })], cursor ? null : "opaque-original-window")));
    const api = actions({ loadTimeline });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Load older activity" }));
    await screen.findByText("Running");
    revision = "2";
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    expect(await screen.findByText("Failed")).toBeVisible();
    expect(loadTimeline.mock.calls.map(([request]) => request.cursor)).toEqual([null, "opaque-original-window", null, "opaque-original-window"]);
    expect(screen.getAllByText("Run check 1")).toHaveLength(1);
  });

  it("refreshes an older operation after its in-flight page resolves without stale status or duplicate rows", async () => {
    let resolveOlder!: (page: ReturnType<typeof timelinePage>) => void;
    let olderCalls = 0;
    const loadTimeline = vi.fn(({ cursor }) => {
      if (!cursor) return Promise.resolve(timelinePage([event({ id: "90", sequence: "90", content: "newest" })], "fixed-window"));
      olderCalls += 1;
      return olderCalls === 1 ? new Promise<ReturnType<typeof timelinePage>>(resolve => { resolveOlder = resolve; }) : Promise.resolve(timelinePage([operation("1", "failed", "2")], null));
    });
    const api = actions({ loadTimeline });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Load older activity" }));
    await waitFor(() => expect(olderCalls).toBe(1));
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    await act(async () => resolveOlder(timelinePage([operation("1", "running")], null)));
    expect(await screen.findByText("Failed")).toBeVisible();
    expect(screen.queryByText("Running")).not.toBeInTheDocument();
    expect(screen.getAllByText("Run check 1")).toHaveLength(1);
  });

  it("retains original operation pages and open details across conversation mounts", async () => {
    const viewStates = new Map<string, TimelineViewState>();
    let revision = "1";
    const loadTimeline = vi.fn(({ cursor }) => Promise.resolve(timelinePage(cursor ? [operation("1", revision === "1" ? "running" : "failed", revision)] : [event({ id: "90", sequence: "90", content: "newest" })], cursor ? null : "opaque-window")));
    const loadEventDetail = vi.fn().mockImplementation(() => Promise.resolve({ id: "1", content: "Run check 1", contentBytes: "11", truncated: false, operation: { title: "Run check 1", status: "failed", input: "check", output: `output ${revision}`, error: null, context: null, durationMs: null, exitCode: null, truncated: false, conflicted: false, detailRevision: revision } }));
    const api = actions({ loadTimeline, loadEventDetail });
    const mount = (id: string) => ({ conversation: conversation({ id }), refreshVersion: 0, actions: api, viewStates });
    const view = renderTimeline(mount("a"));
    click(await screen.findByRole("button", { name: "Load older activity" }));
    click(await screen.findByRole("button", { name: "Show details" }));
    await screen.findByText("output 1");
    view.rerender(mount("b"));
    await screen.findByText("newest");
    revision = "2";
    view.rerender(mount("a"));
    expect(await screen.findByText("Failed")).toBeVisible();
    expect(await screen.findByText("output 2")).toBeVisible();
    expect(screen.getByRole("button", { name: "Hide details" })).toHaveAttribute("aria-expanded", "true");
    expect(loadTimeline.mock.calls.at(-1)?.[0].cursor).toBe("opaque-window");
  });

  it("keeps loaded older operation windows fixed and reports a genuine gap when newest history advances", async () => {
    let newestSequence = 90;
    const loadTimeline = vi.fn(({ cursor }) => Promise.resolve(timelinePage(cursor ? [operation("1", "running")] : [event({ id: String(newestSequence), sequence: String(newestSequence), content: `newest ${newestSequence}` })], cursor ? "oldest-fixed" : `window-${newestSequence}`)));
    const api = actions({ loadTimeline });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Load older activity" }));
    await screen.findByText("Running");
    newestSequence = 180;
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    await screen.findByText("newest 180");
    await waitFor(() => expect(loadTimeline).toHaveBeenCalledTimes(4));
    expect(loadTimeline.mock.calls.at(-1)?.[0].cursor).toBe("window-90");
    expect(screen.getByRole("button", { name: "Reload newest history" })).toBeVisible();
    expect(screen.getByText("Running")).toBeVisible();
    click(screen.getByRole("button", { name: "Load older activity" }));
    await waitFor(() => expect(loadTimeline.mock.calls.at(-1)?.[0].cursor).toBe("oldest-fixed"));
  });

  it("finishes refreshing retained operations when another older page is requested mid-refresh", async () => {
    let revision = "1";
    let resolveRefresh!: (page: ReturnType<typeof timelinePage>) => void;
    let pause = false;
    const loadTimeline = vi.fn(({ cursor }) => {
      if (!cursor) return Promise.resolve(timelinePage([event({ id: "90", sequence: "90", content: "newest" })], "first"));
      const page = timelinePage([operation(cursor === "first" ? "20" : cursor === "second" ? "10" : "1", revision === "1" ? "running" : "failed", revision)], cursor === "first" ? "second" : cursor === "second" ? "third" : null);
      if (pause && cursor === "first") {
        pause = false;
        return new Promise<ReturnType<typeof timelinePage>>(resolve => { resolveRefresh = resolve; });
      }
      return Promise.resolve(page);
    });
    const api = actions({ loadTimeline });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Load older activity" }));
    await screen.findByText("Run check 20");
    click(screen.getByRole("button", { name: "Load older activity" }));
    await screen.findByText("Run check 10");
    revision = "2";
    pause = true;
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    await waitFor(() => expect(resolveRefresh).toBeTypeOf("function"));
    click(screen.getByRole("button", { name: "Load older activity" }));
    await act(async () => resolveRefresh(timelinePage([operation("20", "failed", "2")], "second")));
    await screen.findByText("Run check 1");
    await waitFor(() => expect(screen.queryAllByText("Running")).toHaveLength(0));
    expect(screen.getAllByText("Failed")).toHaveLength(3);
  });

  it("refreshes at most four retained older pages and fences a reset during their read", async () => {
    let refresh = false;
    let finish!: (page: ReturnType<typeof timelinePage>) => void;
    const loadTimeline = vi.fn(({ cursor }) => {
      if (refresh && cursor === "opaque-2") return new Promise<ReturnType<typeof timelinePage>>(resolve => { finish = resolve; });
      const index = cursor ? Number(cursor.slice(7)) : 0;
      return Promise.resolve(timelinePage([operation(String(90 - index), "running")], `opaque-${index + 1}`));
    });
    const api = actions({ loadTimeline });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    await screen.findByText("Run check 90");
    for (let index = 1; index <= 5; index += 1) {
      click(screen.getByRole("button", { name: "Load older activity" }));
      await screen.findByText(`Run check ${90 - index}`);
    }
    expect(screen.queryByText("Run check 89")).not.toBeInTheDocument();
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    await waitFor(() => expect(loadTimeline).toHaveBeenCalledTimes(11));
    expect(loadTimeline.mock.calls.slice(-5).map(([request]) => request.cursor)).toEqual([null, "opaque-2", "opaque-3", "opaque-4", "opaque-5"]);
    refresh = true;
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 2, actions: api });
    await waitFor(() => expect(finish).toBeTypeOf("function"));
    click(screen.getByRole("button", { name: "Reload newest history" }));
    await act(async () => finish(timelinePage([operation("88", "failed", "2")], "opaque-3")));
    expect(screen.queryByText("Failed")).not.toBeInTheDocument();
    expect(screen.getAllByText("Running")).toHaveLength(1);
  });

  it("publishes a new actionable approval even when a retained history refresh rejects", async () => {
    let refresh = false;
    const loadTimeline = vi.fn(({ cursor }) => {
      if (cursor) return refresh ? Promise.reject(new Error("Older history unavailable")) : Promise.resolve(timelinePage([operation("1", "running")], null));
      return Promise.resolve({ ...timelinePage([event({ id: "90", sequence: "90", content: "newest" })], "retained-window"), approvals: refresh ? [{ id: "new-approval", runId: "run-1", agentId: "root", provider: "codex" as const, operation: "Run checks", scope: "One action", status: "pending" as const, responsePending: false, agentPath: ["Root"], agentPathTruncated: false }] : [] });
    });
    const api = actions({ loadTimeline });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Load older activity" }));
    await screen.findByText("Running");
    refresh = true;
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    expect(await screen.findByRole("alert")).toHaveTextContent("Older history unavailable");
    expect(screen.getByRole("button", { name: "Review Run checks" })).toBeEnabled();
    expect(screen.getByText("Running")).toBeVisible();
  });

  it.each([
    { kind: "lifecycle", presentation: "normal", truncated: false, compact: true },
    { kind: "lifecycle", presentation: "failure", truncated: false, compact: false },
    { kind: "lifecycle", presentation: "notice", truncated: false, compact: false },
    { kind: "lifecycle", presentation: "normal", truncated: true, compact: false },
    { kind: "progress", presentation: "normal", truncated: false, compact: false },
  ] as const)("classifies $kind/$presentation truncated=$truncated without losing content", ({ kind, presentation, truncated, compact }) => {
    const api = actions();
    render(() => <TimelineEntry item={event({ id: "entry", sequence: "1", kind, presentation, truncated, role: null, content: "Canonical lifecycle text" })} actions={api} />);
    const article = screen.getByRole("article");
    expect(article.classList.contains("compact-lifecycle")).toBe(compact);
    expect(article).toHaveTextContent("Codex");
    expect(article).toHaveTextContent("Canonical lifecycle text");
    expect(article).toHaveAccessibleName(`Codex ${presentation === "failure" ? "failure" : presentation === "notice" ? "notice" : kind === "progress" ? "progress" : "run lifecycle"}`);
    expect(api.loadEventDetail).not.toHaveBeenCalled();
    if (truncated) {
      expect(screen.getByText("Preview truncated.")).toBeVisible();
      click(screen.getByRole("button", { name: "Show full run lifecycle" }));
      expect(api.loadEventDetail).toHaveBeenCalledWith({ eventId: "entry" });
    }
  });
  it("restores older pages, the visible row offset and expanded groups across keyed conversation mounts", async () => {
    const viewStates = new Map<string, TimelineViewState>();
    let newestReads = 0;
    const api = actions({ loadTimeline: vi.fn(({ cursor }) => {
      if (!cursor) newestReads += 1;
      return Promise.resolve(timelinePage(cursor
      ? [event({ id: "old", sequence: "1", content: "older reading" })]
      : [event({ id: "new", sequence: "2", content: "new reading" }), event({ id: "tool", sequence: "3", kind: "tool", content: "expanded output" }),
        ...(newestReads >= 3 ? [event({ id: "arrived", sequence: "4", content: "output while away" })] : [])], cursor ? null : "older"));
    }) });
    const offset = vi.spyOn(HTMLElement.prototype, "offsetTop", "get").mockImplementation(function (this: HTMLElement) {
      return this.dataset.timelineId === "old" ? 20 : this.dataset.timelineId === "new" ? 200 : 400;
    });
    const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(100);
    const scrollHeight = vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(1000);
    const mount = (id: string) => ({ conversation: conversation({ id }), refreshVersion: 0, actions: api, viewStates });
    const view = renderTimeline(mount("a"));
    await screen.findByText("new reading");
    click(screen.getByRole("button", { name: "Load older activity" }));
    await screen.findByText("older reading");
    click(screen.getByRole("button", { name: /Show tool activity/ }));
    const box = screen.getByLabelText("Conversation activity");
    box.scrollTop = 225;
    scroll(box);
    view.rerender(mount("b"));
    expect(viewStates.get("a")?.anchor?.id).toBe("new");
    await screen.findByText("new reading");
    view.rerender(mount("a"));
    await screen.findByText("output while away");
    await waitFor(() => expect(screen.getByLabelText("Conversation activity").scrollTop).toBe(225));
    expect(screen.getByText("older reading")).toBeVisible();
    expect(screen.getByText("expanded output")).toBeVisible();
    expect(screen.getByRole("button", { name: "Jump to latest" })).toBeVisible();
    expect(api.loadTimeline).toHaveBeenCalledTimes(5);
    offset.mockRestore(); height.mockRestore(); scrollHeight.mockRestore();
  });

  it("retains only ten recent conversation views and does not cache approvals", async () => {
    const viewStates = new Map<string, TimelineViewState>();
    const api = actions();
    const mount = (id: string) => ({ conversation: conversation({ id }), refreshVersion: 0, actions: api, viewStates });
    const view = renderTimeline(mount("0"));
    for (let index = 1; index <= 12; index += 1) {
      await screen.findByText("I found it");
      view.rerender(mount(String(index)));
    }
    await screen.findByText("I found it");
    expect(viewStates.size).toBe(10);
    expect(viewStates.has("0")).toBe(false);
    expect(viewStates.has("11")).toBe(true);
    expect(viewStates.get("11")).not.toHaveProperty("approvals");
  });

  it("follows fresh output on return and never presents retained approvals before the fresh read", async () => {
    const viewStates = new Map<string, TimelineViewState>();
    let resolveReturn!: (page: ReturnType<typeof timelinePage>) => void;
    const returned = new Promise<ReturnType<typeof timelinePage>>((resolve) => { resolveReturn = resolve; });
    const api = actions({ loadTimeline: vi.fn()
      .mockResolvedValueOnce({ ...timelinePage([event({ id: "first", sequence: "1", content: "first output" })], null),
        approvals: [{ id: "approval", runId: "run-1", agentId: "root", provider: "codex", agentPath: ["Root"], agentPathTruncated: false, operation: "Old approval", scope: "One", status: "pending", responsePending: false }] })
      .mockResolvedValueOnce(timelinePage([], null))
      .mockReturnValueOnce(returned) });
    const height = vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockImplementation(() => screen.queryByText("fresh output") ? 2000 : 1000);
    const mount = (id: string) => ({ conversation: conversation({ id }), refreshVersion: 0, actions: api, viewStates });
    const view = renderTimeline(mount("a"));
    await screen.findByRole("button", { name: "Review Old approval" });
    view.rerender(mount("b"));
    await screen.findByText("No activity yet.");
    view.rerender(mount("a"));
    expect(screen.getByText("first output")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Review Old approval" })).not.toBeInTheDocument();
    await act(async () => resolveReturn(timelinePage([event({ id: "fresh", sequence: "2", content: "fresh output" })], null)));
    expect(screen.getByLabelText("Conversation activity").scrollTop).toBe(2000);
    expect(screen.queryByRole("button", { name: "Jump to latest" })).not.toBeInTheDocument();
    height.mockRestore();
  });

  it("ignores a departed mount's late read without overwriting the retained view", async () => {
    const viewStates = new Map<string, TimelineViewState>();
    let resolveLate!: (page: ReturnType<typeof timelinePage>) => void;
    const late = new Promise<ReturnType<typeof timelinePage>>((resolve) => { resolveLate = resolve; });
    let aReads = 0;
    const api = actions({ loadTimeline: vi.fn(({ conversationId }) => {
      if (conversationId === "a" && ++aReads === 2) return late;
      return Promise.resolve(timelinePage([event({ id: conversationId, sequence: "1", content: `${conversationId} current` })], null));
    }) });
    const mount = (id: string, version = 0) => ({ conversation: conversation({ id }), refreshVersion: version, actions: api, viewStates });
    const view = renderTimeline(mount("a"));
    await screen.findByText("a current");
    view.rerender(mount("a", 1));
    await waitFor(() => expect(aReads).toBe(2));
    view.rerender(mount("b"));
    await screen.findByText("b current");
    await act(async () => resolveLate(timelinePage([event({ id: "late", sequence: "2", content: "late output" })], null)));
    view.rerender(mount("a"));
    await screen.findByText("a current");
    expect(screen.queryByText("late output")).not.toBeInTheDocument();
    expect(viewStates.get("a")?.newestItems[0]?.id).toBe("a");
  });

  it("keeps a missing reading anchor honest and recoverable without fetching extra pages", async () => {
    const viewStates = new Map<string, TimelineViewState>();
    const api = actions({ loadTimeline: vi.fn()
      .mockResolvedValueOnce(timelinePage([event({ id: "gone", sequence: "1", content: "original reading" })], "older"))
      .mockResolvedValueOnce(timelinePage([], null))
      .mockResolvedValueOnce(timelinePage([event({ id: "latest", sequence: "500", content: "latest reading" })], "new-older")) });
    const height = vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(1000);
    const mount = (id: string) => ({ conversation: conversation({ id }), refreshVersion: 0, actions: api, viewStates });
    const view = renderTimeline(mount("a"));
    await screen.findByText("original reading");
    const box = screen.getByLabelText("Conversation activity");
    box.scrollTop = 20;
    scroll(box);
    view.rerender(mount("b"));
    await screen.findByText("No activity yet.");
    view.rerender(mount("a"));
    await screen.findByText("latest reading");
    expect(screen.getByText("Some history is outside this bounded view.")).toBeVisible();
    expect(screen.getByRole("button", { name: "Jump to latest" })).toBeVisible();
    click(screen.getByRole("button", { name: "Jump to latest" }));
    expect(screen.getByLabelText("Conversation activity").scrollTop).toBe(1000);
    expect(api.loadTimeline).toHaveBeenCalledTimes(3);
    height.mockRestore();
  });

  it("keeps activity disclosure through older-page joins", async () => {
    const api = actions({ loadTimeline: vi.fn()
      .mockResolvedValueOnce(timelinePage([event({ id: "t2", sequence: "2", kind: "tool", content: "newer tool", truncated: true })], "older"))
      .mockResolvedValueOnce(timelinePage([event({ id: "t1", sequence: "1", kind: "tool", content: "older tool" })], null)) });
    const view = renderTimeline({ conversation: conversation({ runStatus: "completed" }), refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: /Show tool activity/i }));
    click(screen.getByRole("button", { name: "Show details" }));
    expect(await screen.findByText("Complete bounded tool output")).toBeVisible();
    expect(api.loadEventDetail).toHaveBeenCalledExactlyOnceWith({ eventId: "t2" });
    click(screen.getByRole("button", { name: "Load older activity" }));
    expect(await screen.findByText("older tool")).toBeVisible();
    expect(screen.getByText("Complete bounded tool output")).toBeVisible();
    expect(screen.getByRole("button", { name: "Hide details" })).toHaveAttribute("aria-expanded", "true");
    expect(api.loadEventDetail).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: /Hide tool activity/i })).toHaveAttribute("aria-expanded", "true");
    expect(view.container.querySelectorAll("[data-timeline-id]")).toHaveLength(2);
  });
  it("renders assistant and user Markdown with exact source copy and honest feedback", async () => {
    const content = "## Result\n\n- passes\n\n| Check | Result |\n| - | - |\n| Build | good |\n\n```rust\nlet n = 1;\n```";
    const userContent = "    indented code\n\n## My **request**\n\n- inspect\n\nfirst line\nsecond line\n";
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    const api = actions({ loadTimeline: vi.fn().mockResolvedValue(timelinePage([
      event({ id: "user", sequence: "1", role: "user", content: userContent }),
      event({ id: "answer", sequence: "2", content }),
    ], null)) });
    renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    expect(await screen.findByRole("heading", { name: "Result" })).toBeVisible();
    expect(screen.getByRole("table")).toHaveTextContent("Buildgood");
    expect(screen.getByText("passes").closest("li")).not.toBeNull();
    const user = screen.getByRole("article", { name: "You message" });
    expect(within(user).getByRole("heading", { name: "My request" })).toBeVisible();
    expect(within(user).getByText("request").tagName).toBe("STRONG");
    expect(within(user).getByRole("listitem")).toHaveTextContent("inspect");
    expect(user.querySelector("pre code")?.textContent).toBe("indented code\n");
    expect(user).not.toHaveTextContent("Codex");
    const copy = within(user).getByRole("button", { name: "Copy message" });
    expect(user.querySelector("header")).toContainElement(copy);
    expect(copy).toHaveAttribute("title", "Copy message");
    expect(copy.querySelector("svg")).not.toBeNull();
    expect(user.querySelector(".entry-actions")).toBeNull();
    click(copy);
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(userContent));
    const assistant = screen.getByRole("article", { name: "Codex assistant message" });
    click(within(assistant).getByRole("button", { name: "Copy message" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(content));
    expect(await within(assistant).findByText("Copied")).toBeVisible();
    writeText.mockRejectedValueOnce(new Error("clipboard unavailable"));
    click(within(assistant).getByRole("button", { name: "Copy code" }));
    expect(await screen.findByText("Could not copy. Try again.")).toBeVisible();
    expect(writeText).toHaveBeenLastCalledWith("let n = 1;\n");
  });

  it("names each item's AI without the conversation's title, which the header shows", async () => {
    const api = actions({ loadTimeline: vi.fn().mockResolvedValue(timelinePage([
      event({ id: "answer", sequence: "1", content: "Done" }),
      event({ id: "tool", sequence: "2", kind: "tool", role: null, content: "12 files" }),
    ], null)) });
    renderTimeline({ conversation: conversation({ title: "Evaluation rows shift after rescore" }), refreshVersion: 0, actions: api });
    const answer = await screen.findByRole("article", { name: "Codex assistant message" });
    expect(answer.querySelector("header")).toHaveTextContent(/^Codex/);
    expect(document.querySelector(".timeline-list")).not.toHaveTextContent("Evaluation rows shift after rescore");
  });

  it("keeps the messages' Copy buttons one Tab stop, the arrow keys moving between them", async () => {
    const api = actions({ loadTimeline: vi.fn().mockResolvedValue(timelinePage([
      event({ id: "one", sequence: "1", role: "user", content: "First" }),
      event({ id: "two", sequence: "2", content: "Second" }),
      event({ id: "three", sequence: "3", content: "Third" }),
    ], null)) });
    renderTimeline({ conversation: conversation(), refreshVersion: 0, actions: api });
    await screen.findByText("Third");
    await settle();
    const copies = () => screen.getAllByRole("button", { name: "Copy message" });
    // The newest message's is the one Tab reaches.
    await waitFor(() => expect(copies().map((copy) => copy.getAttribute("tabindex"))).toEqual(["-1", "-1", "0"]));
    copies()[2]!.focus();
    fireEvent.keyDown(copies()[2]!, { key: "ArrowUp" });
    expect(copies()[1]).toHaveFocus();
    await waitFor(() => expect(copies().map((copy) => copy.getAttribute("tabindex"))).toEqual(["-1", "0", "-1"]));
    fireEvent.keyDown(copies()[1]!, { key: "Home" });
    expect(copies()[0]).toHaveFocus();
    fireEvent.keyDown(copies()[0]!, { key: "End" });
    expect(copies()[2]).toHaveFocus();
    fireEvent.keyDown(copies()[2]!, { key: "ArrowDown" });
    expect(copies()[2]).toHaveFocus();
  });

  it("copies only the disclosed preview until complete bounded detail has loaded", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    const api = actions({ loadTimeline: vi.fn().mockResolvedValue(timelinePage([
      event({ id: "preview", sequence: "1", content: "preview", truncated: true }),
    ], null)), loadEventDetail: vi.fn().mockResolvedValue({ id: "preview", content: "complete message", operation: null, contentBytes: "16", truncated: false }) });
    renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Copy preview" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("preview"));
    expect(api.loadEventDetail).not.toHaveBeenCalled();
    click(screen.getByRole("button", { name: "Show full message" }));
    click(await screen.findByRole("button", { name: "Copy message" }));
    await waitFor(() => expect(writeText).toHaveBeenLastCalledWith("complete message"));
  });

  it("groups adjacent activity by run, agent and provider and preserves disclosure while streaming", async () => {
    const activity = [
      event({ id: "t1", sequence: "1", kind: "tool", content: "first output" }),
      event({ id: "t2", sequence: "2", kind: "progress", content: "progress output" }),
      event({ id: "m", sequence: "3", content: "answer" }),
      event({ id: "t3", sequence: "4", kind: "tool" }),
      event({ id: "t4", sequence: "5", kind: "tool", runId: "other-run" }),
      event({ id: "t5", sequence: "6", kind: "tool", runId: "other-run", agentId: "reviewer" }),
      event({ id: "t6", sequence: "7", kind: "tool", runId: "other-run", agentId: "reviewer", provider: "claude" }),
    ];
    const api = actions({ loadTimeline: vi.fn()
      .mockResolvedValueOnce(timelinePage(activity, null))
      .mockResolvedValueOnce(timelinePage(activity.map((item) => item.id === "t2" ? { ...item, content: "updated progress" } : item), null)) });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    const groups = await screen.findAllByRole("button", { name: /Show tool activity/i });
    expect(groups).toHaveLength(5);
    expect(screen.queryByText("first output")).not.toBeInTheDocument();
    click(groups[0]!);
    expect(screen.getByText("first output")).toBeVisible();
    expect(screen.getByText("progress output")).toBeVisible();
    expect(view.container.querySelector('[data-timeline-id="t2"]')).not.toBeNull();
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    expect(await screen.findByText("updated progress")).toBeVisible();
    expect(screen.getByRole("button", { name: /Hide tool activity/i })).toHaveAttribute("aria-expanded", "true");
  });

  it("keeps authoritative failures and legacy notices visible and excludes telemetry", async () => {
    const api = actions({ loadTimeline: vi.fn().mockResolvedValue(timelinePage([
      event({ id: "tool", sequence: "1", kind: "tool" }),
      event({ id: "notice", sequence: "2", kind: "diagnostic", presentation: "notice", content: "Failed is just legacy text" }),
      event({ id: "failure", sequence: "3", kind: "diagnostic", presentation: "failure", content: "Connection closed unexpectedly" }),
      event({ id: "telemetry", sequence: "4", kind: "diagnostic", presentation: "telemetry", content: "private protocol noise" }),
      event({ id: "tool2", sequence: "5", kind: "tool" }),
    ], null)) });
    renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    expect(await screen.findByRole("article", { name: "Codex notice" })).not.toHaveClass("failure");
    expect(screen.getByRole("article", { name: "Codex failure" })).toHaveClass("failure");
    expect(screen.queryByText("private protocol noise")).not.toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: /Show tool activity/i })).toHaveLength(2);
  });

  it("suspends following after an upward scroll near the bottom during an in-flight read", async () => {
    let finish!: (page: ReturnType<typeof timelinePage>) => void;
    const api = actions({ loadTimeline: vi.fn()
      .mockResolvedValueOnce(timelinePage([event({ id: "first", sequence: "1" })], null))
      .mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; })) });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    await screen.findByText("Done");
    const box = screen.getByLabelText("Conversation activity");
    Object.defineProperty(box, "scrollHeight", { configurable: true, value: 200 });
    Object.defineProperty(box, "clientHeight", { configurable: true, value: 50 });
    box.scrollTop = 150;
    scroll(box);
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    await waitFor(() => expect(api.loadTimeline).toHaveBeenCalledTimes(2));
    box.scrollTop = 140;
    scroll(box);
    await act(async () => finish(timelinePage([event({ id: "first", sequence: "1", content: "updated" })], null)));
    expect(box.scrollTop).toBe(140);
    click(screen.getByRole("button", { name: "Jump to latest" }));
    expect(box.scrollTop).toBe(200);
    expect(screen.queryByRole("button", { name: "Jump to latest" })).not.toBeInTheDocument();
    // The button goes away under the focus; the focus moves to the conversation, not the page.
    expect(document.activeElement).toBe(box);
    expect(box).toHaveAttribute("role", "log");
  });

  it("hides Jump to latest when viewport resizing clamps the reader to the bottom", async () => {
    renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: actions({ loadTimeline: vi.fn().mockResolvedValue(timelinePage([event({ id: "one", sequence: "1" })], null)) }) });
    await screen.findByText("Done");
    const box = screen.getByLabelText("Conversation activity");
    Object.defineProperty(box, "scrollHeight", { configurable: true, value: 500 });
    Object.defineProperty(box, "clientHeight", { configurable: true, value: 100 });
    box.scrollTop = 400;
    scroll(box);
    box.scrollTop = 300;
    scroll(box);
    expect(screen.getByRole("button", { name: "Jump to latest" })).toBeVisible();
    Object.defineProperty(box, "clientHeight", { configurable: true, value: 250 });
    box.scrollTop = 250;
    scroll(box);
    expect(screen.queryByRole("button", { name: "Jump to latest" })).not.toBeInTheDocument();
  });

  it("coalesces streamed newest-page invalidations into one in-flight read and one follow-up", async () => {
    const resolvers: Array<(page: ReturnType<typeof timelinePage>) => void> = [];
    let inFlight = 0;
    let maxInFlight = 0;
    const loadTimeline = vi.fn(() => {
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      return new Promise<ReturnType<typeof timelinePage>>((resolve) => {
        resolvers.push((page) => { inFlight -= 1; resolve(page); });
      });
    });
    const api = actions({ loadTimeline });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    for (let version = 1; version <= 100; version += 1) {
      view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: version, actions: api });
    }
    await waitFor(() => expect(loadTimeline).toHaveBeenCalledTimes(1));
    expect(maxInFlight).toBe(1);

    await act(async () => resolvers[0]!(timelinePage([event({ id: "old", sequence: "1", content: "old" })], null)));
    await waitFor(() => expect(loadTimeline).toHaveBeenCalledTimes(2));
    expect(maxInFlight).toBe(1);
    await act(async () => resolvers[1]!(timelinePage([event({ id: "latest", sequence: "2", content: "latest" })], null)));
    expect(await screen.findByText("latest")).toBeVisible();
    expect(loadTimeline).toHaveBeenCalledTimes(2);
  });



  it("renders canonical roles, provider labels, and collapsed detail", async () => {
    const api = actions();
    renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });

    expect(await screen.findByRole("article", { name: "You message" })).toHaveTextContent("Please inspect this");
    expect(screen.getByRole("article", { name: "Claude assistant message" })).toHaveTextContent("I found it");
    expect(screen.queryByText("Agent activity")).not.toBeInTheDocument();
    expect(api.loadEventDetail).not.toHaveBeenCalled();

    click(screen.getByRole("button", { name: /Show tool activity/i }));
    click(screen.getByRole("button", { name: "Show details" }));
    expect(await screen.findByText("Complete bounded tool output")).toBeVisible();
    expect(api.loadEventDetail).toHaveBeenCalledWith({ eventId: "tool-1" });
    click(screen.getByRole("button", { name: "Hide details" }));
    expect(screen.queryByText("Complete bounded tool output")).not.toBeInTheDocument();
    click(screen.getByRole("button", { name: "Show details" }));
    expect(await screen.findByText("Complete bounded tool output")).toBeVisible();
    expect(api.loadEventDetail).toHaveBeenCalledTimes(2);
  });




  it("prepends cursor pages and merges a live newest-page refresh by durable ID", async () => {
    const loadTimeline = vi.fn()
      .mockResolvedValueOnce({
        items: [event({ id: "e2", sequence: "2", content: "second" })],
        nextCursor: "older",
        approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null,
      })
      .mockResolvedValueOnce({
        items: [event({ id: "e1", sequence: "1", role: "user", content: "first" })],
        nextCursor: null,
        approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null,
      })
      .mockResolvedValueOnce({
        items: [
          event({ id: "e2", sequence: "2", content: "second, updated" }),
          event({ id: "e3", sequence: "3", content: "third" }),
        ],
        nextCursor: "older",
        approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null,
      });
    const api = actions({ loadTimeline });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    await screen.findByText("second");
    click(screen.getByRole("button", { name: "Load older activity" }));
    expect(await screen.findByText("first")).toBeVisible();

    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    expect(await screen.findByText("second, updated")).toBeVisible();
    expect(screen.getByText("third")).toBeVisible();
    expect(screen.getAllByRole("article", { name: "Codex assistant message" })).toHaveLength(2);
  });

  it("distinguishes progress, provider activity, lifecycle, and failures accessibly", async () => {
    const api = actions({
      loadTimeline: vi.fn().mockResolvedValue({
        items: [
          event({ id: "p", sequence: "1", kind: "progress", role: null, content: "Indexing" }),
          event({ id: "d", sequence: "2", kind: "diagnostic", role: null, content: "Provider protocol warning" }),
          event({ id: "l", sequence: "3", kind: "lifecycle", presentation: "failure", role: null, content: "Run failed: process exited" }),
        ],
        nextCursor: null, approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null,
      }),
    });
    renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });

    click(await screen.findByRole("button", { name: /Show progress/i }));
    expect(screen.getByRole("article", { name: "Codex progress" })).toHaveTextContent("Indexing");
    expect(screen.queryByRole("status", { name: "Codex progress" })).not.toBeInTheDocument();
    expect(screen.getByRole("article", { name: "Codex provider activity" })).toBeVisible();
    expect(screen.getByRole("article", { name: "Codex failure" })).toHaveTextContent("Run failed");
  });

  it("discloses bounded detail for every truncated event kind only on request", async () => {
    const items = [
      event({ id: "user", sequence: "1", role: "user", content: "Long user preview", truncated: true }),
      event({ id: "assistant", sequence: "2", content: "Long assistant preview", truncated: true }),
      event({ id: "progress", sequence: "3", kind: "progress", role: null, content: "Long progress preview", truncated: true }),
      event({ id: "diagnostic", sequence: "4", kind: "diagnostic", role: null, content: "Long diagnostic preview", truncated: true }),
      event({ id: "lifecycle", sequence: "5", kind: "lifecycle", role: null, content: "Long lifecycle preview", truncated: true }),
    ];
    const loadEventDetail = vi.fn(({ eventId }: { eventId: string }) => Promise.resolve({
      id: eventId, content: `Full ${eventId} detail`, operation: null, contentBytes: "2000", truncated: false,
    }));
    const api = actions({
      loadTimeline: vi.fn().mockResolvedValue({ items, nextCursor: null, approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null }),
      loadEventDetail,
    });
    renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });

    const user = await screen.findByRole("article", { name: "You message" });
    click(screen.getByRole("button", { name: /Show progress/i }));
    const assistant = screen.getByRole("article", { name: "Codex assistant message" });
    const progress = screen.getByRole("article", { name: "Codex progress" });
    const diagnostic = screen.getByRole("article", { name: "Codex provider activity" });
    const lifecycle = screen.getByRole("article", { name: "Codex run lifecycle" });
    expect(loadEventDetail).not.toHaveBeenCalled();
    expect(within(user).getByText("Preview truncated.")).toBeVisible();

    click(within(user).getByRole("button", { name: "Show full message" }));
    click(within(assistant).getByRole("button", { name: "Show full message" }));
    click(within(progress).getByRole("button", { name: "Show full progress" }));
    click(within(diagnostic).getByRole("button", { name: "Show full provider activity" }));
    click(within(lifecycle).getByRole("button", { name: "Show full run lifecycle" }));
    expect(await screen.findByText("Full user detail")).toBeVisible();
    expect(screen.getByText("Full progress detail")).toBeVisible();
    expect(screen.getByText("Full diagnostic detail")).toBeVisible();
    expect(loadEventDetail.mock.calls.map(([request]) => request.eventId)).toEqual([
      "user", "assistant", "progress", "diagnostic", "lifecycle",
    ]);
  });

  it("invalidates expanded detail when streamed content grows under the same event ID", async () => {
    const loadTimeline = vi.fn()
      .mockResolvedValueOnce(timelinePage([event({ id: "stream", sequence: "1", content: "preview one", operation: null, contentBytes: "100", truncated: true })], null))
      .mockResolvedValueOnce(timelinePage([event({ id: "stream", sequence: "1", content: "preview two", operation: null, contentBytes: "200", truncated: true })], null));
    const loadEventDetail = vi.fn()
      .mockResolvedValueOnce({ id: "stream", content: "full one", operation: null, contentBytes: "100", truncated: false })
      .mockResolvedValueOnce({ id: "stream", content: "full two", operation: null, contentBytes: "200", truncated: false });
    const api = actions({ loadTimeline, loadEventDetail });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Show full message" }));
    expect(await screen.findByText("full one")).toBeVisible();

    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    expect(await screen.findByText("preview two")).toBeVisible();
    expect(screen.queryByText("full one")).not.toBeInTheDocument();
    expect(loadEventDetail).toHaveBeenCalledTimes(1);

    click(screen.getByRole("button", { name: "Show full message" }));
    expect(await screen.findByText("full two")).toBeVisible();
    expect(loadEventDetail).toHaveBeenCalledTimes(2);
  });

  it("decides newest auto-scroll stickiness when the refresh commits", async () => {
    let resolveRefresh!: (page: ReturnType<typeof timelinePage>) => void;
    const refresh = new Promise<ReturnType<typeof timelinePage>>((resolve) => { resolveRefresh = resolve; });
    const loadTimeline = vi.fn()
      .mockResolvedValueOnce(timelinePage([event({ id: "one", sequence: "1" })], null))
      .mockImplementationOnce(() => refresh);
    const api = actions({ loadTimeline });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    await screen.findByText("Done");
    const activity = screen.getByLabelText("Conversation activity");
    Object.defineProperty(activity, "scrollHeight", { configurable: true, value: 200 });
    Object.defineProperty(activity, "clientHeight", { configurable: true, value: 50 });
    activity.scrollTop = 150;

    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    activity.scrollTop = 20;
    await act(async () => resolveRefresh(timelinePage([event({ id: "two", sequence: "2", content: "new" })], null)));
    await screen.findByText("new");
    expect(activity.scrollTop).toBe(20);
  });

  it("bounds the live timeline window even across oversized refreshes", async () => {
    const page = (start: number) => Array.from({ length: 1_000 }, (_, offset) => event({
      id: `event-${start + offset}`,
      sequence: String(start + offset),
      content: `event ${start + offset}`,
    }));
    const loadTimeline = vi.fn()
      .mockResolvedValueOnce({ items: page(1), nextCursor: "older-1", approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null })
      .mockResolvedValueOnce({ items: page(1_001), nextCursor: "older-2", approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: actions({ loadTimeline }) });
    await screen.findByText("event 1000");
    expect(view.container.querySelectorAll("[data-timeline-id]").length).toBeLessThanOrEqual(80);

    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: actions({ loadTimeline }) });
    await screen.findByText("event 2000");
    expect(view.container.querySelectorAll("[data-timeline-id]").length).toBeLessThanOrEqual(80);
    expect(screen.queryByText("event 1")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Reload newest history" })).toBeVisible();
  });

  it("bounds explicitly loaded older pages and offers a newest-history reset", async () => {
    const page = (first: number, cursor: string | null) => timelinePage(
      Array.from({ length: 80 }, (_, offset) => event({
        id: `event-${first + offset}`,
        sequence: String(first + offset),
        content: `event ${first + offset}`,
      })),
      cursor,
    );
    const pages = [
      page(921, "cursor-1"), page(841, "cursor-2"), page(761, "cursor-3"),
      page(681, "cursor-4"), page(601, "cursor-5"), page(521, "cursor-6"),
    ];
    const loadTimeline = vi.fn()
      .mockImplementationOnce(() => Promise.resolve(pages[0]!))
      .mockImplementationOnce(() => Promise.resolve(pages[1]!))
      .mockImplementationOnce(() => Promise.resolve(pages[2]!))
      .mockImplementationOnce(() => Promise.resolve(pages[3]!))
      .mockImplementationOnce(() => Promise.resolve(pages[4]!))
      .mockImplementationOnce(() => Promise.resolve(pages[5]!));
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: actions({ loadTimeline }) });
    // With up to 400 rows, a role query computes the name and visibility of every row's buttons,
    // which took seconds, so this test finds its two buttons by their text.
    const button = (text: string) => screen.getByText(text, { selector: "button" });
    await screen.findByText("event 1000");
    for (const oldest of [841, 761, 681, 601, 521]) {
      click(button("Load older activity"));
      await screen.findByText(`event ${oldest}`);
    }

    expect(view.container.querySelectorAll("[data-timeline-id]").length).toBeLessThanOrEqual(400);
    click(button("Reload newest history"));
    expect(view.container.querySelectorAll("[data-timeline-id]").length).toBeLessThanOrEqual(80);
    expect(screen.queryByText("event 521")).not.toBeInTheDocument();
  });

  it("anchors an older prepend to its own commit while a live refresh waits behind it", async () => {
    let resolveOlder!: (page: ReturnType<typeof timelinePage>) => void;
    const older = new Promise<ReturnType<typeof timelinePage>>((resolve) => { resolveOlder = resolve; });
    let newestCalls = 0;
    const loadTimeline = vi.fn(({ cursor }: { cursor: string | null }) => {
      if (cursor) return older;
      newestCalls += 1;
      return Promise.resolve(timelinePage(
        newestCalls === 1
          ? [event({ id: "e2", sequence: "2", content: "second" })]
          : [event({ id: "e2", sequence: "2", content: "second" }), event({ id: "e3", sequence: "3", content: "third" })],
        "older",
      ));
    });
    const api = actions({ loadTimeline });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    await screen.findByText("second");
    const activity = screen.getByLabelText("Conversation activity");
    const anchor = viewRow(activity, "e2");
    Object.defineProperty(anchor, "offsetTop", {
      configurable: true,
      get: () => screen.queryByText("first") ? 90 : 50,
    });
    Object.defineProperty(activity, "scrollHeight", { configurable: true, value: 200 });
    Object.defineProperty(activity, "clientHeight", { configurable: true, value: 50 });
    activity.scrollTop = 25;

    click(screen.getByRole("button", { name: "Load older activity" }));
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    await waitFor(() => expect(loadTimeline).toHaveBeenCalledTimes(2));
    expect(screen.queryByText("third")).not.toBeInTheDocument();
    expect(activity.scrollTop).toBe(25);

    activity.scrollTop = 40;
    resolveOlder(timelinePage([event({ id: "e1", sequence: "1", role: "user", content: "first" })], null));
    await screen.findByText("first");
    expect(activity.scrollTop).toBe(80);
    expect(await screen.findByText("third")).toBeVisible();
  });

  it("ignores an older-page response after the user resets to newest history", async () => {
    let resolveOlder!: (page: ReturnType<typeof timelinePage>) => void;
    const older = new Promise<ReturnType<typeof timelinePage>>((resolve) => { resolveOlder = resolve; });
    let newestCalls = 0;
    const loadTimeline = vi.fn(({ cursor }: { cursor: string | null }) => {
      if (cursor) return older;
      newestCalls += 1;
      return Promise.resolve(timelinePage([
        event({ id: `new-${newestCalls}`, sequence: String(10 + newestCalls), content: `new ${newestCalls}` }),
      ], `older-${newestCalls}`));
    });
    const api = actions({ loadTimeline });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    await screen.findByText("new 1");
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    await screen.findByText("new 2");

    click(screen.getByRole("button", { name: "Load older activity" }));
    click(screen.getByRole("button", { name: "Reload newest history" }));
    await act(async () => resolveOlder(timelinePage([
      event({ id: "stale-old", sequence: "1", content: "stale older response" }),
    ], null)));

    expect(loadTimeline).toHaveBeenCalledTimes(3);
    expect(screen.queryByText("stale older response")).not.toBeInTheDocument();
    expect(screen.getByText("new 2")).toBeVisible();
  });

  it("preserves the visible scroll anchor when older activity is prepended", async () => {
    const loadTimeline = vi.fn()
      .mockResolvedValueOnce({
        items: [event({ id: "new", sequence: "2", content: "newer" })],
        nextCursor: "older", approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null,
      })
      .mockResolvedValueOnce({
        items: [event({ id: "old", sequence: "1", content: "older" })],
        nextCursor: null, approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null,
      });
    renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: actions({ loadTimeline }) });
    await screen.findByText("newer");
    const activity = screen.getByLabelText("Conversation activity");
    const anchor = viewRow(activity, "new");
    Object.defineProperty(anchor, "offsetTop", {
      configurable: true,
      get: () => screen.queryByText("older") ? 110 : 50,
    });
    activity.scrollTop = 25;

    click(screen.getByRole("button", { name: "Load older activity" }));

    await screen.findByText("older");
    expect(activity.scrollTop).toBe(85);
  });

  it("shows a canonical label path instead of the app-owned agent identifier", async () => {
    const api = actions({
      loadTimeline: vi.fn().mockResolvedValue({
        items: [], nextCursor: null,
        approvals: [{
          id: "approval", runId: "run-1", agentId: "reviewer", provider: "claude",
          agentPath: ["Root", "Reviewer"], agentPathTruncated: false,
          operation: "Edit file", scope: "One file", status: "pending", responsePending: false,
        }],
        approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null,
      }),
      loadApprovalDetail: vi.fn().mockResolvedValue({
        id: "approval", status: "pending", responsePending: false, operation: "Edit file", scope: "One file", input: null,
        details: { kind: "fileChange", changes: [{ path: "src/app.ts", change: { kind: "update", movePath: null } }], grantRoot: null, reason: null },
        questionCount: 0, truncated: false,
      }),
    });
    renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });

    expect(await screen.findByText("Root/Reviewer")).toBeVisible();
    expect(screen.queryByText("reviewer")).not.toBeInTheDocument();
  });





  it("mounts only the first 30 approval summaries and loads detail on explicit review", async () => {
    const first = Array.from({ length: 30 }, (_, index) => ({
      id: `approval-${index}`, runId: "run-1", agentId: "root", provider: "codex" as const,
      agentPath: ["Root"], agentPathTruncated: false,
      operation: `Action ${index}`, scope: "One action", status: "pending" as const, responsePending: false,
    }));
    const second = Array.from({ length: 30 }, (_, index) => ({
      ...first[index]!, id: `approval-${index + 30}`, operation: `Action ${index + 30}`,
    }));
    const api = actions({
      loadTimeline: vi.fn().mockResolvedValue({
        items: [], nextCursor: null, approvals: first, approvalsTruncated: true, activeCompaction: null, approvalsNextCursor: "approvals-2",
      }),
      loadApprovals: vi.fn().mockResolvedValue({ items: second, nextCursor: null }),
      loadApprovalDetail: vi.fn().mockResolvedValue({
        id: "approval-0", status: "pending", responsePending: false, agentPath: ["Root"], agentPathTruncated: false,
        operation: "Action 0", scope: "One action", input: null, details: null, questionCount: 0, truncated: false,
      }),
    });
    renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    await screen.findByRole("heading", { name: "Needs your response" });
    expect(document.querySelectorAll(".approval-card")).toHaveLength(30);
    expect(api.loadApprovalDetail).not.toHaveBeenCalled();
    expect(api.loadApprovalQuestions).not.toHaveBeenCalled();

    click(screen.getByRole("button", { name: "Review Action 0" }));
    await screen.findByRole("button", { name: "Allow Action 0" });
    expect(api.loadApprovalDetail).toHaveBeenCalledTimes(1);
    click(screen.getByRole("button", { name: "Load more approvals" }));
    await waitFor(() => expect(document.querySelectorAll(".approval-card")).toHaveLength(60));
    expect(api.loadApprovalDetail).toHaveBeenCalledTimes(1);
  });

  it("traverses every approval through a sliding four-page window and reloads the newest page", async () => {
    const approval = (index: number) => ({
      id: `approval-${index}`, runId: "run-1", agentId: "root", provider: "codex" as const,
      agentPath: ["Root"], agentPathTruncated: false,
      operation: `Action ${index}`, scope: "One action", status: "pending" as const, responsePending: false,
    });
    const all = Array.from({ length: 226 }, (_, index) => approval(index));
    const loadApprovals = vi.fn(({ cursor }: { cursor: string | null }) => {
      const offset = cursor === null ? 0 : Number(cursor);
      const nextOffset = Math.min(offset + 30, all.length);
      return Promise.resolve({
        items: all.slice(offset, nextOffset),
        nextCursor: nextOffset < all.length ? String(nextOffset) : null,
      });
    });
    const api = actions({
      loadTimeline: vi.fn().mockResolvedValue({
        items: [], nextCursor: null, approvals: all.slice(0, 30),
        approvalsTruncated: true, activeCompaction: null, approvalsNextCursor: "30",
      }),
      loadApprovals,
    });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });

    // Up to 120 cards, each with buttons: a role query would name every button on each page, which
    // took this test past 5 seconds on a loaded CI runner, so the pages' buttons are found by text.
    const button = async (text: string) => waitFor(() => {
      const found = [...document.querySelectorAll("button")].find((element) => element.textContent?.trim() === text);
      expect(found).toBeDefined();
      return found!;
    });
    for (let page = 1; page <= 7; page += 1) {
      click(await button("Load more approvals"));
      await waitFor(() => expect(loadApprovals).toHaveBeenCalledTimes(page));
      const lastIndex = Math.min((page + 1) * 30 - 1, 225);
      expect(await button(`Review Action ${lastIndex}`)).toBeVisible();
      expect(document.querySelectorAll(".approval-card").length).toBeLessThanOrEqual(120);
    }

    expect(screen.getByRole("button", { name: "Review Action 225" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Review Action 120" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Review Action 119" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Review Action 0" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Load more approvals" })).not.toBeInTheDocument();
    expect(loadApprovals.mock.calls.map(([request]) => request.cursor)).toEqual([
      "30", "60", "90", "120", "150", "180", "210",
    ]);
    click(screen.getByRole("button", { name: "Reload newest approvals" }));
    await waitFor(() => expect(loadApprovals).toHaveBeenLastCalledWith({
      conversationId: "conversation-1", cursor: null, limit: 30, kind: "pending",
    }));
    expect(await screen.findByRole("button", { name: "Review Action 0" })).toBeVisible();
    expect(document.querySelectorAll(".approval-card")).toHaveLength(30);

    for (let page = 1; page <= 7; page += 1) {
      click(await button("Load more approvals"));
      await waitFor(() => expect(loadApprovals).toHaveBeenCalledTimes(page + 8));
    }
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    await waitFor(() => expect(loadApprovals).toHaveBeenCalledTimes(18));
    expect(loadApprovals.mock.calls.slice(-3).map(([request]) => request.cursor)).toEqual(["30", "60", "90"]);
    expect(await screen.findByRole("button", { name: "Review Action 0" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Review Action 119" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Review Action 120" })).not.toBeInTheDocument();
    expect(document.querySelectorAll(".approval-card")).toHaveLength(120);
    click(screen.getByRole("button", { name: "Load more approvals" }));
    await waitFor(() => expect(loadApprovals).toHaveBeenCalledTimes(19));
    expect(loadApprovals.mock.calls.at(-1)?.[0].cursor).toBe("120");
    expect(await screen.findByRole("button", { name: "Review Action 149" })).toBeVisible();
  });

  it("ignores a stale approval page that resolves after a newer refresh", async () => {
    const first = { id: "first", runId: "run-1", agentId: "root", provider: "codex" as const, agentPath: ["Root"], agentPathTruncated: false, operation: "First", scope: "One", status: "pending" as const, responsePending: false };
    const stale = { ...first, id: "stale", operation: "Stale" };
    let resolvePage!: (value: { items: typeof stale[]; nextCursor: string | null }) => void;
    const page = new Promise<{ items: typeof stale[]; nextCursor: string | null }>((resolve) => { resolvePage = resolve; });
    const loadTimeline = vi.fn()
      .mockResolvedValueOnce({ items: [], nextCursor: null, approvals: [first], approvalsTruncated: true, activeCompaction: null, approvalsNextCursor: "older" })
      .mockResolvedValueOnce({ items: [], nextCursor: null, approvals: [first], approvalsTruncated: true, activeCompaction: null, approvalsNextCursor: "older" });
    const api = actions({ loadTimeline, loadApprovals: vi.fn(() => page) });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Load more approvals" }));
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    await waitFor(() => expect(loadTimeline).toHaveBeenCalledTimes(2));
    await act(async () => resolvePage({ items: [stale], nextCursor: null }));

    expect(screen.queryByRole("button", { name: "Review Stale" })).not.toBeInTheDocument();
  });

  it("preserves explicitly disclosed approval pages across newest refreshes", async () => {
    const first = { id: "first", runId: "run-1", agentId: "root", provider: "codex" as const, agentPath: ["Root"], agentPathTruncated: false, operation: "First", scope: "One", status: "pending" as const, responsePending: false };
    const older = { ...first, id: "older", operation: "Older" };
    const loadTimeline = vi.fn().mockResolvedValue({ items: [], nextCursor: null, approvals: [first], approvalsTruncated: true, activeCompaction: null, approvalsNextCursor: "older" });
    const api = actions({ loadTimeline, loadApprovals: vi.fn().mockResolvedValue({ items: [older], nextCursor: null }) });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Load more approvals" }));
    expect(await screen.findByRole("button", { name: "Review Older" })).toBeVisible();
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });

    expect(await screen.findByRole("button", { name: "Review Older" })).toBeVisible();
  });

  it("reconciles a resolved later approval page and restores focus", async () => {
    const first = { id: "first", runId: "run-1", agentId: "root", provider: "codex" as const, agentPath: ["Root"], agentPathTruncated: false, operation: "First", scope: "One", status: "pending" as const, responsePending: false };
    const older = { ...first, id: "older", operation: "Older" };
    const loadTimeline = vi.fn().mockResolvedValue({ items: [], nextCursor: null, approvals: [first], approvalsTruncated: true, activeCompaction: null, approvalsNextCursor: "older-page" });
    const loadApprovals = vi.fn()
      .mockResolvedValueOnce({ items: [older], nextCursor: null })
      .mockResolvedValueOnce({ items: [], nextCursor: null });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: actions({ loadTimeline, loadApprovals }) });
    click(await screen.findByRole("button", { name: "Load more approvals" }));
    const olderReview = await screen.findByRole("button", { name: "Review Older" });
    olderReview.focus();
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: actions({ loadTimeline, loadApprovals }) });

    await waitFor(() => expect(screen.queryByRole("button", { name: "Review Older" })).not.toBeInTheDocument());
    expect(screen.getByRole("heading", { name: "Timeline" })).toHaveFocus();
  });

  it("reconciles a later-page approval by exact durable ID", async () => {
    let laterReads = 0;
    const loadApprovalDetail = vi.fn(({ approvalId }: { approvalId: string }) => {
      if (approvalId === "later") laterReads += 1;
      return Promise.resolve({
        id: approvalId,
        status: approvalId === "later" && laterReads > 1 ? "approved" as const : "pending" as const,
        responsePending: false,
        agentPath: ["Root"],
        agentPathTruncated: false,
        operation: approvalId === "later" ? "Later action" : "First action",
        scope: "One action", input: null, details: null, questionCount: 0, truncated: false,
      });
    });
    const api = actions({
      loadTimeline: vi.fn().mockResolvedValue({
        items: [], nextCursor: null,
        approvals: [{ id: "first", runId: "run-1", agentId: "root", provider: "codex", agentPath: ["Root"], agentPathTruncated: false, operation: "First action", scope: "One action", status: "pending", responsePending: false }],
        approvalsTruncated: true, activeCompaction: null, approvalsNextCursor: "approval-page-2",
      }),
      loadApprovals: vi.fn().mockResolvedValue({
        items: [{ id: "later", runId: "run-1", agentId: "root", provider: "codex", agentPath: ["Root"], agentPathTruncated: false, operation: "Later action", scope: "One action", status: "pending", responsePending: false }],
        nextCursor: null,
      }),
      loadApprovalDetail,
      respondToApproval: vi.fn().mockResolvedValue(undefined),
    });
    renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Load more approvals" }));
    click(await screen.findByRole("button", { name: "Review Later action" }));
    const allowLater = await screen.findByRole("button", { name: "Allow Later action" });
    await waitFor(() => expect(allowLater).toBeEnabled());
    click(allowLater);

    await waitFor(() => expect(screen.queryByRole("button", { name: "Allow Later action" })).not.toBeInTheDocument());
    expect(screen.getByRole("button", { name: "Review First action" })).toBeVisible();
    expect(screen.getByRole("heading", { name: "Timeline" })).toHaveFocus();
    expect(api.loadApprovals).toHaveBeenCalledTimes(1);
  });

  it("refreshes disclosed approval pages by the new cursor chain without gaps or duplicates", async () => {
    const approval = (index: number) => ({
      id: `approval-${index}`, runId: "run-1", agentId: "root", provider: "codex" as const,
      agentPath: ["Root"], agentPathTruncated: false,
      operation: `Action ${index}`, scope: "One action", status: "pending" as const, responsePending: false,
    });
    const newest = (id: string) => ({ ...approval(-1), id, operation: `New ${id}` });
    const loadTimeline = vi.fn()
      .mockResolvedValueOnce({
        items: [], nextCursor: null, approvals: Array.from({ length: 30 }, (_, index) => approval(index)),
        approvalsTruncated: true, activeCompaction: null, approvalsNextCursor: "old-page-2",
      })
      .mockResolvedValueOnce({
        items: [], nextCursor: null,
        approvals: [newest("new-1"), newest("new-2"), ...Array.from({ length: 28 }, (_, index) => approval(index))],
        approvalsTruncated: true, activeCompaction: null, approvalsNextCursor: "new-page-2",
      });
    const loadApprovals = vi.fn(({ cursor }: { cursor: string | null }) => {
      if (cursor === "old-page-2") return Promise.resolve({ items: Array.from({ length: 30 }, (_, index) => approval(index + 30)), nextCursor: "old-page-3" });
      if (cursor === "new-page-2") return Promise.resolve({ items: Array.from({ length: 30 }, (_, index) => approval(index + 28)), nextCursor: "new-page-3" });
      if (cursor === "new-page-3") return Promise.resolve({ items: Array.from({ length: 30 }, (_, index) => approval(index + 58)), nextCursor: null });
      return Promise.resolve({ items: [], nextCursor: null });
    });
    const api = actions({ loadTimeline, loadApprovals });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Load more approvals" }));
    await screen.findByRole("button", { name: "Review Action 59" });

    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    await waitFor(() => expect(loadApprovals.mock.calls.map(([request]) => request.cursor)).toEqual([
      "old-page-2", "new-page-2",
    ]));
    expect(screen.getByRole("button", { name: "Review Action 28" })).toBeVisible();
    expect(screen.getAllByRole("button", { name: "Review Action 30" })).toHaveLength(1);

    click(screen.getByRole("button", { name: "Load more approvals" }));
    expect(await screen.findByRole("button", { name: "Review Action 87" })).toBeVisible();
    expect(loadApprovals.mock.calls.map(([request]) => request.cursor)).toEqual([
      "old-page-2", "new-page-2", "new-page-3",
    ]);
    expect(screen.getAllByRole("button", { name: "Review Action 58" })).toHaveLength(1);
  });

  it("re-enables approval paging when an overlapping timeline refresh fails", async () => {
    const first = { id: "first", runId: "run-1", agentId: "root", provider: "codex" as const, agentPath: ["Root"], agentPathTruncated: false, operation: "First", scope: "One", status: "pending" as const, responsePending: false };
    const later = { ...first, id: "later", operation: "Later" };
    let resolvePage!: (value: { items: typeof later[]; nextCursor: string | null }) => void;
    const pendingPage = new Promise<{ items: typeof later[]; nextCursor: string | null }>((resolve) => { resolvePage = resolve; });
    const loadTimeline = vi.fn()
      .mockResolvedValueOnce({ items: [], nextCursor: null, approvals: [first], approvalsTruncated: true, activeCompaction: null, approvalsNextCursor: "page-2" })
      .mockRejectedValueOnce(new Error("Timeline refresh unavailable"));
    const loadApprovals = vi.fn()
      .mockReturnValueOnce(pendingPage)
      .mockResolvedValueOnce({ items: [later], nextCursor: null });
    const api = actions({ loadTimeline, loadApprovals });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Load more approvals" }));
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    expect(await screen.findByRole("alert")).toHaveTextContent("Timeline refresh unavailable");
    await act(async () => resolvePage({ items: [later], nextCursor: null }));

    const retry = await screen.findByRole("button", { name: "Load more approvals" });
    expect(retry).toBeEnabled();
    click(retry);
    expect(await screen.findByRole("button", { name: "Review Later" })).toBeVisible();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("re-enables approval controls when a disclosed-page refresh fails", async () => {
    const first = { id: "first", runId: "run-1", agentId: "root", provider: "codex" as const, agentPath: ["Root"], agentPathTruncated: false, operation: "First", scope: "One", status: "pending" as const, responsePending: false };
    const second = { ...first, id: "second", operation: "Second" };
    const third = { ...first, id: "third", operation: "Third" };
    let resolveThird!: (value: { items: typeof third[]; nextCursor: string | null }) => void;
    const pendingThird = new Promise<{ items: typeof third[]; nextCursor: string | null }>((resolve) => { resolveThird = resolve; });
    const loadTimeline = vi.fn().mockResolvedValue({
      items: [], nextCursor: null, approvals: [first], approvalsTruncated: true, activeCompaction: null, approvalsNextCursor: "page-2",
    });
    const loadApprovals = vi.fn(({ cursor }: { cursor: string | null }) => {
      if (cursor === "page-2" && loadApprovals.mock.calls.length === 1) return Promise.resolve({ items: [second], nextCursor: "page-3" });
      if (cursor === "page-3" && loadApprovals.mock.calls.length === 2) return pendingThird;
      if (cursor === "page-2" && loadApprovals.mock.calls.length === 3) return Promise.reject(new Error("Approval refresh unavailable"));
      if (cursor === "page-3") return Promise.resolve({ items: [third], nextCursor: null });
      return Promise.resolve({ items: [], nextCursor: null });
    });
    const api = actions({ loadTimeline, loadApprovals });
    const view = renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Load more approvals" }));
    await screen.findByRole("button", { name: "Review Second" });
    click(screen.getByRole("button", { name: "Load more approvals" }));
    view.rerender({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 1, actions: api });
    await act(async () => resolveThird({ items: [third], nextCursor: null }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Approval refresh unavailable");

    const retry = screen.getByRole("button", { name: "Load more approvals" });
    expect(retry).toBeEnabled();
    click(retry);
    expect(await screen.findByRole("button", { name: "Review Third" })).toBeVisible();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("uses exact approval-detail ancestry when the requesting agent is not loaded", async () => {
    const api = actions({
      loadTimeline: vi.fn().mockResolvedValue({
        items: [], nextCursor: null,
        approvals: [{ id: "deep", runId: "run-1", agentId: "unloaded", provider: "claude", agentPath: ["Root", "Orchestrator", "Reviewer"], agentPathTruncated: false, operation: "Edit deep file", scope: "One file", status: "pending", responsePending: false }],
        approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null,
      }),
      loadApprovalDetail: vi.fn().mockResolvedValue({
        id: "deep", status: "pending", responsePending: false,
        agentPath: ["Root", "Orchestrator", "Reviewer"], agentPathTruncated: false,
        operation: "Edit deep file", scope: "One file", input: null, details: null,
        questionCount: 0, truncated: false,
      }),
    });
    renderTimeline({ conversation: conversation({ id: "conversation-1" }), refreshVersion: 0, actions: api });

    expect(await screen.findByText("Root/Orchestrator/Reviewer")).toBeVisible();
    expect(screen.queryByText(/^Agent$/)).not.toBeInTheDocument();
    expect(api.loadApprovalDetail).not.toHaveBeenCalled();
  });

});

function timelinePage(items: TimelineItem[], nextCursor: string | null): TimelinePage {
  return { items, nextCursor, approvals: [], approvalsTruncated: false, activeCompaction: null, approvalsNextCursor: null };
}

function viewRow(activity: HTMLElement, id: string) {
  const row = [...activity.querySelectorAll<HTMLElement>("[data-timeline-id]")]
    .find(({ dataset }) => dataset.timelineId === id);
  if (!row) throw new Error(`Missing timeline row ${id}`);
  return row;
}
