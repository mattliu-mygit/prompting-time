import { fireEvent, screen, waitFor, within } from "@testing-library/dom";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { PluginActionRequest, PluginActionResult, PluginSnapshot, SavePluginSettingsRequest } from "../../bridge/types";
import { actionResult, fixturePlugin, fixtureSettings } from "../../test/plugins";
import { axeViolations, cleanup, render } from "../../test/render";
import { PluginSettings } from "./PluginSettings";

/** Renders the settings screen over a fake bridge whose get-settings prints `settings`. */
function renderSettings(plugin: PluginSnapshot = fixturePlugin(), settings: unknown = fixtureSettings, onRemoveAccess = vi.fn(async () => {}), onAllowAccess = vi.fn(async () => {})) {
  let printed = settings;
  const pluginRequest = vi.fn(async (request: PluginActionRequest): Promise<PluginActionResult> => {
    expect(request.action).toBe("get-settings");
    return actionResult({ stdout: JSON.stringify(printed) });
  });
  const savePluginSettings = vi.fn<(request: SavePluginSettingsRequest) => Promise<PluginActionResult>>();
  render(() => <PluginSettings plugin={plugin} status={undefined} actions={{ pluginRequest, savePluginSettings, openUrl: vi.fn(), openPluginFile: vi.fn(), startPlugin: vi.fn() }} onRemoveAccess={onRemoveAccess} onAllowAccess={onAllowAccess} />);
  return { pluginRequest, savePluginSettings, onRemoveAccess, onAllowAccess, print: (next: unknown) => { printed = next; } };
}

const input = (element: HTMLElement, value: string) => {
  fireEvent.input(element, { target: { value } });
  flush();
};

/** An invented schema of two groups, for the settings search. */
const searchSchema = JSON.stringify({
  type: "object",
  properties: {
    schedule: {
      title: "Schedule",
      type: "object",
      properties: {
        days: { title: "Days", type: "array", items: { enum: ["mon", "tue", "wed"] } },
        start: { title: "Start", description: "The time of day rounds start, such as 10:00.", type: "string" },
      },
    },
    review: {
      title: "Review",
      type: "object",
      properties: {
        timeout_minutes: { title: "Stop a review after (minutes)", type: "integer", minimum: 1 },
        parallel: { title: "Reviews at once", type: "integer", minimum: 1 },
      },
    },
  },
});
const searchSettings = { schedule: { days: ["mon"], start: "10:00" }, review: { timeout_minutes: 30, parallel: 2 } };

