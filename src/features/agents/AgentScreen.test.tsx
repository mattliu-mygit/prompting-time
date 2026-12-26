import { fireEvent, screen, waitFor } from "@testing-library/dom";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { PluginFilesChange } from "../../app/store";
import type { PluginSnapshot } from "../../bridge/types";
import { actionResult, fixturePlugin, fixtureSettings, fixtureStatus } from "../../test/plugins";
import { axeViolations, render, settle } from "../../test/render";
import type { AgentTab } from "./agentMenu";
import { AgentScreen } from "./AgentScreen";

const controlled = fixturePlugin({ actions: [
  ...fixturePlugin().actions,
  { name: "round", title: "Poll now", description: "Runs a round now.", confirm: false },
] });

function renderAgent(options: { plugin?: PluginSnapshot; status?: Record<string, unknown>; tab?: AgentTab; log?: string; error?: string } = {}) {
  const onTab = vi.fn();
  let listener: ((change: PluginFilesChange) => void) | null = null;
  const readPluginLog = vi.fn(async () => ({ path: "/synthetic/plugins/wooper.log", text: options.log ?? "round started\ngh: could not reach GitHub\nround done", truncated: false }));
  render(() => (
    <AgentScreen
      plugin={options.plugin ?? controlled}
      status={{ value: fixtureStatus("Running · next poll 3:45 PM", options.status), error: null }}
      tab={options.tab ?? "logs"}
      onTab={onTab}
      error={options.error ?? null}
      actions={{ pluginRequest: vi.fn(async () => actionResult({ stdout: JSON.stringify(fixtureSettings) })), savePluginSettings: vi.fn(), openUrl: vi.fn(), openPluginFile: vi.fn(), startPlugin: vi.fn() }}
      controls={{ readPluginLog, removePluginAccess: vi.fn(), allowPluginAccess: vi.fn() }}
      onPluginFilesChange={(next) => {
        listener = next;
        return () => {};
      }}
      onOpenPage={vi.fn()}
    />
  ));
  /** Says the plugin's files changed, as they do while it works, so its log is read again. */
  const filesChanged = () => listener?.({ plugin: "wooper" } as PluginFilesChange);
  return { onTab, readPluginLog, filesChanged };
}

describe("a plugin's Logs and Settings", () => {
  it("has the tabs Logs and Settings, and shows why the last control failed", async () => {
    const { onTab } = renderAgent({ error: "wooper: Docker isn't running" });
    expect(screen.getByRole("alert")).toHaveTextContent("wooper: Docker isn't running");
    expect(screen.getAllByRole("tab").map((tab) => tab.textContent)).toEqual(["Logs", "Settings"]);
    // The header holds the name, the status words, and the controls; the screen repeats none of them.
    expect(screen.queryByRole("heading", { name: "Wooper" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Poll now" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("tab", { name: "Settings" }));
    expect(onTab).toHaveBeenCalledWith("settings");
    expect(await axeViolations()).toEqual([]);
  });

  it("shows the log with a search that keeps matching lines and a copy of them", async () => {
    const { readPluginLog, filesChanged } = renderAgent({ tab: "logs" });
    await settle();
    expect(readPluginLog).toHaveBeenCalledWith("wooper");
    const log = screen.getByLabelText("Wooper's log");
    expect(log).toHaveTextContent("round started gh: could not reach GitHub round done");
    // The count shows; screen readers hear it only as the search changes.
    expect(screen.getByText("3 lines", { selector: ".agent-muted" })).toBeInTheDocument();
    const status = () => screen.getAllByRole("status").find((element) => element.classList.contains("visually-hidden"))!;
    expect(status()).toHaveTextContent(/^$/);
    fireEvent.input(screen.getByRole("textbox", { name: "Search the log" }), { target: { value: "github" } });
    flush();
    expect(log.textContent).toBe("gh: could not reach GitHub");
    expect(screen.getByText("1 line", { selector: ".agent-muted" })).toBeInTheDocument();
    expect(status()).toHaveTextContent("1 line");
    // A read just after the search keeps the status, so a busy screen reader still says it; one
    // after it has stood 3 s updates the count without announcing it, and empties the status.
    const searched = Date.now();
    const now = vi.spyOn(Date, "now").mockReturnValue(searched + 1_000);
    readPluginLog.mockResolvedValueOnce({ path: "/synthetic/plugins/wooper.log", text: "gh: could not reach GitHub\nround started", truncated: false });
    filesChanged();
    await waitFor(() => expect(readPluginLog).toHaveBeenCalledTimes(2));
    await settle();
    expect(status()).toHaveTextContent("1 line");
    // With no read after it, the status still empties once the 3 s are up.
    await waitFor(() => expect(status()).toHaveTextContent(/^$/), { timeout: 3_000 });
    now.mockReturnValue(searched + 3_000);
    readPluginLog.mockResolvedValueOnce({ path: "/synthetic/plugins/wooper.log", text: "gh: could not reach GitHub\ngh: could not reach GitHub again", truncated: false });
    filesChanged();
    await waitFor(() => expect(screen.getByText("2 lines", { selector: ".agent-muted" })).toBeInTheDocument());
    expect(status()).toHaveTextContent(/^$/);
    now.mockRestore();
    expect(screen.getByText("2 lines", { selector: ".agent-muted" }).closest('[role="status"], [aria-live]')).toBeNull();
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    fireEvent.click(screen.getByRole("button", { name: "Copy log" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("gh: could not reach GitHub\ngh: could not reach GitHub again"));
    expect(await axeViolations()).toEqual([]);
  });
});
