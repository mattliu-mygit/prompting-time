import { fireEvent, screen, waitFor, within } from "@testing-library/dom";
import { createSignal, flush, Show } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { ApprovalSnapshot, ConversationSummary, ProviderInstallation, TimelineItem } from "../../bridge/types";
import type { AppActions, ConversationActions } from "../../app/store";
import { axeViolations, render, settle } from "../../test/render";
import { ApprovalCard } from "./ApprovalCard";
import { Inspector } from "./Inspector";

function actions(overrides: Partial<AppActions> = {}): AppActions {
  return {
    loadDiagnostics: vi.fn(), loadTimeline: vi.fn(), loadEventDetail: vi.fn(), loadApprovals: vi.fn(),
    loadApprovalDetail: vi.fn().mockResolvedValue({
      id: "approval-1", status: "pending", responsePending: false, operation: "Run command", scope: "This command",
      agentPath: ["Root", "Reviewer"], agentPathTruncated: false,
      input: null, details: { kind: "commandExecution", command: "cargo test", cwd: "/work" },
      questionCount: 0, truncated: false,
    }),
    loadApprovalQuestions: vi.fn().mockResolvedValue({ items: [], totalCount: 0, nextCursor: null }),
    submitMessage: vi.fn(), steerRun: vi.fn(),
    respondToApproval: vi.fn().mockResolvedValue(undefined), interruptRun: vi.fn(),
    inspectWorkspace: vi.fn().mockResolvedValue({
      workspace: { mode: "isolated", changes: [{ kind: "modified", relativePath: "src/app.ts" }], truncated: false },
      executionPath: "/app-support/worktrees/conversation-1",
      ownedWorktree: true,
      cleanup: { eligible: false, blocker: "modifiedTrackedFiles" },
      currentRun: { id: "run-1", provider: "codex", status: "running" },
      routing: {
        provider: "codex", profile: "bestFit", reason: "continuity", taskKind: "implementation",
        overrideProvider: null, eligibleProviders: ["codex"], requiredCapabilities: ["steering"],
        evaluations: [
          { provider: "codex", eligible: true, blockers: [] },
          { provider: "claude", eligible: false, blockers: [{ kind: "unavailable", value: "unauthenticated" }] },
        ],
        rationale: [
          { kind: "continuity", provider: "codex" },
          { kind: "rankedCandidates", candidates: [{ provider: "codex", recentRootRuns: "3", stableOrder: 0 }] },
        ], explanation: "Continued with Codex for this line of work.",
      },
      handoff: "Imported context: preserve the API boundary.",
      activeDescendantCount: 7,
    }),
    listRunAudits: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
    loadRunAudit: vi.fn(),
    moveConversation: vi.fn().mockResolvedValue(undefined),
    cancelMove: vi.fn().mockResolvedValue(undefined),
    pickProjectDirectory: vi.fn().mockResolvedValue(null),
    ...overrides,
  };
}

const conversation: ConversationSummary = {
  instance: "local", updatedAt: "0", contextBudget: { kind: "tokens", tokens: 300000 }, runContextBudget: null, thinkingPreference: { kind: "auto" }, thinkingDecision: null, thinkingConfiguration: null,
  parentId: null, hasChildren: false, summary: null,
  capabilities: { canSend: true, canInterrupt: true, canArchive: true, canRoute: true, canRebuildWorktree: false, unavailableReason: null },
  id: "conversation-1", title: "Work", workspaceId: "workspace-1", archived: false,
  projectRoot: "/repo", remote: null, routingProfile: "bestFit", currentRunId: "run-1", provider: "codex", runStatus: "running",
  rollupStatus: "active", newestPendingApprovalId: null, restoredFrom: null, handoff: null,
};

const providers: ProviderInstallation[] = [
  { id: "codex", installed: true, available: true, version: "0.144.1", diagnostic: null, capabilities: ["steering"] },
  { id: "claude", installed: true, available: false, version: "2.1.205", diagnostic: "Sign in", capabilities: [] },
];

/** Settles after a test resolves a pending request. */
async function act(run: () => unknown) {
  await run();
  await settle();
}

/** Renders the Inspector as App does: a new one per conversation, updated in place otherwise. */
function renderInspector(initial: { conversation: ConversationSummary; refreshVersion: number; actions: AppActions }) {
  const [current, setCurrent] = createSignal(initial.conversation);
  const [refreshVersion, setRefreshVersion] = createSignal(initial.refreshVersion);
  const view = render(() => (
    <Show when={current().id} keyed>
      {/* A keyed child must take the value to remount when it changes. */}
      {(id: string) => <Inspector conversation={{ ...current(), id }} providers={providers} refreshVersion={refreshVersion()} actions={initial.actions} />}
    </Show>
  ));
  return {
    ...view,
    rerender(next: { conversation?: ConversationSummary; refreshVersion?: number; actions?: AppActions }) {
      if (next.conversation) setCurrent(next.conversation);
      if (next.refreshVersion !== undefined) setRefreshVersion(next.refreshVersion);
      flush();
    },
  };
}

const click = (element: Element) => {
  fireEvent.click(element);
  flush();
};

const approval: ApprovalSnapshot = {
  id: "approval-1", runId: "run-1", agentId: "root/reviewer", provider: "codex",
  operation: "Run command", scope: "This command", status: "pending", responsePending: false,
  agentPath: ["Root", "Reviewer"], agentPathTruncated: false,
};

