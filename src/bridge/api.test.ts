import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  BridgeError,
  archiveConversation,
  listArchivedConversations,
  restoreConversation,
  createConversation,
  getBootstrap,
  inspectWorkspace,
  inspectProject,
  interruptRun,
  listConversations,
  loadConversation,
  listChildConversations,
  loadConversationPath,
  loadApprovalDetail,
  loadApprovalQuestions,
  loadApprovals,
  loadEventDetail,
  listRunAudits,
  loadRunAudit,
  listenToAppEvents,
  listenToMenuBar,
  loadTimeline,
  loadDiagnostics,
  pickProjectDirectory,
  pickPluginArchive,
  pickPluginFolder,
  installPlugin,
  uploadPlugin,
  listPlugins,
  pluginRequest,
  savePluginSettings,
  openUrl,
  openPluginFile,
  stopPlugin,
  startPlugin,
  readPluginLog,
  loadExecutionSettings,
  saveExecutionSettings,
  installExecutionProvider,
  checkExecutionProvider,
  setExecutionProviderKey,
  respondToApproval,
  steerRun,
  submitMessage,
  setThinkingPreference,
  setModelChoice,
  setRoutingProfile,
  listModelChoices,
  setContextBudget,
  updateMenuBar,
} from "./api";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  Channel: class {
    constructor(public onmessage: (message: unknown) => void = () => {}) {}
  },
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));

const invokeMock = vi.mocked(invoke);
const listenMock = vi.mocked(listen);