describe("a background agent's settings", () => {
  it("puts its settings first, then About, Process, and Programs below them", async () => {
    renderSettings();
    await screen.findByRole("spinbutton", { name: "Poll every" });
    expect(screen.getAllByRole("heading", { level: 3 }).map((heading) => heading.textContent)).toEqual(["Settings", "About", "Process", "Programs"]);
  });

  it("draws its fields from the settings schema with the values get-settings printed", async () => {
    const { pluginRequest } = renderSettings();
    const every = await screen.findByRole("spinbutton", { name: "Poll every" });
    expect(every).toHaveValue(15);
    expect(every.closest(".pt-field")).toHaveTextContent("minutes");
    expect(screen.getByRole("textbox", { name: "Start" })).toHaveValue("10:00");
    const days = screen.getByRole("group", { name: "Days" });
    expect(within(days).getAllByRole("checkbox").map((box) => [box.closest("label")!.textContent, (box as HTMLInputElement).checked]))
      .toEqual([["Mon", true], ["Tue", true], ["Wed", true], ["Thu", true], ["Fri", true], ["Sat", false], ["Sun", false]]);
    const agent = screen.getByRole("combobox", { name: "Review agent" });
    expect(agent).toHaveValue("devin");
    expect(within(agent).getAllByRole("option").map((option) => option.textContent)).toEqual(["Claude", "Devin"]);
    const claude = screen.getByRole("group", { name: "Claude" });
    expect(within(claude).getByRole("spinbutton", { name: "Most one review may spend" })).toHaveValue(null);
    expect(screen.getByRole("textbox", { name: "Review skills" })).toHaveValue("fixture-review\nfixture-style");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    expect(pluginRequest).toHaveBeenCalledExactlyOnceWith({ plugin: "whooper", action: "get-settings", args: [], confirmedFingerprint: null });
    expect(await axeViolations()).toEqual([]);
  });

  it("saves only the settings the form changed, then shows what the plugin saved", async () => {
    const { savePluginSettings, print } = renderSettings();
    input(await screen.findByRole("spinbutton", { name: "Poll every" }), "30");
    fireEvent.click(within(screen.getByRole("group", { name: "Days" })).getByRole("checkbox", { name: "Fri" }));
    flush();
    savePluginSettings.mockImplementationOnce(async () => {
      print({ ...fixtureSettings, schedule: { ...fixtureSettings.schedule, interval_minutes: 30, days: ["mon", "tue", "wed", "thu"] } });
      return actionResult();
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(screen.getByText("Saved.")).toBeInTheDocument());
    expect(savePluginSettings).toHaveBeenCalledExactlyOnceWith({
      plugin: "whooper",
      values: JSON.stringify({ schedule: { interval_minutes: 30, days: ["mon", "tue", "wed", "thu"] } }),
    });
    expect(screen.getByRole("spinbutton", { name: "Poll every" })).toHaveValue(30);
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it("shows a chosen option as chosen, after the edit and after the save", async () => {
    // Claude is the first option, which a select falls back to, so the fixture starts there.
    const { savePluginSettings, print } = renderSettings(fixturePlugin(), { ...fixtureSettings, jobs: { review: "claude" } });
    const agent = await screen.findByRole("combobox", { name: "Review agent" });
    expect(agent).toHaveValue("claude");
    fireEvent.change(agent, { target: { value: "devin" } });
    flush();
    expect(screen.getByRole("combobox", { name: "Review agent" })).toHaveValue("devin");
    savePluginSettings.mockImplementationOnce(async () => {
      print({ ...fixtureSettings, jobs: { review: "devin" } });
      return actionResult();
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(screen.getByText("Saved.")).toBeInTheDocument());
    expect(savePluginSettings).toHaveBeenCalledExactlyOnceWith({ plugin: "whooper", values: JSON.stringify({ jobs: { review: "devin" } }) });
    expect(screen.getByRole("combobox", { name: "Review agent" })).toHaveValue("devin");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it("shows the plugin's refusal in its own words and keeps the edit", async () => {
    const { savePluginSettings } = renderSettings();
    // 7.5 is in the schema's range, so the form sends it; whether an integer is whole is the plugin's check.
    input(await screen.findByRole("spinbutton", { name: "Stop a poll after" }), "7.5");
    savePluginSettings.mockResolvedValueOnce(actionResult({ exitCode: 1, stderr: "whooper-settings: settings.poll.timeout_minutes is not of type integer\n" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("whooper-settings: settings.poll.timeout_minutes is not of type integer");
    expect(savePluginSettings).toHaveBeenCalledExactlyOnceWith({ plugin: "whooper", values: JSON.stringify({ poll: { timeout_minutes: 7.5 } }) });
    expect(screen.getByRole("spinbutton", { name: "Stop a poll after" })).toHaveValue(7.5);
    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();

    fireEvent.click(screen.getByRole("button", { name: "Revert" }));
    flush();
    expect(screen.getByRole("spinbutton", { name: "Stop a poll after" })).toHaveValue(10);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("says a save worked when reading the settings back after it fails", async () => {
    const { pluginRequest, savePluginSettings } = renderSettings();
    input(await screen.findByRole("spinbutton", { name: "Poll every" }), "30");
    savePluginSettings.mockResolvedValueOnce(actionResult());
    pluginRequest.mockResolvedValueOnce(actionResult({ exitCode: 1, stderr: "whooper-settings: settings file busy\n" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("Saved, but Prompting Time could not read the settings back: whooper-settings: settings file busy");
    expect(savePluginSettings).toHaveBeenCalledOnce();
  });

  it("says beside a number outside its schema's range what it must be, and keeps Save off until every field is in range", async () => {
    const { savePluginSettings } = renderSettings();
    const answer = await screen.findByRole("spinbutton", { name: "Stop an answer after" });
    const poll = screen.getByRole("spinbutton", { name: "Stop a poll after" });
    input(answer, "0");
    input(poll, "4");
    expect(answer).toHaveAttribute("aria-invalid", "true");
    expect(answer).toHaveAccessibleDescription("minutes Must be above 0.");
    expect(poll).toHaveAccessibleDescription("minutes Must be at least 5.");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(savePluginSettings).not.toHaveBeenCalled();

    input(answer, "0.5");
    expect(answer).not.toHaveAttribute("aria-invalid");
    expect(screen.queryByText("Must be above 0.")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    input(poll, "5");
    expect(screen.queryByText("Must be at least 5.")).not.toBeInTheDocument();
    savePluginSettings.mockResolvedValueOnce(actionResult());
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(screen.getByText("Saved.")).toBeInTheDocument());
    expect(savePluginSettings).toHaveBeenCalledExactlyOnceWith({ plugin: "whooper", values: JSON.stringify({ poll: { timeout_minutes: 5 }, ask: { timeout_minutes: 0.5 } }) });
  });

  it("says where the plugin came from, who runs it, and which programs are missing", async () => {
    renderSettings(fixturePlugin({
      source: { kind: "archive", path: "/synthetic/release/whooper-0.1.0.tar.gz", sha256: "b".repeat(64) },
      process: { kind: "notRunning", exit: null },
      prerequisites: [
        { command: "gh", purpose: "Reads pull requests.", needed: true, path: "/synthetic/bin/gh" },
        { command: "slackdump", purpose: "Reads the review asks.", needed: true, path: null },
        { command: "claude", purpose: "Runs Claude jobs.", needed: false, path: null },
      ],
    }));
    await screen.findByRole("spinbutton", { name: "Poll every" });
    expect(screen.getByText(/^Version 0\.1\.0 · local archive \/synthetic\/release\/whooper-0\.1\.0\.tar\.gz, SHA-256 bbbbbbbbbbbb…$/)).toBeInTheDocument();
    expect(screen.getByText("Missing slackdump")).toBeInTheDocument();
    expect(screen.getByText("Prompting Time starts it when it opens once nothing below is missing.")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("Missing: slackdump. Install it on the PATH, then reopen Prompting Time to start Whooper.");
    const programs = screen.getByRole("list");
    expect(within(programs).getAllByRole("listitem").map((item) => item.textContent)).toEqual([
      "gh/synthetic/bin/gh",
      "slackdumpmissing. Reads the review asks.",
      "claudenot needed with these settings",
    ]);
  });

  it("lists what the user allowed a plugin with its own user, and takes it back", async () => {
    const allowedAt = String(Date.UTC(2026, 11, 22, 10, 0));
    const lastUsed = String(Date.UTC(2026, 11, 23, 8, 30));
    let resolve: () => void = () => {};
    const onRemoveAccess = vi.fn(() => new Promise<void>((done) => { resolve = done; }));
    const plugin = fixturePlugin({
      title: "Cleaner",
      ownUser: true,
      needs: ["machine_storage"],
      grants: [{ need: "machine_storage", grantedAt: allowedAt, lastUsed }],
      held: { count: 3, bytes: "1500000000" },
    });
    renderSettings(plugin, fixtureSettings, onRemoveAccess);
    await screen.findByRole("spinbutton", { name: "Poll every" });
    const access = screen.getByRole("region", { name: "Access" });
    const [storage] = within(access).getAllByRole("listitem");
    expect(storage).toHaveTextContent("Cleaner can see and remove files anywhere on this cloud machine, except Prompting Time's secrets and database.");
    const date = (millis: string) => new Date(Number(millis)).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
    expect(storage).toHaveTextContent(`Allowed ${date(allowedAt)} · Last used ${date(lastUsed)}`);
    expect(storage).toHaveTextContent("Holding 3 items (1.5 GB) it moved aside. Prompting Time deletes each 7 days after it was held, even if you remove access.");

    fireEvent.click(within(storage).getByRole("button", { name: "Remove access" }));
    flush();
    expect(onRemoveAccess).toHaveBeenCalledExactlyOnceWith("machine_storage");
    expect(within(storage).getByRole("button", { name: "Removing…" })).toBeDisabled();
    resolve();
    await waitFor(() => expect(within(storage).getByRole("button", { name: "Remove access" })).toBeEnabled());
    expect(await axeViolations()).toEqual([]);
  });

  it("allows a need the user refused or took back, after showing its risk again", async () => {
    let fail = true;
    const onAllowAccess = vi.fn(async () => {
      if (fail) throw new Error("The cloud instance didn't answer.");
    });
    const plugin = fixturePlugin({ title: "Cleaner", ownUser: true, needs: ["machine_storage"], grants: [] });
    renderSettings(plugin, fixtureSettings, vi.fn(async () => {}), onAllowAccess);
    await screen.findByRole("spinbutton", { name: "Poll every" });
    const access = screen.getByRole("region", { name: "Access" });

    fireEvent.click(within(access).getByRole("button", { name: "Allow…" }));
    let dialog = await screen.findByRole("alertdialog", { name: "Allow Cleaner this access?" });
    expect(dialog).toHaveTextContent("Cleaner can see and remove files anywhere on this cloud machine, except Prompting Time's secrets and database.");
    expect(dialog).toHaveTextContent("If it picks the wrong items it could delete your work there.");
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(onAllowAccess).not.toHaveBeenCalled();

    fireEvent.click(within(access).getByRole("button", { name: "Allow…" }));
    dialog = await screen.findByRole("alertdialog", { name: "Allow Cleaner this access?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Allow" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("The cloud instance didn't answer.");
    fail = false;
    fireEvent.click(within(dialog).getByRole("button", { name: "Allow" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(onAllowAccess).toHaveBeenCalledTimes(2);
    expect(onAllowAccess).toHaveBeenLastCalledWith("machine_storage");
  });

  it("lists the Forge key with no last use, and says allowing it restarts the plugin", async () => {
    const allowedAt = String(Date.UTC(2026, 11, 22, 10, 0));
    const onRemoveAccess = vi.fn(async () => {});
    const onAllowAccess = vi.fn(async () => {});
    const plugin = fixturePlugin({
      title: "Reviewer",
      ownUser: true,
      needs: ["machine_storage", "forge_key"],
      grants: [{ need: "forge_key", grantedAt: allowedAt, lastUsed: null }],
    });
    renderSettings(plugin, fixtureSettings, onRemoveAccess, onAllowAccess);
    await screen.findByRole("spinbutton", { name: "Poll every" });
    const access = screen.getByRole("region", { name: "Access" });
    const [, key] = within(access).getAllByRole("listitem");
    expect(key).toHaveTextContent("Your W&B API key: this plugin can create sandboxes billed to you, and read and change your Forge secrets and anything else your W&B account can.");
    const date = new Date(Number(allowedAt)).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
    expect(key!.querySelector(".plugin-meta")).toHaveTextContent(new RegExp(`^Allowed ${date}$`));
    fireEvent.click(within(key!).getByRole("button", { name: "Remove access" }));
    flush();
    expect(onRemoveAccess).toHaveBeenCalledExactlyOnceWith("forge_key");
    cleanup();

    renderSettings(fixturePlugin({ title: "Reviewer", ownUser: true, needs: ["forge_key"], grants: [] }), fixtureSettings, onRemoveAccess, onAllowAccess);
    await screen.findByRole("spinbutton", { name: "Poll every" });
    fireEvent.click(within(screen.getByRole("region", { name: "Access" })).getByRole("button", { name: "Allow…" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Allow Reviewer this access?" });
    expect(dialog).toHaveTextContent("Prompting Time restarts it with the key now, and Remove access here takes it back.");
    fireEvent.click(within(dialog).getByRole("button", { name: "Allow" }));
    await waitFor(() => expect(onAllowAccess).toHaveBeenLastCalledWith("forge_key"));
  });

  it("says in one line that a plugin on the Mac runs as you, and lists nothing for one that asks for nothing", async () => {
    renderSettings(fixturePlugin({ title: "Cleaner", ownUser: false, needs: ["machine_storage"], grants: [] }));
    await screen.findByRole("spinbutton", { name: "Poll every" });
    const access = screen.getByRole("region", { name: "Access" });
    expect(access).toHaveTextContent("On this Mac, plugins run as you and can already read and delete your files; what Cleaner asks for applies only on a cloud machine.");
    expect(within(access).queryByRole("button")).toBeNull();
    cleanup();
    renderSettings(fixturePlugin());
    await screen.findByRole("spinbutton", { name: "Poll every" });
    expect(screen.queryByRole("region", { name: "Access" })).toBeNull();
  });

  it("says who started a running plugin", async () => {
    renderSettings(fixturePlugin({ process: { kind: "runningElsewhere", pid: 77 } }));
    expect(await screen.findByText(/A copy started elsewhere, such as in a terminal, runs it \(process 77\)/)).toBeInTheDocument();
  });
  it("searching shows only matching settings with a count", async () => {
    renderSettings(fixturePlugin({ settingsSchema: searchSchema }), searchSettings);
    input(await screen.findByRole("searchbox", { name: "Search settings" }), "review timeout");
    expect(screen.getByRole("spinbutton", { name: "Stop a review after" })).toBeInTheDocument();
    expect(screen.queryByRole("spinbutton", { name: "Reviews at once" })).not.toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Days" })).not.toBeInTheDocument();
    expect(screen.getByText("1 of 4 settings")).toBeInTheDocument();
    const review = screen.getByRole("group", { name: "Review" });
    expect(within(review).getByText("Review", { selector: "mark" })).toBeInTheDocument();
    const stop = screen.getByRole("spinbutton", { name: "Stop a review after" }).closest(".pt-field")!;
    expect([...stop.querySelectorAll(".pt-field-label mark")].map((mark) => mark.textContent)).toEqual(["review"]);
  });

  it("marks the search's words in a text field's label and hint", async () => {
    renderSettings(fixturePlugin({ settingsSchema: searchSchema }), searchSettings);
    input(await screen.findByRole("searchbox", { name: "Search settings" }), "start");
    const start = screen.getByRole("textbox", { name: "Start" });
    const marks = (selector: string) => [...start.closest(".pt-field")!.querySelectorAll(`${selector} mark`)].map((mark) => mark.textContent);
    expect(marks(".pt-field-label")).toEqual(["Start"]);
    expect(marks(".pt-field-hint")).toEqual(["start"]);
    // The marks sit inside the label and hint, so the control's name and description stay their text.
    expect(start).toHaveAccessibleDescription("The time of day rounds start, such as 10:00.");
  });

  it("an edit hidden by the search is still saved", async () => {
    const { savePluginSettings, print } = renderSettings(fixturePlugin({ settingsSchema: searchSchema }), searchSettings);
    const search = await screen.findByRole("searchbox", { name: "Search settings" });
    input(search, "timeout");
    input(screen.getByRole("spinbutton", { name: "Stop a review after" }), "50");
    input(search, "days");
    expect(screen.queryByRole("spinbutton", { name: "Stop a review after" })).not.toBeInTheDocument();
    expect(screen.getByText("1 changed setting is hidden by the search.")).toBeInTheDocument();
    savePluginSettings.mockImplementationOnce(async () => {
      print({ ...searchSettings, review: { ...searchSettings.review, timeout_minutes: 50 } });
      return actionResult();
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(screen.getByText("Saved.")).toBeInTheDocument());
    expect(savePluginSettings).toHaveBeenCalledExactlyOnceWith({ plugin: "whooper", values: JSON.stringify({ review: { timeout_minutes: 50 } }) });
    expect(screen.queryByText(/hidden by the search/)).not.toBeInTheDocument();
  });

  it("a number out of range that the search hides shows its reason, and Show reveals it", async () => {
    renderSettings(fixturePlugin({ settingsSchema: searchSchema }), searchSettings);
    const search = await screen.findByRole("searchbox", { name: "Search settings" });
    input(search, "timeout");
    input(screen.getByRole("spinbutton", { name: "Stop a review after" }), "0");
    input(search, "days");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    expect(screen.getByText("Stop a review after: Must be at least 1.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Show" }));
    flush();
    expect(search).toHaveValue("");
    expect(screen.getByRole("spinbutton", { name: "Stop a review after" })).toHaveFocus();
    expect(screen.queryByRole("button", { name: "Show" })).not.toBeInTheDocument();
  });

  it("no match offers Clear", async () => {
    renderSettings(fixturePlugin({ settingsSchema: searchSchema }), searchSettings);
    const search = await screen.findByRole("searchbox", { name: "Search settings" });
    input(search, "zzz");
    expect(screen.getByText(/^No settings match “zzz”\./)).toBeInTheDocument();
    expect(screen.queryByRole("spinbutton")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Clear" }));
    flush();
    expect(search).toHaveValue("");
    expect(screen.queryByText(/No settings match/)).not.toBeInTheDocument();
    expect(screen.getByRole("group", { name: "Days" })).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Start" })).toBeInTheDocument();
    expect(screen.getAllByRole("spinbutton")).toHaveLength(2);
  });
});