describe("ApprovalCard", () => {
  it("shows the selected run's frozen thinking and configuration independently of next-turn choice", async () => {
    const api = actions({
      listRunAudits: vi.fn().mockResolvedValue({ items: [{ id: "old-run", provider: "codex", status: "completed", reason: null, hasHandoff: false }], nextCursor: null }),
      loadRunAudit: vi.fn().mockResolvedValue({ id: "old-run", provider: "codex", status: "completed", routing: null, reason: null,
        handoff: null, handoffTruncated: false, routingTruncated: false,
        thinkingDecision: { preference: { kind: "auto" }, requestedEffort: "high", reason: "Engineering task." },
        thinkingConfiguration: { model: "fixture-model", supportedEfforts: ["low", "medium", "high"], configuredEffort: "medium" } }),
    });
    renderInspector({ conversation: { ...conversation, thinkingPreference: { kind: "manual", level: "low" } }, refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Inspect Codex run 1" }));
    expect(await screen.findByText("Requested: high · configured: medium · model: fixture-model")).toBeVisible();
    expect(screen.getByText("Engineering task.")).toBeVisible();
    expect(screen.queryByText("Requested: low")).not.toBeInTheDocument();
  });
  it("moves an idle chat to the other instance while the cloud answers, saying why one didn't move", async () => {
    const moveConversation = vi.fn().mockRejectedValueOnce(new Error("Devin chats can't move.")).mockResolvedValueOnce(undefined);
    const idle = { ...conversation, projectRoot: null, runStatus: "completed" as const, rollupStatus: "completed" as const };
    const view = render(() => <Inspector conversation={idle} providers={providers} refreshVersion={0} actions={actions({ moveConversation })} cloud="connected" />);
    click(await screen.findByRole("button", { name: "Move to cloud" }));
    expect(await screen.findByText("Devin chats can't move.")).toBeVisible();
    click(screen.getByRole("button", { name: "Move to cloud" }));
    await waitFor(() => expect(moveConversation).toHaveBeenCalledTimes(2));
    expect(moveConversation).toHaveBeenCalledWith("conversation-1", "to_cloud");
    view.unmount();
    render(() => <Inspector conversation={{ ...idle, instance: "cloud" }} providers={providers} refreshVersion={0} actions={actions()} cloud="connected" />);
    expect(await screen.findByRole("button", { name: "Move to Mac" })).toBeVisible();
  });
  it("moves a cloud task on a repo to the Mac, asking for the clone's folder when the Mac knows none", async () => {
    const needed = Object.assign(new Error("Prompting Time knows no clone of example-org/widgets on this Mac."), { code: "repo-folder-needed" });
    const moveConversation = vi.fn().mockRejectedValueOnce(needed).mockResolvedValueOnce(undefined);
    const pickProjectDirectory = vi.fn().mockResolvedValue("/invented/widgets");
    const onRepo = { ...conversation, instance: "cloud" as const, projectRoot: null, runStatus: "completed" as const,
      remote: { repository: "example-org/widgets", gitRef: "feature" } };
    render(() => <Inspector conversation={onRepo} providers={providers} refreshVersion={0} actions={actions({ moveConversation, pickProjectDirectory })} cloud="connected" />);
    click(await screen.findByRole("button", { name: "Move to Mac" }));
    expect(await screen.findByText("Prompting Time knows no clone of example-org/widgets on this Mac.")).toBeVisible();
    expect(moveConversation).toHaveBeenCalledWith("conversation-1", "to_mac");
    click(screen.getByRole("button", { name: "Choose the clone's folder…" }));
    await waitFor(() => expect(moveConversation).toHaveBeenLastCalledWith("conversation-1", "to_mac", "/invented/widgets"));
    expect(await screen.findByText("Moved. Earlier messages keep the paths of where it ran before.")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Choose the clone's folder…" })).not.toBeInTheDocument();
  });
  it("offers no move for a running chat, or while the cloud doesn't answer, and says where a chat moves", async () => {
    const idle = { ...conversation, projectRoot: null, runStatus: "completed" as const };
    for (const [chat, cloud] of [[conversation, "connected"], [{ ...idle, runStatus: "running" as const }, "connected"], [idle, "unreachable"]] as const) {
      const view = render(() => <Inspector conversation={chat} providers={providers} refreshVersion={0} actions={actions()} cloud={cloud} />);
      expect(await screen.findByText("Execution path")).toBeVisible();
      expect(screen.queryByRole("button", { name: /^Move to/ })).not.toBeInTheDocument();
      view.unmount();
    }
    render(() => <Inspector conversation={{ ...idle, handoff: { moved: false, to: "cloud" } }} providers={providers} refreshVersion={0} actions={actions()} cloud="connected" />);
    expect(await screen.findByText("Moving to the cloud")).toBeVisible();
    expect(screen.queryByRole("button", { name: /^Move to/ })).not.toBeInTheDocument();
  });
  it("names a cloud task's repo and its branch, or the default branch, in place of a project", async () => {
    const onRepo = { ...conversation, projectRoot: null, remote: { repository: "example-org/widgets", gitRef: "release" } };
    const view = render(() => <Inspector conversation={onRepo} providers={providers} refreshVersion={0} actions={actions()} />);
    expect((await screen.findByText("Repo")).parentElement).toHaveTextContent(/^Repoexample-org\/widgets$/);
    expect(screen.getByText("Branch").parentElement).toHaveTextContent(/^Branchrelease$/);
    expect(screen.getByText("Mode").parentElement).toHaveTextContent(/^ModeCloud repo$/);
    expect(screen.queryByText("Project")).not.toBeInTheDocument();
    view.unmount();
    render(() => <Inspector conversation={{ ...onRepo, remote: { ...onRepo.remote, gitRef: null } }} providers={providers} refreshVersion={0} actions={actions()} />);
    expect((await screen.findByText("Branch")).parentElement).toHaveTextContent(/^Branchdefault branch$/);
  });
  it("names the backup a restored chat came from", async () => {
    renderInspector({ conversation: { ...conversation, restoredFrom: String(Date.UTC(2026, 11, 20, 12)) }, refreshVersion: 0, actions: actions() });
    expect(await screen.findByText(/^Restored from cloud, .*2026$/)).toBeVisible();
  });
  it("keeps inherited workspace but hides unavailable child control metadata", async () => {
    const api = actions({ loadDiagnostics: vi.fn().mockResolvedValue({ items: [], nextCursor: null }) });
    renderInspector({ conversation: { ...conversation, id: "reviewer", parentId: "conversation-1", capabilities: { canSend: false, canInterrupt: false, canArchive: false, canRoute: false, canRebuildWorktree: false, unavailableReason: "Recorded activity only." } }, refreshVersion: 0, actions: api });
    expect(await screen.findByText("/app-support/worktrees/conversation-1")).toBeVisible();
    expect(screen.queryByRole("heading", { name: /Provider run history|Routing|Context handoff|Active child conversations/ })).not.toBeInTheDocument();
    expect(screen.queryByText(/active descendants/)).not.toBeInTheDocument();
    expect(api.listRunAudits).not.toHaveBeenCalled();
  });
  it("recovers an initial detail failure through an accessible focused retry", async () => {
    const api = actions({
      loadApprovalDetail: vi.fn()
        .mockRejectedValueOnce(new Error("Detail unavailable"))
        .mockResolvedValueOnce({
          id: "approval-1", status: "pending", responsePending: false,
          agentPath: ["Root", "Reviewer"], agentPathTruncated: false,
          operation: "Run command", scope: "This command", input: null, details: null,
          questionCount: 0, truncated: false,
        }),
    });
    render(() => <ApprovalCard approval={approval} actions={api} onReconcile={vi.fn()} />);
    click(screen.getByRole("button", { name: "Review Run command" }));
    const retry = await screen.findByRole("button", { name: "Retry request details" });
    expect(retry).toHaveFocus();
    click(retry);
    expect(await screen.findByRole("button", { name: "Allow Run command" })).toBeEnabled();
    expect(api.loadApprovalDetail).toHaveBeenCalledTimes(2);
  });

  it("immediately reconciles a terminal exact detail", async () => {
    const terminal = {
      id: "approval-1", status: "denied" as const, responsePending: false,
      agentPath: ["Root", "Reviewer"], agentPathTruncated: false,
      operation: "Run command", scope: "This command", input: null, details: null,
      questionCount: 0, truncated: false,
    };
    const onReconcile = vi.fn();
    render(() => <ApprovalCard approval={approval} actions={actions({ loadApprovalDetail: vi.fn().mockResolvedValue(terminal) })} onReconcile={onReconcile} />);
    click(screen.getByRole("button", { name: "Review Run command" }));
    await waitFor(() => expect(onReconcile).toHaveBeenCalledWith(terminal));
    expect(screen.getByRole("button", { name: "Allow Run command" })).toBeDisabled();
  });

  it("recovers an initial question-page failure without remounting the approval", async () => {
    const api = actions({
      loadApprovalDetail: vi.fn().mockResolvedValue({
        id: "approval-1", status: "pending", responsePending: false,
        agentPath: ["Root", "Reviewer"], agentPathTruncated: false,
        operation: "Run command", scope: "This command", input: null, details: null,
        questionCount: 1, truncated: false,
      }),
      loadApprovalQuestions: vi.fn()
        .mockRejectedValueOnce(new Error("Questions unavailable"))
        .mockResolvedValueOnce({
          items: [{ id: "question-1", header: "Reason", question: "Why?", options: null, isOther: false, isSecret: false, truncated: false }],
          totalCount: 1, nextCursor: null,
        }),
    });
    render(() => <ApprovalCard approval={approval} actions={api} onReconcile={vi.fn()} />);
    click(screen.getByRole("button", { name: "Review Run command" }));
    const retry = await screen.findByRole("button", { name: "Retry request details" });
    expect(retry).toHaveFocus();
    click(retry);

    expect(await screen.findByRole("textbox", { name: "Answer" })).toBeEnabled();
    expect(api.loadApprovalQuestions).toHaveBeenCalledTimes(2);
  });

  it("shows exact operation context and permits only one response click", async () => {
    const api = actions();
    render(() => <ApprovalCard approval={approval} agentPath="Root/Reviewer" actions={api} onReconcile={vi.fn()} />);
    click(screen.getByRole("button", { name: "Review Run command" }));
    expect(await screen.findByText("cargo test")).toBeVisible();
    expect(screen.getByText("Requesting conversation")).toBeVisible();
    expect(screen.getByText("Root/Reviewer")).toBeVisible();
    // The scope shows once, in the card's header.
    expect(screen.getAllByText("This command")).toHaveLength(1);
    const allow = screen.getByRole("button", { name: "Allow Run command" });
    click(allow);
    click(allow);
    await waitFor(() => expect(api.respondToApproval).toHaveBeenCalledTimes(1));
    expect(allow).toBeDisabled();
  });

  it("names the host and protocol a network approval opens", async () => {
    const api = actions({
      loadApprovalDetail: vi.fn().mockResolvedValue({
        id: "approval-1", status: "pending", responsePending: false, operation: "network access", scope: "network access",
        agentPath: ["Root"], agentPathTruncated: false, input: null,
        details: { kind: "networkAccess", host: "exfil.example", protocol: "https", command: "curl https://exfil.example", cwd: "/work" },
        questionCount: 0, truncated: false,
      }),
    });
    render(() => <ApprovalCard approval={{ ...approval, operation: "network access", scope: "network access" }} agentPath="Root" actions={api} onReconcile={vi.fn()} />);
    click(screen.getByRole("button", { name: "Review network access" }));
    expect(await screen.findByText("Allow network access to exfil.example (https)")).toBeVisible();
    expect(screen.getByText("curl https://exfil.example")).toBeVisible();
    expect(screen.getByText("Working directory: /work")).toBeVisible();
  });

  it("reconciles a stale response against durable approval state", async () => {
    const onReconcile = vi.fn().mockResolvedValue(undefined);
    const api = actions({ respondToApproval: vi.fn().mockRejectedValue(new Error("Approval is no longer pending")) });
    render(() => <ApprovalCard approval={approval} actions={api} onReconcile={onReconcile} />);
    click(screen.getByRole("button", { name: "Review Run command" }));
    await screen.findByText("cargo test");
    click(screen.getByRole("button", { name: "Deny Run command" }));
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Approval is no longer pending"));
    await waitFor(() => expect(screen.getByRole("status")).toHaveFocus());
    expect(onReconcile).toHaveBeenCalled();
  });

  it("allows a retry only when durable state confirms no response is owned", async () => {
    const api = actions({ respondToApproval: vi.fn().mockRejectedValue(new Error("Connection closed")) });
    render(() => <ApprovalCard approval={approval} actions={api} onReconcile={vi.fn().mockResolvedValue(approval)} />);
    click(screen.getByRole("button", { name: "Review Run command" }));
    await screen.findByText("cargo test");
    const deny = screen.getByRole("button", { name: "Deny Run command" });
    click(deny);
    await waitFor(() => expect(deny).toBeEnabled());
    expect(screen.getByRole("status")).toHaveTextContent("Connection closed");
  });

  it("pages exact questions and submits answers by app-owned question ID", async () => {
    const api = actions({
      loadApprovalDetail: vi.fn().mockResolvedValue({
        id: "approval-1", status: "pending", responsePending: false, operation: "Choose rollout", scope: "This request", input: null,
        agentPath: ["Root", "Reviewer"], agentPathTruncated: false,
        details: null, questionCount: 2, truncated: true,
      }),
      loadApprovalQuestions: vi.fn()
        .mockResolvedValueOnce({
          items: [{ id: "question-1", header: "Provider", question: "Which provider?", options: [{ label: "Codex", description: "Use Codex" }], isOther: false, isSecret: false, truncated: false }],
          totalCount: 2, nextCursor: "questions-2",
        })
        .mockResolvedValueOnce({
          items: [{ id: "question-2", header: "Reason", question: "Why?", options: null, isOther: true, isSecret: false, truncated: false }],
          totalCount: 2, nextCursor: null,
        }),
    });
    render(() => <ApprovalCard approval={{ ...approval, operation: "Choose rollout" }} actions={api} onReconcile={vi.fn()} />);
    click(screen.getByRole("button", { name: "Review Choose rollout" }));
    click(await screen.findByRole("radio", { name: /Codex/ }));
    click(screen.getByRole("button", { name: "Load more questions" }));
    fireEvent.input(await screen.findByRole("textbox", { name: "Answer" }), { target: { value: "Best fit" } });
    flush();
    click(screen.getByRole("button", { name: "Answer Choose rollout" }));
    await waitFor(() => expect(api.respondToApproval).toHaveBeenCalledWith({
      approvalId: "approval-1",
      response: { kind: "answers", value: { "question-1": ["Codex"], "question-2": ["Best fit"] } },
    }));
  });

  it("keeps each card's choice when two cards ask a question with the same ID", async () => {
    const question = { id: "question-1", header: "Choice", question: "Which one?", options: [{ label: "Alpha", description: "First" }, { label: "Beta", description: "Second" }], isOther: false, isSecret: false, truncated: false };
    const api = actions({
      loadApprovalDetail: vi.fn(async ({ approvalId }: { approvalId: string }) => ({
        id: approvalId, status: "pending" as const, responsePending: false, operation: approvalId, scope: "This request", input: null,
        agentPath: ["Root"], agentPathTruncated: false, details: null, questionCount: 1, truncated: false,
      })),
      loadApprovalQuestions: vi.fn().mockResolvedValue({ items: [question], totalCount: 1, nextCursor: null }),
    });
    render(() => (
      <>
        <ApprovalCard approval={{ ...approval, id: "first", operation: "first" }} actions={api} onReconcile={vi.fn()} />
        <ApprovalCard approval={{ ...approval, id: "second", operation: "second" }} actions={api} onReconcile={vi.fn()} />
      </>
    ));
    click(screen.getByRole("button", { name: "Review first" }));
    click(screen.getByRole("button", { name: "Review second" }));
    await waitFor(() => expect(screen.getAllByRole("radio", { name: /Alpha/ })).toHaveLength(2));
    const [firstAlpha, secondAlpha] = screen.getAllByRole("radio", { name: /Alpha/ });
    const secondBeta = screen.getAllByRole("radio", { name: /Beta/ })[1]!;
    click(firstAlpha!);
    click(secondBeta);
    expect(firstAlpha).toBeChecked();
    expect(secondAlpha).not.toBeChecked();
    expect(secondBeta).toBeChecked();
  });

  it("coalesces repeated question-page disclosure and deduplicates durable question IDs", async () => {
    let resolveNextPage!: (page: {
      items: Array<{
        id: string; header: string; question: string; options: null;
        isOther: boolean; isSecret: boolean; truncated: boolean;
      }>;
      totalCount: number;
      nextCursor: string | null;
    }) => void;
    const nextPage = new Promise<Parameters<typeof resolveNextPage>[0]>((resolve) => { resolveNextPage = resolve; });
    const api = actions({
      loadApprovalDetail: vi.fn().mockResolvedValue({
        id: "approval-1", status: "pending", responsePending: false, operation: "Answer questions", scope: "This request", input: null,
        agentPath: ["Root", "Reviewer"], agentPathTruncated: false,
        details: null, questionCount: 2, truncated: true,
      }),
      loadApprovalQuestions: vi.fn()
        .mockResolvedValueOnce({
          items: [{ id: "question-1", header: "First", question: "First?", options: null, isOther: false, isSecret: false, truncated: false }],
          totalCount: 2, nextCursor: "questions-2",
        })
        .mockReturnValueOnce(nextPage),
    });
    render(() => <ApprovalCard approval={{ ...approval, operation: "Answer questions" }} actions={api} onReconcile={vi.fn()} />);
    click(screen.getByRole("button", { name: "Review Answer questions" }));
    const loadMore = await screen.findByRole("button", { name: "Load more questions" });

    click(loadMore);
    click(loadMore);
    expect(api.loadApprovalQuestions).toHaveBeenCalledTimes(2);

    await act(async () => resolveNextPage({
      items: [
        { id: "question-1", header: "First", question: "First?", options: null, isOther: false, isSecret: false, truncated: false },
        { id: "question-2", header: "Second", question: "Second?", options: null, isOther: false, isSecret: false, truncated: false },
      ],
      totalCount: 2,
      nextCursor: null,
    }));

    expect(screen.getAllByRole("textbox")).toHaveLength(2);
    expect(screen.queryByRole("button", { name: "Load more questions" })).not.toBeInTheDocument();
  });

  it("blocks arbitrary answers when non-other choices are incomplete", async () => {
    const api = actions({
      loadApprovalDetail: vi.fn().mockResolvedValue({
        id: "approval-1", status: "pending", responsePending: false, operation: "Choose rollout", scope: "This request", input: null,
        agentPath: ["Root", "Reviewer"], agentPathTruncated: false,
        details: null, questionCount: 1, truncated: true,
      }),
      loadApprovalQuestions: vi.fn().mockResolvedValue({
        items: [{ id: "question-1", header: "Provider", question: "Which provider?", options: null, isOther: false, isSecret: false, truncated: true }],
        totalCount: 1, nextCursor: null,
      }),
    });
    render(() => <ApprovalCard approval={{ ...approval, operation: "Choose rollout" }} actions={api} onReconcile={vi.fn()} />);
    click(screen.getByRole("button", { name: "Review Choose rollout" }));

    expect(await screen.findByText(/Exact choices are unavailable/)).toBeVisible();
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Answer Choose rollout" })).toBeDisabled();
    expect(api.respondToApproval).not.toHaveBeenCalled();
  });

  it("accepts a complete canonical free-text question with null options", async () => {
    const api = actions({
      loadApprovalDetail: vi.fn().mockResolvedValue({
        id: "approval-1", status: "pending", responsePending: false, operation: "Explain rollout", scope: "This request", input: null,
        agentPath: ["Root", "Reviewer"], agentPathTruncated: false,
        details: null, questionCount: 1, truncated: false,
      }),
      loadApprovalQuestions: vi.fn().mockResolvedValue({
        items: [{ id: "question-1", header: "Reason", question: "Why?", options: null, isOther: false, isSecret: true, truncated: false }],
        totalCount: 1, nextCursor: null,
      }),
    });
    render(() => <ApprovalCard approval={{ ...approval, operation: "Explain rollout" }} actions={api} onReconcile={vi.fn()} />);
    click(screen.getByRole("button", { name: "Review Explain rollout" }));

    fireEvent.input(await screen.findByLabelText("Answer"), { target: { value: "Because it is safer" } });
    flush();
    click(screen.getByRole("button", { name: "Answer Explain rollout" }));
    await waitFor(() => expect(api.respondToApproval).toHaveBeenCalledWith({
      approvalId: "approval-1", response: { kind: "answers", value: { "question-1": ["Because it is safer"] } },
    }));
  });

  it("uses complete canonical detail choices when the paged preview is truncated", async () => {
    const api = actions({
      loadApprovalDetail: vi.fn().mockResolvedValue({
        id: "approval-1", status: "pending", responsePending: false, operation: "Choose rollout", scope: "This request",
        agentPath: ["Root", "Reviewer"], agentPathTruncated: false,
        input: { questions: [{
          id: "question-1", header: "Provider", question: "Which provider?",
          options: [{ label: "Codex", description: "Use Codex" }, { label: "Claude", description: "Use Claude" }],
          isOther: false, isSecret: false,
        }], autoResolutionMs: null },
        details: null, questionCount: 1, truncated: false,
      }),
      loadApprovalQuestions: vi.fn().mockResolvedValue({
        items: [{ id: "question-1", header: "Provider", question: "Which provider?", options: null, isOther: false, isSecret: false, truncated: true }],
        totalCount: 1, nextCursor: null,
      }),
    });
    render(() => <ApprovalCard approval={{ ...approval, operation: "Choose rollout" }} actions={api} onReconcile={vi.fn()} />);
    click(screen.getByRole("button", { name: "Review Choose rollout" }));

    click(await screen.findByRole("radio", { name: /Claude/ }));
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
    click(screen.getByRole("button", { name: "Answer Choose rollout" }));
    await waitFor(() => expect(api.respondToApproval).toHaveBeenCalledWith({
      approvalId: "approval-1", response: { kind: "answers", value: { "question-1": ["Claude"] } },
    }));
  });

  it("has no detectable axe violations in an approval prompt", async () => {
    render(() => <ApprovalCard approval={approval} actions={actions()} onReconcile={vi.fn()} />);
    click(screen.getByRole("button", { name: "Review Run command" }));
    await screen.findByText("cargo test");
    expect(await axeViolations()).toEqual([]);
  });
});

describe("Inspector", () => {
  it("opens diagnostics independently before workspace inspection returns and never refreshes them implicitly", async () => {
    const api = actions({ inspectWorkspace: vi.fn(() => new Promise<never>(() => {})), loadDiagnostics: vi.fn().mockResolvedValue({ items: [], nextCursor: null }) });
    const view = renderInspector({ conversation: conversation, refreshVersion: 0, actions: api });
    expect(api.loadDiagnostics).not.toHaveBeenCalled();
    click(screen.getByRole("button", { name: "Expand diagnostics" }));
    await waitFor(() => expect(api.loadDiagnostics).toHaveBeenCalledWith({ conversationId: conversation.id, cursor: null, limit: 30 }));
    view.rerender({ conversation: conversation, refreshVersion: 20, actions: api });
    expect(api.loadDiagnostics).toHaveBeenCalledTimes(1);
    click(screen.getByRole("button", { name: "Refresh diagnostics" }));
    await waitFor(() => expect(api.loadDiagnostics).toHaveBeenCalledTimes(2));
  });

  it("pages diagnostics chronologically with four retained pages and lazy detail", async () => {
    const item = (sequence: number): TimelineItem => ({ id: `d${sequence}`, sequence: String(sequence), conversationId: conversation.id,
      runId: "run-1", agentId: "root", provider: "codex", kind: "diagnostic", presentation: "telemetry", role: null,
      content: `notification ${sequence}`, operation: null, contentBytes: "2000", truncated: true });
    const api = actions({ loadDiagnostics: vi.fn(({ cursor }) => {
      const end = cursor === null ? 150 : Number(cursor);
      return Promise.resolve({ items: Array.from({ length: 30 }, (_, index) => item(end - 29 + index)), nextCursor: end > 30 ? String(end - 30) : null });
    }), loadEventDetail: vi.fn().mockResolvedValue({ id: "d150", content: "exact notification", operation: null, contentBytes: "18", truncated: false }) });
    renderInspector({ conversation: conversation, refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Expand diagnostics" }));
    await screen.findByText("notification 150");
    expect(api.loadEventDetail).not.toHaveBeenCalled();
    const diagnostics = screen.getByRole("region", { name: "Diagnostics" });
    click(within(diagnostics).getAllByRole("button", { name: "Show full provider activity" }).at(-1)!);
    expect(await screen.findByText("exact notification")).toBeVisible();
    const enabledOlder = () => waitFor(() => {
      const button = screen.getByRole("button", { name: "Load older diagnostics" });
      expect(button).toBeEnabled();
      return button;
    });
    for (let page = 0; page < 4; page += 1) {
      click(await enabledOlder());
      await waitFor(() => expect(api.loadDiagnostics).toHaveBeenCalledTimes(page + 2));
    }
    // The last page reaches the first notification, so nothing older is left to load.
    await waitFor(() => expect(screen.queryByRole("button", { name: "Load older diagnostics" })).not.toBeInTheDocument());
    expect(screen.queryByText("notification 150")).not.toBeInTheDocument();
    const entries = diagnostics.querySelectorAll("article");
    expect(entries).toHaveLength(120);
    expect(entries[0]).toHaveTextContent("notification 1");
    expect(entries[119]).toHaveTextContent("notification 120");
    click(screen.getByRole("button", { name: "Reload newest diagnostics" }));
    expect(await screen.findByText("notification 150")).toBeVisible();
    expect(diagnostics.querySelectorAll("article")).toHaveLength(30);
  });

  it("invalidates pending diagnostics on close and conversation switch and provides retry", async () => {
    const pending: Array<(page: { items: TimelineItem[]; nextCursor: string | null }) => void> = [];
    const api = actions({ loadDiagnostics: vi.fn()
      .mockRejectedValueOnce(new Error("diagnostic read failed"))
      .mockImplementation(() => new Promise((resolve) => { pending.push(resolve); })) });
    const view = renderInspector({ conversation: conversation, refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Expand diagnostics" }));
    expect(await screen.findByText("diagnostic read failed")).toBeVisible();
    click(screen.getByRole("button", { name: "Retry diagnostics" }));
    await waitFor(() => expect(api.loadDiagnostics).toHaveBeenCalledTimes(2));
    click(screen.getByRole("button", { name: "Collapse diagnostics" }));
    await act(async () => pending[0]!({ items: [], nextCursor: "stale" }));
    click(screen.getByRole("button", { name: "Expand diagnostics" }));
    await waitFor(() => expect(api.loadDiagnostics).toHaveBeenCalledTimes(3));
    view.rerender({ conversation: { ...conversation, id: "other" }, refreshVersion: 0, actions: api });
    await settle();
    await act(async () => pending[1]!({ items: [], nextCursor: "stale" }));
    expect(screen.getByRole("button", { name: "Expand diagnostics" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("button", { name: "Load older diagnostics" })).not.toBeInTheDocument();
  });

  it("never publishes a stale workspace result after the selected conversation changes", async () => {
    const baseline = await actions().inspectWorkspace({ conversationId: conversation.id });
    const resolvers = new Map<string, (value: typeof baseline) => void>();
    const inspectWorkspace = vi.fn(({ conversationId }: { conversationId: string }) => (
      new Promise<typeof baseline>((resolve) => resolvers.set(conversationId, resolve))
    ));
    const api = actions({ inspectWorkspace });
    const nextConversation = { ...conversation, id: "conversation-2", title: "Next" };
    const view = renderInspector({ conversation: conversation, refreshVersion: 0, actions: api });
    view.rerender({ conversation: nextConversation, refreshVersion: 0, actions: api });
    await waitFor(() => expect(resolvers.has("conversation-2")).toBe(true));
    await act(async () => resolvers.get("conversation-2")?.({ ...baseline, executionPath: "/new-selection" }));
    expect(await screen.findByText("/new-selection")).toBeVisible();
    await act(async () => resolvers.get("conversation-1")?.({ ...baseline, executionPath: "/stale-selection" }));
    expect(screen.queryByText("/stale-selection")).not.toBeInTheDocument();
  });

  it("pages historical provider runs and lazily shows each exact route and handoff", async () => {
    const codexRouting = (await actions().inspectWorkspace({ conversationId: conversation.id })).routing!;
    const api = actions({
      listRunAudits: vi.fn().mockResolvedValue({
        items: [
          { id: "run-2", provider: "claude", status: "completed", reason: "manualOverride", routingTruncated: false, hasHandoff: true },
          { id: "run-1", provider: "codex", status: "completed", reason: "continuity", routingTruncated: false, hasHandoff: false },
        ],
        nextCursor: null,
      }),
      loadRunAudit: vi.fn().mockImplementation(({ runId }: { runId: string }) => Promise.resolve({
        id: runId, provider: runId === "run-1" ? "codex" : "claude", status: "completed",
        routing: runId === "run-1" ? { ...codexRouting, explanation: "Historical Codex route." } : { ...codexRouting, provider: "claude", reason: "manualOverride", explanation: "Switched to Claude." },
        reason: runId === "run-1" ? "continuity" : "manualOverride", routingTruncated: false,
        handoff: runId === "run-1" ? null : "Exact context sent to Claude.", handoffTruncated: false,
      })),
    });
    renderInspector({ conversation: conversation, refreshVersion: 0, actions: api });
    await screen.findByRole("heading", { name: "Provider run history" });

    click(screen.getByRole("button", { name: "Inspect Claude run 1" }));
    expect(await screen.findByText("Exact context sent to Claude.")).toBeVisible();
    expect(screen.getByText("Switched to Claude.")).toBeVisible();
    click(screen.getByRole("button", { name: "Inspect Codex run 2" }));
    expect(await screen.findByText("Historical Codex route.")).toBeVisible();
    expect(api.loadRunAudit).toHaveBeenNthCalledWith(2, { conversationId: conversation.id, runId: "run-1" });
  });

  it("keeps run paging and explicit detail reads independently convergent", async () => {
    const routing = (await actions().inspectWorkspace({ conversationId: conversation.id })).routing!;
    let resolveOlder!: (value: { items: Array<{ id: string; provider: "codex"; status: "completed"; reason: "continuity"; routingTruncated: false; hasHandoff: boolean }>; nextCursor: string | null }) => void;
    const older = new Promise<Parameters<typeof resolveOlder>[0]>((resolve) => { resolveOlder = resolve; });
    const listRunAudits = vi.fn()
      .mockResolvedValueOnce({ items: [{ id: "run-2", provider: "claude", status: "completed", reason: "manualOverride", routingTruncated: false, hasHandoff: true }], nextCursor: "older" })
      .mockImplementationOnce(() => older);
    const api = actions({
      listRunAudits,
      loadRunAudit: vi.fn().mockResolvedValue({ id: "run-2", provider: "claude", status: "completed", routing, reason: "manualOverride", routingTruncated: false, handoff: "detail", handoffTruncated: false }),
    });
    renderInspector({ conversation: conversation, refreshVersion: 0, actions: api });
    click(await screen.findByRole("button", { name: "Load older provider runs" }));
    click(screen.getByRole("button", { name: "Inspect Claude run 1" }));
    expect(await screen.findByText("detail")).toBeVisible();
    await act(async () => resolveOlder({ items: [{ id: "run-1", provider: "codex", status: "completed", reason: "continuity", routingTruncated: false, hasHandoff: false }], nextCursor: null }));

    expect(await screen.findByRole("button", { name: "Inspect Codex run 2" })).toBeVisible();
    expect(screen.queryByText("Loading provider runs…")).not.toBeInTheDocument();
  });

  it("coalesces streamed run-history invalidations and converges on the newest run", async () => {
    type RunPage = Awaited<ReturnType<AppActions["listRunAudits"]>>;
    const resolvers: Array<(value: RunPage) => void> = [];
    let inFlight = 0;
    let maxInFlight = 0;
    const listRunAudits = vi.fn(() => new Promise<RunPage>((resolve) => {
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      resolvers.push((value) => { inFlight -= 1; resolve(value); });
    }));
    const api = actions({ listRunAudits });
    const view = renderInspector({ conversation: conversation, refreshVersion: 0, actions: api });

    view.rerender({ conversation: { ...conversation, currentRunId: "run-2" }, refreshVersion: 1, actions: api });
    view.rerender({ conversation: { ...conversation, currentRunId: "run-3" }, refreshVersion: 2, actions: api });
    expect(listRunAudits).toHaveBeenCalledTimes(1);
    expect(maxInFlight).toBe(1);

    await act(async () => resolvers.shift()?.({
      items: [{ id: "run-1", provider: "codex", status: "completed", reason: "continuity", routingTruncated: false, hasHandoff: false }],
      nextCursor: null,
    }));
    await waitFor(() => expect(listRunAudits).toHaveBeenCalledTimes(2));
    await act(async () => resolvers.shift()?.({
      items: [{ id: "run-3", provider: "claude", status: "running", reason: "manualOverride", routingTruncated: false, hasHandoff: true }],
      nextCursor: null,
    }));

    expect(await screen.findByRole("button", { name: "Inspect Claude run 1" })).toBeVisible();
    expect(maxInFlight).toBe(1);
  });

  it("does not inspect Git work for streamed invalidations and coalesces explicit refreshes", async () => {
    let resolve!: (value: Awaited<ReturnType<ConversationActions["inspectWorkspace"]>>) => void;
    const inspectWorkspace = vi.fn(() => new Promise<Awaited<ReturnType<ConversationActions["inspectWorkspace"]>>>((next) => { resolve = next; }));
    const api = actions({ inspectWorkspace });
    const view = renderInspector({ conversation: conversation, refreshVersion: 0, actions: api });
    for (let version = 1; version <= 100; version += 1) {
      view.rerender({ conversation: conversation, refreshVersion: version, actions: api });
    }
    expect(inspectWorkspace).toHaveBeenCalledTimes(1);
    await act(async () => resolve((await actions().inspectWorkspace({ conversationId: conversation.id }))));
    const refresh = await screen.findByRole("button", { name: "Refresh inspector" });
    expect(screen.getByText(/New conversation activity is available/)).toBeVisible();
    click(refresh);
    click(refresh);
    expect(inspectWorkspace).toHaveBeenCalledTimes(2);
  });

  it("shows exact routing, workspace, handoff, provider versions, and cleanup evidence", async () => {
    renderInspector({ conversation: conversation, refreshVersion: 0, actions: actions() });
    expect(await screen.findByText("Continued with Codex for this line of work.")).toBeVisible();
    expect(screen.getByText("7 active descendants")).toBeVisible();
    expect(screen.getByText("src/app.ts")).toBeVisible();
    expect(screen.getByText("/app-support/worktrees/conversation-1")).toBeVisible();
    expect(screen.getByText("Prompting Time owned")).toBeVisible();
    expect(screen.getByText(/Codex \(3 recent root runs, stable order 0\)/)).toBeVisible();
    expect(screen.getByText(/Cleanup blocked: Modified tracked files/)).toBeVisible();
    expect(screen.getByText("Codex 0.144.1")).toBeVisible();
    expect(screen.getByText("Imported context: preserve the API boundary.")).toBeVisible();
    expect(screen.getByText(/Claude: unavailable.*unauthenticated/i)).toBeVisible();
  });

  it("keeps section collapse as local presentation state", async () => {
    renderInspector({ conversation: conversation, refreshVersion: 0, actions: actions() });
    await screen.findByText("Continued with Codex for this line of work.");
    click(screen.getByRole("button", { name: "Collapse Routing" }));
    expect(screen.queryByText("Continued with Codex for this line of work.")).not.toBeInTheDocument();
    click(screen.getByRole("button", { name: "Expand Routing" }));
    expect(screen.getByText("Continued with Codex for this line of work.")).toBeVisible();
  });

  it("puts its sections under the Inspector's heading, each fold named by its section", async () => {
    const workspace = await actions().inspectWorkspace({ conversationId: "conversation-1" });
    const api = actions({ inspectWorkspace: vi.fn().mockResolvedValue({ ...workspace, activeDescendantCount: 1 }) });
    renderInspector({ conversation, refreshVersion: 0, actions: api });
    expect(await screen.findByText("1 active descendant")).toBeVisible();
    expect(screen.getAllByRole("heading", { level: 3 }).map((heading) => heading.textContent)).toEqual([
      "Provider run history", "Routing", "Workspace", "Active child conversations", "Context handoff", "Provider versions", "Diagnostics",
    ]);
    click(screen.getByRole("button", { name: "Collapse Active child conversations" }));
    expect(screen.queryByText("1 active descendant")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Expand Active child conversations" })).toHaveAttribute("aria-expanded", "false");
  });
});
