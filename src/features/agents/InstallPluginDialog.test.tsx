import { fireEvent, screen, waitFor, within } from "@testing-library/dom";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { PluginAccessQuestion, PluginNeed, PluginSource } from "../../bridge/types";
import { axeViolations, cleanup, render } from "../../test/render";
import { InstallPluginDialog } from "./InstallPluginDialog";

const sha256 = "c".repeat(64);
const url = "https://github.com/example-org/cleaner/releases/download/v0.3.0/cleaner-0.3.0.tar.gz";

function question(overrides: Partial<PluginAccessQuestion> = {}): PluginAccessQuestion {
  return { name: "cleaner", title: "Cleaner", version: "0.3.0", replaces: null, asks: ["machine_storage"], ownUser: true, ...overrides };
}

type Install = (source: PluginSource, access: PluginNeed[] | null, onProgress: (step: string) => void) => Promise<PluginAccessQuestion | null>;

/** Renders the release URL dialog over `onInstall`, fills it in, and presses Install. */
async function askToInstall(onInstall: Install) {
  const onCancel = vi.fn();
  render(() => <InstallPluginDialog kind="release" path={null} instance="cloud" onInstall={onInstall} onCancel={onCancel} />);
  const dialog = await screen.findByRole("alertdialog", { name: "Install from a release URL" });
  fireEvent.input(within(dialog).getByRole("textbox", { name: "Release URL" }), { target: { value: url } });
  fireEvent.input(within(dialog).getByRole("textbox", { name: "SHA-256" }), { target: { value: sha256 } });
  flush();
  fireEvent.click(within(dialog).getByRole("button", { name: "Install" }));
  flush();
  return { onCancel };
}

const source: PluginSource = { kind: "release", url, sha256 };