describe("desktop bridge", () => {
  it("calls the execution commands by their wire names", async () => {
    for (let call = 0; call < 5; call += 1) invokeMock.mockResolvedValueOnce(undefined);
    await loadExecutionSettings({ instance: "cloud" });
    await saveExecutionSettings({ instance: "cloud", changes: [
      { kind: "job", section: "wooper", job: "review", provider: "coreweave" },
      { kind: "setting", section: "golem", key: "calls_image", value: null },
    ] });
    await installExecutionProvider({ instance: "cloud", source: { kind: "archive", path: "/tmp/fake.tar.gz", sha256: "a".repeat(64) } });
    await checkExecutionProvider({ instance: "cloud", provider: "coreweave" });
    await setExecutionProviderKey({ instance: "cloud", provider: "coreweave", key: "fixture-key" });

    expect(invokeMock.mock.calls).toEqual([
      ["load_execution_settings", { instance: "cloud" }],
      ["save_execution_settings", { instance: "cloud", request: { changes: [
        { kind: "job", section: "wooper", job: "review", provider: "coreweave" },
        { kind: "setting", section: "golem", key: "calls_image", value: null },
      ] } }],
      ["install_execution_provider", { instance: "cloud", request: {
        source: { kind: "archive", path: "/tmp/fake.tar.gz", sha256: "a".repeat(64) },
      } }],
      ["check_execution_provider", { instance: "cloud", request: { provider: "coreweave" } }],
      ["set_execution_provider_key", { instance: "cloud", request: { provider: "coreweave", key: "fixture-key" } }],
    ]);
  });

  it.each([200000, 300000, 400000, 500000] as const)("saves the %i-token context budget", async (tokens) => {
    invokeMock.mockResolvedValueOnce(undefined);
    await setContextBudget({ instance: "local", conversationId: "fixture", preference: { kind: "tokens", tokens } });
    expect(invokeMock).toHaveBeenCalledExactlyOnceWith("set_context_budget", { instance: "local", request: {
      conversationId: "fixture", preference: { kind: "tokens", tokens },
    } });
  });

  it("saves provider default without retaining a token override", async () => {
    invokeMock.mockResolvedValueOnce(undefined);
    await setContextBudget({ instance: "local", conversationId: "fixture", preference: { kind: "providerDefault" } });
    expect(invokeMock).toHaveBeenCalledExactlyOnceWith("set_context_budget", { instance: "local", request: {
      conversationId: "fixture", preference: { kind: "providerDefault" },
    } });
  });

  it("sends an explicit frozen context budget", async () => {
    invokeMock.mockResolvedValueOnce(undefined);
    const request = {
      conversationId: "fixture", text: "hello", commandId: "command", providerOverride: null,
      contextBudget: { kind: "tokens" as const, tokens: 400000 },
    };
    await submitMessage({ instance: "local", ...request });
    expect(invokeMock).toHaveBeenCalledExactlyOnceWith("submit_message", { instance: "local", request });
  });

  it("saves a conversation's model for a provider and its routing profile on its instance", async () => {
    invokeMock.mockResolvedValue(undefined);
    await setModelChoice({ instance: "cloud", conversationId: "fixture", provider: "claude", model: "opus" });
    expect(invokeMock).toHaveBeenLastCalledWith("set_model_choice", { instance: "cloud", request: {
      conversationId: "fixture", provider: "claude", model: "opus",
    } });
    await setModelChoice({ instance: "local", conversationId: "fixture", provider: "devin", model: null });
    expect(invokeMock).toHaveBeenLastCalledWith("set_model_choice", { instance: "local", request: {
      conversationId: "fixture", provider: "devin", model: null,
    } });
    await setRoutingProfile({ instance: "local", conversationId: "fixture", routingProfile: "usageBalance" });
    expect(invokeMock).toHaveBeenLastCalledWith("set_routing_profile", { instance: "local", request: {
      conversationId: "fixture", routingProfile: "usageBalance",
    } });
  });

  it("lists a provider's model choices from the instance named", async () => {
    const choices = { ai: "devin", fetchedAt: "2026-12-25T00:00:00Z", stale: false, families: [] };
    invokeMock.mockResolvedValueOnce(choices);
    await expect(listModelChoices({ instance: "local", provider: "devin", refresh: true })).resolves.toEqual(choices);
    expect(invokeMock).toHaveBeenCalledExactlyOnceWith("list_model_choices", { instance: "local", request: {
      provider: "devin", refresh: true,
    } });
  });

  it("saves an explicit thinking preference without sending a message", async () => {
    invokeMock.mockResolvedValueOnce(undefined);
    await setThinkingPreference({ instance: "local", conversationId: "fixture", preference: { kind: "manual", level: "high" } });
    expect(invokeMock).toHaveBeenCalledExactlyOnceWith("set_thinking_preference", { instance: "local", request: {
      conversationId: "fixture", preference: { kind: "manual", level: "high" },
    } });
  });
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("passes the steps a plugin action reports to the caller of that run", async () => {
    invokeMock.mockResolvedValueOnce({ exitCode: 0 });
    const steps: string[] = [];
    await pluginRequest({ instance: "cloud", plugin: "fixture", action: "fix", args: [], confirmedFingerprint: "a".repeat(64) }, (step) => steps.push(step));
    const progress = (invokeMock.mock.lastCall?.[1] as { progress: Channel<string> }).progress;
    progress.onmessage("Committing fix 1 of 2");
    progress.onmessage("Committing fix 2 of 2");
    expect(steps).toEqual(["Committing fix 1 of 2", "Committing fix 2 of 2"]);
  });

  it("selects one native directory", async () => {
    vi.mocked(open).mockResolvedValueOnce("/tmp/synthetic-project");

    expect(await pickProjectDirectory()).toBe("/tmp/synthetic-project");
    expect(open).toHaveBeenCalledWith({
      directory: true,
      multiple: false,
      title: "Choose a project folder",
    });
  });

  it("selects one plugin folder, or one release archive", async () => {
    vi.mocked(open).mockResolvedValueOnce("/tmp/synthetic-plugin").mockResolvedValueOnce("/tmp/synthetic-plugin.tar.gz");

    expect(await pickPluginFolder()).toBe("/tmp/synthetic-plugin");
    expect(await pickPluginArchive()).toBe("/tmp/synthetic-plugin.tar.gz");
    expect(vi.mocked(open).mock.calls).toEqual([
      [{ directory: true, multiple: false, title: "Choose a plugin folder" }],
      [{ directory: false, multiple: false, title: "Choose a plugin release archive", filters: [{ name: "Release archive", extensions: ["gz", "tgz"] }] }],
    ]);
  });

  it("preserves native cancellation", async () => {
    vi.mocked(open).mockResolvedValueOnce(null);

    expect(await pickProjectDirectory()).toBeNull();
  });

  it("reports picker failure with recovery guidance", async () => {
    vi.mocked(open).mockRejectedValueOnce(new Error("synthetic failure"));

    await expect(pickProjectDirectory()).rejects.toEqual(new BridgeError(
      "folder-picker",
      "Prompting Time could not open the folder picker.",
      "Try choosing the folder again.",
    ));
  });

  it("uses the exact command names and camel-case request envelope", async () => {
    invokeMock.mockResolvedValue({ runId: "run-1", status: "queued" });

    await submitMessage({
      instance: "local",
      conversationId: "c-1",
      text: "hello",
      providerOverride: null,
      commandId: "cmd-1",
    });

    expect(invokeMock).toHaveBeenCalledWith("submit_message", {
      instance: "local",
      request: {
        conversationId: "c-1",
        text: "hello",
        providerOverride: null,
        commandId: "cmd-1",
      },
    });
  });

  it("wraps every request-response command", async () => {
    invokeMock.mockResolvedValue(undefined);
    await getBootstrap();
    await listConversations({ instance: "cloud", cursor: null, limit: 25 });
    await loadConversation({ instance: "cloud", conversationId: "c-1" });
    await loadTimeline({ instance: "cloud", conversationId: "c-1", cursor: null, limit: 50 });
    await loadDiagnostics({ instance: "cloud", conversationId: "c-1", cursor: null, limit: 30 });
    await listChildConversations({ instance: "cloud", parentId: "c-1", cursor: "child-cursor", limit: 20 });
    await loadConversationPath({ instance: "cloud", conversationId: "child-1" });
    await loadEventDetail({ instance: "cloud", eventId: "event-1" });
    await loadApprovals({ instance: "cloud", conversationId: "c-1", cursor: null, limit: 100, kind: "pending" });
    await loadApprovalDetail({ instance: "cloud", approvalId: "approval-1" });
    await loadApprovalQuestions({ instance: "cloud", approvalId: "approval-1", cursor: null, limit: 50 });
    await createConversation({
      instance: "cloud",
      title: "Projectless chat",
      objective: "Explore an idea",
      constraints: [],
      workspace: { kind: "projectless" },
      routingProfile: "balanced",
    });
    await steerRun({ instance: "cloud", conversationId: "c-1", runId: "run-1", text: "focus on tests" });
    await respondToApproval({
      instance: "cloud",
      approvalId: "approval-1",
      response: { kind: "approved" },
    });
    await interruptRun({ instance: "cloud", conversationId: "c-1", runId: "run-1" });
    await archiveConversation({ instance: "cloud", conversationId: "c-1" });
    await listArchivedConversations({ instance: "cloud", cursor: null, limit: 50 });
    await restoreConversation({ instance: "cloud", conversationId: "c-1" });
    await inspectWorkspace({ instance: "cloud", conversationId: "c-1" });
    await inspectProject({ path: "/repo" });
    await listRunAudits({ instance: "cloud", conversationId: "c-1", cursor: null, limit: 10 });
    await loadRunAudit({ instance: "cloud", conversationId: "c-1", runId: "run-1" });
    await listPlugins({ instance: "cloud" });
    await installPlugin({ instance: "cloud", source: { kind: "folder", path: "/tmp/plugin" }, access: null });
    await uploadPlugin({ path: "/tmp/plugin-0.1.0.tar.gz", sha256: "f".repeat(64), access: null });
    await pluginRequest({ instance: "cloud", plugin: "fixture", action: "submit", args: ["run-1"], confirmedFingerprint: null });
    await savePluginSettings({ instance: "cloud", plugin: "fixture", values: "{}" });
    await openUrl("https://github.com/synthetic-org/repo/pull/74");
    await openPluginFile({ instance: "cloud", plugin: "fixture", path: "/state/fixture/runs/1.png" });
    await stopPlugin({ instance: "cloud", plugin: "fixture" });
    await startPlugin({ instance: "cloud", plugin: "fixture" });
    await readPluginLog({ instance: "cloud", plugin: "fixture" });

    expect(invokeMock.mock.calls).toEqual([
      ["bootstrap"],
      ["list_conversations", { instance: "cloud", request: { cursor: null, limit: 25 } }],
      ["load_conversation", { instance: "cloud", request: { conversationId: "c-1" } }],
      [
        "load_timeline",
        { instance: "cloud", request: { conversationId: "c-1", cursor: null, limit: 50 } },
      ],
      ["load_diagnostics", { instance: "cloud", request: { conversationId: "c-1", cursor: null, limit: 30 } }],
      [
        "list_child_conversations",
        { instance: "cloud", request: { parentId: "c-1", cursor: "child-cursor", limit: 20 } },
      ],
      ["load_conversation_path", { instance: "cloud", request: { conversationId: "child-1" } }],
      ["load_event_detail", { instance: "cloud", request: { eventId: "event-1" } }],
      [
        "load_approvals",
        {
          instance: "cloud",
          request: {
            conversationId: "c-1",
            cursor: null,
            limit: 100,
            kind: "pending",
          },
        },
      ],
      ["load_approval_detail", { instance: "cloud", request: { approvalId: "approval-1" } }],
      [
        "load_approval_questions",
        { instance: "cloud", request: { approvalId: "approval-1", cursor: null, limit: 50 } },
      ],
      [
        "create_conversation",
        {
          instance: "cloud",
          request: {
            title: "Projectless chat",
            objective: "Explore an idea",
            constraints: [],
            workspace: { kind: "projectless" },
            routingProfile: "balanced",
          },
        },
      ],
      ["steer_run", { instance: "cloud", request: { conversationId: "c-1", runId: "run-1", text: "focus on tests" } }],
      [
        "respond_to_approval",
        {
          instance: "cloud",
          request: {
            approvalId: "approval-1",
            response: { kind: "approved" },
          },
        },
      ],
      ["interrupt_run", { instance: "cloud", request: { conversationId: "c-1", runId: "run-1" } }],
      ["archive_conversation", { instance: "cloud", request: { conversationId: "c-1" } }],
      ["list_archived_conversations", { instance: "cloud", request: { cursor: null, limit: 50 } }],
      ["restore_conversation", { instance: "cloud", request: { conversationId: "c-1" } }],
      ["inspect_workspace", { instance: "cloud", request: { conversationId: "c-1" } }],
      ["inspect_project", { request: { path: "/repo" } }],
      ["list_run_audits", { instance: "cloud", request: { conversationId: "c-1", cursor: null, limit: 10 } }],
      ["load_run_audit", { instance: "cloud", request: { conversationId: "c-1", runId: "run-1" } }],
      ["list_plugins", { instance: "cloud" }],
      ["install_plugin", { instance: "cloud", request: { source: { kind: "folder", path: "/tmp/plugin" }, access: null } }],
      ["upload_plugin", { request: { path: "/tmp/plugin-0.1.0.tar.gz", sha256: "f".repeat(64), access: null }, progress: expect.any(Channel) }],
      ["plugin_request", { instance: "cloud", request: { plugin: "fixture", action: "submit", args: ["run-1"], confirmedFingerprint: null }, progress: expect.any(Channel) }],
      ["save_plugin_settings", { instance: "cloud", request: { plugin: "fixture", values: "{}" } }],
      ["plugin:opener|open_url", { url: "https://github.com/synthetic-org/repo/pull/74" }],
      ["open_plugin_file", { instance: "cloud", request: { plugin: "fixture", path: "/state/fixture/runs/1.png" } }],
      ["stop_plugin", { instance: "cloud", request: { plugin: "fixture" } }],
      ["start_plugin", { instance: "cloud", request: { plugin: "fixture" } }],
      ["read_plugin_log", { instance: "cloud", request: { plugin: "fixture" } }],
    ]);
  });

  it("decodes sanitized command errors", async () => {
    invokeMock.mockRejectedValue({
      code: "provider-unavailable",
      message: "No provider is currently available.",
      action: "Log in to an installed provider and retry.",
    });

    await expect(getBootstrap()).rejects.toEqual(
      new BridgeError(
        "provider-unavailable",
        "No provider is currently available.",
        "Log in to an installed provider and retry.",
      ),
    );
  });

  it.each([
    ["opaque object", { message: "private provider payload", raw: { sessionId: "native-secret" } }],
    ["generic error", new Error("private provider payload")],
  ])("does not expose %s rejection payloads", async (_name, rejection) => {
    invokeMock.mockRejectedValue(rejection);

    await expect(getBootstrap()).rejects.toEqual(
      new BridgeError(
        "internal",
        "Prompting Time could not complete the request.",
        null,
      ),
    );
  });

  it("classifies an unstructured submit rejection, or the shell's outcome-unknown, as unknown", async () => {
    invokeMock.mockRejectedValue(new Error("private transport rejection"));

    await expect(submitMessage({
      instance: "local",
      conversationId: "c-1",
      text: "hello",
      providerOverride: null,
      commandId: "cmd-1",
    })).rejects.toEqual(new BridgeError(
      "outcome-unknown",
      "Prompting Time could not confirm whether the message was accepted.",
      "Retry this logical send.",
    ));

    invokeMock.mockRejectedValue({ code: "internal", message: "Safe internal failure", action: null });
    await expect(submitMessage({ instance: "local", conversationId: "c-1", text: "hello", providerOverride: null, commandId: "cmd-2" }))
      .rejects.toEqual(new BridgeError("internal", "Safe internal failure", null));

    // The shell's answer for a cloud call that was sent but never answered.
    invokeMock.mockRejectedValue({ code: "outcome-unknown", message: "The connection to the cloud instance was lost.", action: null });
    await expect(submitMessage({ instance: "cloud", conversationId: "c-1", text: "hello", providerOverride: null, commandId: "cmd-3" }))
      .rejects.toEqual(new BridgeError(
        "outcome-unknown",
        "Prompting Time could not confirm whether the message was accepted.",
        "Retry this logical send.",
      ));

    invokeMock.mockRejectedValue(new Error("private read rejection"));
    await expect(getBootstrap()).rejects.toEqual(new BridgeError(
      "internal", "Prompting Time could not complete the request.", null,
    ));
  });

  it("subscribes to the single app event and returns its unsubscriber", async () => {
    const unlisten = vi.fn();
    const handler = vi.fn();
    listenMock.mockResolvedValue(unlisten);

    const unsubscribe = await listenToAppEvents(handler);
    const event = {
      sequence: 1,
      kind: "conversationChanged" as const,
      instance: "cloud" as const,
      conversationId: "c-1",
    };
    const listener = listenMock.mock.calls[0]?.[1];
    listener?.({ event: "prompting-time://app-event", id: 1, payload: event });
    unsubscribe();

    expect(listenMock).toHaveBeenCalledWith(
      "prompting-time://app-event",
      expect.any(Function),
    );
    expect(handler).toHaveBeenCalledWith(event);
    expect(unlisten).toHaveBeenCalledOnce();
  });

  it("updates the menu bar extra and hears its choices on their own event", async () => {
    invokeMock.mockResolvedValueOnce(null);
    const request = { visible: true, chats: [], agents: [], needsYou: 2 };
    await updateMenuBar(request);
    expect(invokeMock).toHaveBeenCalledExactlyOnceWith("update_menu_bar", { request });

    const unlisten = vi.fn();
    const handler = vi.fn();
    listenMock.mockResolvedValue(unlisten);
    const unsubscribe = await listenToMenuBar(handler);
    expect(listenMock).toHaveBeenCalledWith("prompting-time://menu-bar", expect.any(Function));
    const command = { kind: "agent" as const, plugin: "wooper", action: "poll" as const };
    listenMock.mock.calls[0]?.[1]?.({ event: "prompting-time://menu-bar", id: 1, payload: command });
    unsubscribe();
    expect(handler).toHaveBeenCalledWith(command);
    expect(unlisten).toHaveBeenCalledOnce();
  });

  it("keeps provider-native payload fields out of ordinary snapshots", async () => {
    invokeMock.mockResolvedValue({
      items: [
        {
          id: "event-1",
          conversationId: "c-1",
          runId: "run-1",
          agentId: "agent-1",
          sequence: 1,
          kind: "progress",
          presentation: "normal",
          content: "Working",
        },
      ],
      nextCursor: null,
    });

    const snapshot = await loadTimeline({
      instance: "local",
      conversationId: "c-1",
      cursor: null,
      limit: 50,
    });

    expect(JSON.stringify(snapshot)).not.toMatch(
      /native(Session|Item|Thread|Request|Payload|Id)/i,
    );
  });
});