describe("InstallPluginDialog", () => {
  it("names each thing a new plugin asks for as a risk, and installs with access, without it, or not at all", async () => {
    for (const [button, access] of [["Install and allow", ["machine_storage"]], ["Install without access", []]] as const) {
      const onInstall = vi.fn<Install>().mockResolvedValueOnce(question()).mockResolvedValueOnce(null);
      await askToInstall(onInstall);
      const asked = await screen.findByRole("alertdialog", { name: "Install Cleaner 0.3.0?" });
      expect(onInstall).toHaveBeenNthCalledWith(1, source, null, expect.any(Function));
      const risks = within(within(asked).getByRole("list", { name: "What it asks for" })).getAllByRole("listitem");
      expect(risks.map((risk) => risk.querySelector("strong")!.textContent)).toEqual([
        "Cleaner can see and remove files anywhere on this cloud machine, except Prompting Time's secrets and database.",
      ]);
      expect(within(asked).getByRole("button", { name: "Cancel" })).toBeEnabled();
      expect(await axeViolations()).toEqual([]);
      fireEvent.click(within(asked).getByRole("button", { name: button }));
      flush();
      await waitFor(() => expect(onInstall).toHaveBeenCalledTimes(2));
      expect(onInstall).toHaveBeenLastCalledWith(source, [...access], expect.any(Function));
      cleanup();
    }

    const onInstall = vi.fn<Install>().mockResolvedValueOnce(question());
    const { onCancel } = await askToInstall(onInstall);
    fireEvent.click(within(await screen.findByRole("alertdialog", { name: "Install Cleaner 0.3.0?" })).getByRole("button", { name: "Cancel" }));
    flush();
    await waitFor(() => expect(onCancel).toHaveBeenCalledOnce());
    expect(onInstall).toHaveBeenCalledOnce();
  });

  it("asks an update only about what it adds, and keeps the installed version when declined", async () => {
    const onInstall = vi.fn<Install>().mockResolvedValueOnce(question({ version: "0.4.0", replaces: "0.3.0", asks: ["machine_storage"] })).mockResolvedValueOnce(null);
    const { onCancel } = await askToInstall(onInstall);
    const asked = await screen.findByRole("alertdialog", { name: "Update Cleaner 0.3.0 → 0.4.0?" });
    expect(asked).toHaveTextContent("New in this version, Cleaner asks to:");
    expect(within(asked).getAllByRole("listitem")).toHaveLength(1);
    expect(within(asked).queryByRole("button", { name: "Install without access" })).toBeNull();
    fireEvent.click(within(asked).getByRole("button", { name: "Keep 0.3.0" }));
    flush();
    await waitFor(() => expect(onCancel).toHaveBeenCalledOnce());
    cleanup();

    const again = vi.fn<Install>().mockResolvedValueOnce(question({ version: "0.4.0", replaces: "0.3.0", asks: ["machine_storage"] })).mockResolvedValueOnce(null);
    await askToInstall(again);
    fireEvent.click(within(await screen.findByRole("alertdialog", { name: "Update Cleaner 0.3.0 → 0.4.0?" })).getByRole("button", { name: "Update and allow" }));
    flush();
    await waitFor(() => expect(again).toHaveBeenLastCalledWith(source, ["machine_storage"], expect.any(Function)));
  });

  it("says plainly what the Forge key lets a plugin do, and on the Mac that only the cloud instance uses it", async () => {
    const onInstall = vi.fn<Install>().mockResolvedValueOnce(question({ asks: ["forge_key"] })).mockResolvedValueOnce(null);
    await askToInstall(onInstall);
    const asked = await screen.findByRole("alertdialog", { name: "Install Cleaner 0.3.0?" });
    const [risk] = within(within(asked).getByRole("list", { name: "What it asks for" })).getAllByRole("listitem");
    expect(risk!.querySelector("strong")).toHaveTextContent(
      "Your W&B API key: this plugin can create sandboxes billed to you, and read and change your Forge secrets and anything else your W&B account can.",
    );
    expect(risk).toHaveTextContent("On the cloud instance, Cleaner's commands get the key set in Settings → Execution as WANDB_API_KEY. Allowing it or removing access restarts Cleaner.");
    expect(within(asked).getByRole("button", { name: "Install without access" })).toBeEnabled();
    fireEvent.click(within(asked).getByRole("button", { name: "Install and allow" }));
    flush();
    await waitFor(() => expect(onInstall).toHaveBeenLastCalledWith(source, ["forge_key"], expect.any(Function)));
    cleanup();

    const onMac = vi.fn<Install>().mockResolvedValueOnce(question({ asks: ["forge_key"], ownUser: false })).mockResolvedValueOnce(null);
    await askToInstall(onMac);
    const mac = await screen.findByRole("alertdialog", { name: "Install Cleaner 0.3.0?" });
    expect(mac).toHaveTextContent("what Cleaner asks for applies only on a cloud machine.");
    expect(within(mac).queryByRole("list")).toBeNull();
    fireEvent.click(within(mac).getByRole("button", { name: "Install" }));
    flush();
    await waitFor(() => expect(onMac).toHaveBeenLastCalledWith(source, ["forge_key"], expect.any(Function)));
  });

  it("says in one line that a plugin on the Mac runs as you, and keeps a refused install's reason", async () => {
    const onInstall = vi.fn<Install>().mockResolvedValueOnce(question({ ownUser: false })).mockRejectedValueOnce(new Error("The plugin's manifest is invalid: fixture reason"));
    await askToInstall(onInstall);
    const asked = await screen.findByRole("alertdialog", { name: "Install Cleaner 0.3.0?" });
    expect(asked).toHaveTextContent("On this Mac, plugins run as you and can already read and delete your files; what Cleaner asks for applies only on a cloud machine.");
    expect(within(asked).queryByRole("list")).toBeNull();
    expect(within(asked).queryByRole("button", { name: "Install without access" })).toBeNull();
    fireEvent.click(within(asked).getByRole("button", { name: "Install" }));
    flush();
    expect(await within(asked).findByRole("alert")).toHaveTextContent("The plugin's manifest is invalid: fixture reason");
    expect(onInstall).toHaveBeenLastCalledWith(source, ["machine_storage"], expect.any(Function));
  });
});
