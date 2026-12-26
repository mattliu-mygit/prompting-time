import { fireEvent, screen, waitFor, within } from "@testing-library/dom";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { BridgeError } from "../../bridge/api";
import type { CloudSetupActions } from "../../app/store";
import type { CloudLocation, CloudSetup, CloudStatus, ExecutionProvider, ExecutionSettings, Instance, InstallExecutionProviderRequest, SaveExecutionSettingsRequest, SetExecutionProviderKeyRequest } from "../../bridge/types";
import { axeViolations, cleanup, render } from "../../test/render";
import { noPlugins, noSecrets } from "../../test/plugins";
import { executionFields, runsOnProvider } from "./executionFields";
import { SettingsScreen, type ExecutionActions } from "./SettingsScreen";

/** Prompting Time's chats, and two invented plugins that declare jobs as Wooper's and Golem's manifests do. */
function fixtureExecution(): ExecutionSettings {
  return {
    default: null,
    products: [
      { section: "prompting-time", title: "Prompting Time", default: null, jobs: [{ key: "chats", label: "Chats", provider: null, editable: false }], settings: [], sharesWith: null },
      {
        section: "wooper",
        title: "Reviewer",
        default: null,
        jobs: [
          { key: "review", label: "Reviews", provider: "local", editable: true },
          { key: "ask", label: "Asks", provider: null, editable: false },
          { key: "swarm", label: "Swarms", provider: null, editable: false },
        ],
        settings: [],
        sharesWith: null,
      },
      {
        section: "golem",
        title: "Climber",
        default: null,
        jobs: [
          { key: "draft_calls", label: "Draft calls", provider: "gone", editable: true },
          { key: "judge_calls", label: "Judge calls", provider: null, editable: true },
          { key: "tool_calls", label: "Tool-using calls", provider: null, editable: true },
        ],
        settings: [
          { key: "calls_image", label: "Image for draft and judge calls", value: "registry.example/calls:1" },
          { key: "tools_image", label: "Image for tool-using calls", value: null },
        ],
        sharesWith: null,
      },
    ],
    providers: [
      { name: "coreweave", title: "Fake Sandboxes", version: "0.1.0", needsKey: true, installed: true, configured: false, runsOtherProgram: false, forgeKeySet: null },
      { name: "gone", title: "gone", version: null, needsKey: false, installed: false, configured: false, runsOtherProgram: false, forgeKeySet: null },
    ],
  };
}

const CONFIG_PATH = "/synthetic/Application Support/com.promptingtime.desktop/config.json";

function renderScreen(settings: ExecutionSettings = fixtureExecution(), cloud: CloudStatus = "off", instance: Instance = "local",
  location: CloudLocation | null = cloud === "off" ? null : { kind: "tag", tag: "prompting-time" }, cloudReadFails?: Error) {
  const actions = {
    loadExecutionSettings: vi.fn(async () => settings),
    saveExecutionSettings: vi.fn<(request: SaveExecutionSettingsRequest) => Promise<ExecutionSettings>>(async () => settings),
    installExecutionProvider: vi.fn<(request: InstallExecutionProviderRequest) => Promise<ExecutionProvider>>(async () => settings.providers[0]!),
    checkExecutionProvider: vi.fn(async () => undefined),
    setExecutionProviderKey: vi.fn<(request: SetExecutionProviderKeyRequest) => Promise<void>>(async () => undefined),
    pickProviderArchive: vi.fn(async (): Promise<string | null> => "/synthetic/release/fake-provider.tar.gz"),
  } satisfies ExecutionActions;
  const onAppearance = vi.fn();
  const cloudSetup = {
    loadCloudSetup: vi.fn(async (): Promise<CloudSetup> => ({ configPath: CONFIG_PATH, location })),
    saveCloudSetup: vi.fn(async (saved: CloudLocation): Promise<CloudSetup> => ({ configPath: CONFIG_PATH, location: saved })),
  } satisfies CloudSetupActions;
  if (cloudReadFails) cloudSetup.loadCloudSetup.mockRejectedValueOnce(cloudReadFails);
  render(() => <SettingsScreen actions={actions} backups={noBackups()} environments={noEnvironments()} secrets={noSecrets()} cloudSetup={cloudSetup} cloud={cloud} instance={instance} appearance="system" onAppearance={onAppearance} />);
  return Object.assign(actions, { onAppearance, cloudSetup });
}

/** No backups on this Mac. */
function noBackups() {
  const { syncWithCloud, listBackups, loadBackup, restoreBackup } = noPlugins();
  return { syncWithCloud, listBackups, loadBackup, restoreBackup };
}

function noEnvironments() {
  const { syncEnvironmentFiles, replaceEnvironmentFiles, manageEnvironmentSecrets } = noPlugins();
  return { syncEnvironmentFiles, replaceEnvironmentFiles, manageEnvironmentSecrets };
}

/** The jobs' form, Where agent work runs. */
const jobsForm = () => screen.getByRole("form", { name: "Where agent work runs" });

const input = (element: HTMLElement, value: string) => {
  fireEvent.input(element, { target: { value } });
  flush();
};

const choose = (element: HTMLElement, value: string) => {
  fireEvent.change(element, { target: { value } });
  flush();
};

describe("the Settings screen", () => {
  /** The Cloud section's row for the cloud instance. */
  const cloudRow = () => screen.getByRole("group", { name: "Cloud instance" });

  it("shows a cloud instance that isn't set up as one row with Set Up Cloud…, and Backups as waiting for it", async () => {
    renderScreen(fixtureExecution(), "off");
    await waitFor(() => expect(cloudRow()).toHaveTextContent(`Cloud instanceNot set up`));
    expect(within(cloudRow()).getByRole("button", { name: "Set Up Cloud…" })).toBeEnabled();
    expect(await screen.findByText(`Prompting Time keeps where it is in ${CONFIG_PATH}.`)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Sync environment files" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Manage…" })).toBeNull();
    const backups = screen.getByRole("region", { name: "Backups" });
    expect(backups).toHaveTextContent("Available once a cloud instance is set up.");
    expect(within(backups).queryByRole("button")).toBeNull();
    expect(await axeViolations()).toEqual([]);
  });

  it("sets up the cloud instance by its tag or URL in a sheet that keeps what was typed, and says it connects once Prompting Time reopens", async () => {
    const { cloudSetup } = renderScreen(fixtureExecution(), "off");
    fireEvent.click(await within(cloudRow()).findByRole("button", { name: "Set Up Cloud…" }));
    flush();
    let sheet = screen.getByRole("alertdialog", { name: "Set up the cloud instance" });
    const findBy = within(sheet).getByRole("combobox", { name: "Find it by" });
    expect([...(findBy as HTMLSelectElement).options].map((option) => option.textContent)).toEqual(["Its sandbox's tag on CoreWeave", "Its WebSocket URL"]);
    expect(within(sheet).getByRole("button", { name: "Save" })).toBeDisabled();
    input(within(sheet).getByRole("textbox", { name: "Tag" }), "prompting-time");
    fireEvent.click(within(sheet).getByRole("button", { name: "Cancel" }));
    flush();
    // What was typed waits for the next time the sheet opens.
    fireEvent.click(within(cloudRow()).getByRole("button", { name: "Set Up Cloud…" }));
    flush();
    sheet = screen.getByRole("alertdialog", { name: "Set up the cloud instance" });
    expect(within(sheet).getByRole("textbox", { name: "Tag" })).toHaveValue("prompting-time");
    fireEvent.click(within(sheet).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog", { name: "Set up the cloud instance" })).toBeNull());
    expect(cloudSetup.saveCloudSetup).toHaveBeenCalledExactlyOnceWith({ kind: "tag", tag: "prompting-time" });
    expect(cloudRow()).toHaveTextContent("Tag prompting-time · Connects when Prompting Time reopens");
    expect(within(cloudRow()).getByRole("button", { name: "Change…" })).toBeInTheDocument();
  });

  it("keeps the sheet open with the reason when the config file refuses the address", async () => {
    const { cloudSetup } = renderScreen(fixtureExecution(), "off");
    cloudSetup.saveCloudSetup.mockRejectedValueOnce(new BridgeError("config-error", "The cloud instance's address is its WebSocket's URL, starting with ws:// or wss://.", null));
    fireEvent.click(await within(cloudRow()).findByRole("button", { name: "Set Up Cloud…" }));
    flush();
    const sheet = screen.getByRole("alertdialog", { name: "Set up the cloud instance" });
    choose(within(sheet).getByRole("combobox", { name: "Find it by" }), "url");
    input(within(sheet).getByRole("textbox", { name: "WebSocket URL" }), "https://cloud.example.com");
    fireEvent.click(within(sheet).getByRole("button", { name: "Save" }));
    expect(await within(sheet).findByRole("alert")).toHaveTextContent("starting with ws:// or wss://");
    expect(cloudSetup.saveCloudSetup).toHaveBeenCalledWith({ kind: "url", url: "https://cloud.example.com" });
  });

  it("says when it can't read where the cloud instance is, offering Try Again rather than setting it up", async () => {
    const { cloudSetup } = renderScreen(fixtureExecution(), "off", "local", null, new BridgeError("config-error", "config.json isn't valid JSON.", null));
    await waitFor(() => expect(cloudRow()).toHaveTextContent("Cloud instanceCouldn't read whether it is set up"));
    expect(within(cloudRow()).getByRole("alert")).toHaveTextContent("config.json isn't valid JSON.");
    expect(within(cloudRow()).queryByRole("button", { name: "Set Up Cloud…" })).toBeNull();
    fireEvent.click(within(cloudRow()).getByRole("button", { name: "Try Again" }));
    await waitFor(() => expect(cloudRow()).toHaveTextContent("Cloud instanceNot set up"));
    expect(within(cloudRow()).queryByRole("alert")).toBeNull();
    expect(within(cloudRow()).getByRole("button", { name: "Set Up Cloud…" })).toBeEnabled();
    expect(cloudSetup.loadCloudSetup).toHaveBeenCalledTimes(2);
  });

  it("sums up a set-up cloud instance with its status, and Manage… shows its settings", async () => {
    renderScreen(fixtureExecution(), "connected");
    await waitFor(() => expect(cloudRow()).toHaveTextContent("Tag prompting-time · Connected"));
    const manage = within(cloudRow()).getByRole("button", { name: "Manage…" });
    expect(manage).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("button", { name: "Sync environment files" })).toBeNull();
    fireEvent.click(manage);
    flush();
    expect(manage).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("button", { name: "Sync environment files" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Change where it is…" })).toBeInTheDocument();
    expect(screen.queryByText(/above are the cloud instance's/)).toBeNull();
    expect(within(screen.getByRole("region", { name: "Backups" })).getByRole("button", { name: "Sync with cloud" })).toBeEnabled();
    expect(await axeViolations()).toEqual([]);
    cleanup();
    renderScreen(fixtureExecution(), "connected", "cloud");
    expect(screen.getByText("The jobs and providers above are the cloud instance's.")).toBeInTheDocument();
  });

  it("says when the cloud instance is unreachable, in the summary", async () => {
    renderScreen(fixtureExecution(), "unreachable", "local", { kind: "url", url: "wss://cloud.example.com/ws" });
    await waitFor(() => expect(cloudRow()).toHaveTextContent("wss://cloud.example.com/ws · Unreachable: its chats are grayed until it answers again"));
  });

  it("opens on General's Appearance, then where agent work runs and its providers, with the cloud, secrets, and backups after them", async () => {
    renderScreen(fixtureExecution(), "connected");
    await screen.findByRole("combobox", { name: "Reviews" });
    const headings = screen.getAllByRole("heading", { level: 2 }).map((heading) => heading.textContent);
    expect(headings.slice(0, 3)).toEqual(["General", "Where agent work runs", "Providers"]);
    expect(headings.indexOf("Cloud")).toBeGreaterThan(1);
    expect(headings.indexOf("Backups")).toBeGreaterThan(headings.indexOf("Cloud"));
  });

  it("chooses Appearance at once, without the save bar, and says where else it switches", async () => {
    const actions = renderScreen();
    const appearance = screen.getByRole<HTMLSelectElement>("combobox", { name: "Appearance" });
    expect(appearance).toHaveValue("system");
    expect([...appearance.options].map((option) => option.textContent)).toEqual(["System", "Light", "Dark"]);
    expect(appearance).toHaveAccessibleDescription("System follows macOS. View › Appearance in the menu bar and ⇧⌘L switch it too.");
    choose(appearance, "dark");
    expect(actions.onAppearance).toHaveBeenCalledExactlyOnceWith("dark");
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
  });

  it("marks each job whose provider has no key yet, with Add key, which goes to the provider's key field", async () => {
    const settings = fixtureExecution();
    // The cloud instance keeps this provider's key itself, so it knows none is set.
    settings.providers[0] = { ...settings.providers[0]!, forgeKeySet: false };
    settings.products[2]!.default = "coreweave";
    const actions = renderScreen(settings, "connected", "cloud");
    const judge = await screen.findByRole("combobox", { name: "Judge calls" });
    const badges = () => screen.queryAllByRole("group", { name: /^Needs API key/ });
    // Judge calls and Tool-using calls follow Climber's default; Reviews runs on this Mac.
    expect(badges().map((badge) => badge.getAttribute("aria-label"))).toEqual([
      "Needs API key for Fake Sandboxes: Judge calls",
      "Needs API key for Fake Sandboxes: Tool-using calls",
    ]);
    expect(badges()[0]).toHaveTextContent("Needs API key — Add key");
    expect(badges()[0]!.querySelector("svg")).not.toBeNull();
    expect(judge).toBeEnabled();
    // A job moved onto the provider is marked as the form stands.
    choose(screen.getByRole("combobox", { name: "Reviews" }), "coreweave");
    expect(badges()).toHaveLength(3);
    fireEvent.click(within(badges()[1]!).getByRole("button", { name: "Add key" }));
    expect(screen.getByLabelText("Fake Sandboxes API key")).toHaveFocus();
    // Once the key is set, the screen reads the providers again and the marks go.
    actions.loadExecutionSettings.mockResolvedValue({ ...settings, providers: [{ ...settings.providers[0]!, forgeKeySet: true }, settings.providers[1]!] });
    input(screen.getByLabelText("Fake Sandboxes API key"), "invented-key");
    fireEvent.click(screen.getByRole("button", { name: "Set key" }));
    await waitFor(() => expect(badges()).toEqual([]));
    expect(screen.getByRole("combobox", { name: "Reviews" })).toHaveValue("coreweave");
  });

  it("marks each job on a provider whose Check said it needs sign-in, with its message and Check again, until a Check passes", async () => {
    const settings = fixtureExecution();
    settings.products[2]!.default = "coreweave";
    const actions = renderScreen(settings);
    await screen.findByRole("combobox", { name: "Judge calls" });
    const providers = screen.getByRole("region", { name: "Providers" });
    const badges = () => screen.queryAllByRole("group", { name: /^Needs sign-in/ });
    const signedOut = () => new BridgeError("execution-needs-sign-in", "Fake Sandboxes needs sign-in: run fake login.", "Sign in to the provider, then Check again.");
    expect(badges()).toEqual([]);

    actions.checkExecutionProvider.mockRejectedValueOnce(signedOut());
    fireEvent.click(within(providers).getByRole("button", { name: "Check Fake Sandboxes" }));
    flush();
    await waitFor(() => expect(badges().map((badge) => badge.getAttribute("aria-label"))).toEqual([
      "Needs sign-in for Fake Sandboxes: Judge calls",
      "Needs sign-in for Fake Sandboxes: Tool-using calls",
    ]));
    expect(badges()[0]).toHaveTextContent("Needs sign-in — Check againFake Sandboxes needs sign-in: run fake login.");
    expect(badges()[0]!.querySelector("svg")).not.toBeNull();
    // The provider's row says it too.
    expect(within(providers).getByRole("status")).toHaveTextContent("Fake Sandboxes needs sign-in: run fake login.");
    // A job moved onto the provider is marked as the form stands.
    choose(screen.getByRole("combobox", { name: "Reviews" }), "coreweave");
    const reviews = () => screen.getByRole("group", { name: "Needs sign-in for Fake Sandboxes: Reviews" });
    expect(badges()).toHaveLength(3);

    // Check again while still signed out keeps the marks.
    actions.checkExecutionProvider.mockRejectedValueOnce(signedOut());
    let again = within(reviews()).getByRole("button", { name: "Check again" });
    again.focus();
    fireEvent.click(again);
    flush();
    await waitFor(() => expect(actions.checkExecutionProvider).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(within(reviews()).getByRole("button", { name: "Check again" })).toBeInTheDocument());
    expect(badges()).toHaveLength(3);

    // Once signed in, Check again passes: the marks go, and the focus moves to the job's choice.
    again = within(reviews()).getByRole("button", { name: "Check again" });
    again.focus();
    fireEvent.click(again);
    flush();
    await waitFor(() => expect(badges()).toEqual([]));
    expect(actions.checkExecutionProvider).toHaveBeenLastCalledWith({ provider: "coreweave" });
    expect(screen.getByRole("combobox", { name: "Reviews" })).toHaveFocus();
    expect(within(providers).getByRole("status")).toHaveTextContent("Ready.");

    // A Check that fails for another reason marks no job; from Check again, the focus moves to the job's choice too.
    actions.checkExecutionProvider.mockRejectedValueOnce(signedOut());
    fireEvent.click(within(providers).getByRole("button", { name: "Check Fake Sandboxes" }));
    flush();
    await waitFor(() => expect(badges()).toHaveLength(3));
    actions.checkExecutionProvider.mockRejectedValueOnce(new BridgeError("execution-no-answer", "Fake Sandboxes didn't answer check within 60 seconds.", null));
    again = within(reviews()).getByRole("button", { name: "Check again" });
    again.focus();
    fireEvent.click(again);
    flush();
    await waitFor(() => expect(badges()).toEqual([]));
    expect(screen.getByRole("combobox", { name: "Reviews" })).toHaveFocus();
    expect(within(providers).getByRole("status")).toHaveTextContent("Fake Sandboxes didn't answer check within 60 seconds.");
    expect(await axeViolations()).toEqual([]);
  });

  it("marks no job on a provider that keeps its own key, which Prompting Time can't see", async () => {
    const settings = fixtureExecution();
    settings.products[2]!.default = "coreweave";
    renderScreen(settings);
    await screen.findByRole("combobox", { name: "Judge calls" });
    expect(screen.queryByText(/Needs API key/)).toBeNull();
  });

  it("shows the save bar only once a setting changed, and while it says Saved.", async () => {
    renderScreen();
    const reviews = await screen.findByRole("combobox", { name: "Reviews" });
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
    choose(reviews, "coreweave");
    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Revert" }));
    flush();
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
    choose(screen.getByRole("combobox", { name: "Reviews" }), "coreweave");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    flush();
    expect(await screen.findByText("Saved.")).toBeInTheDocument();
  });

  it("choosing_coreweave_for_reviews_saves_only_that_job", async () => {
    const actions = renderScreen();
    const reviews = await screen.findByRole("combobox", { name: "Reviews" });
    expect(reviews).toHaveValue("local");
    expect(within(reviews).getAllByRole("option").map((option) => option.textContent)).toEqual(["Default (on this Mac)", "On this Mac", "Fake Sandboxes"]);
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();

    choose(reviews, "coreweave");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    flush();

    await waitFor(() => expect(actions.saveExecutionSettings).toHaveBeenCalledOnce());
    expect(actions.saveExecutionSettings).toHaveBeenCalledWith({ changes: [{ kind: "job", section: "wooper", job: "review", provider: "coreweave" }] });
    expect(await screen.findByText("Saved.")).toBeInTheDocument();
    expect(await axeViolations()).toEqual([]);
  });

  it("asks_swarms_and_chats_say_local_only_for_now_and_cant_change", async () => {
    renderScreen();
    for (const [group, label] of [["Reviewer", "Asks"], ["Reviewer", "Swarms"], ["Prompting Time", "Chats"]] as const) {
      const field = within(await screen.findByRole("group", { name: group })).getByRole("combobox", { name: label });
      expect(field).toBeDisabled();
      expect(field).toHaveValue("local");
      expect(field.closest(".pt-field")).toHaveTextContent("Local only for now");
    }
    expect(screen.getByRole("combobox", { name: "Reviews" })).toBeEnabled();
  });

  it("a_job_on_an_uninstalled_provider_says_not_installed", async () => {
    renderScreen();
    const draft = await screen.findByRole("combobox", { name: "Draft calls" });
    expect(draft).toHaveValue("gone");
    expect(within(draft).getAllByRole("option").map((option) => option.textContent)).toEqual(["Default (on this Mac)", "On this Mac", "Fake Sandboxes", "gone (not installed)"]);
    const judge = screen.getByRole("combobox", { name: "Judge calls" });
    expect(judge).toHaveValue("");
    expect(within(judge).getAllByRole("option").map((option) => option.textContent)).toEqual(["Default (on this Mac)", "On this Mac", "Fake Sandboxes"]);
    expect(draft.closest(".pt-field")).toHaveTextContent("gone is not installed");
    // The providers list names it too, with no Check or key.
    const providers = screen.getByRole("region", { name: "Providers" });
    const row = within(providers).getByText("gone").closest("li")!;
    expect(row).toHaveTextContent("Not installed");
    expect(within(row).queryByRole("button", { name: /Check/ })).toBeNull();
  });

  it("an_unset_job_names_the_default_it_runs_on_and_a_job_can_go_back_to_it", async () => {
    const settings = fixtureExecution();
    settings.default = "coreweave";
    settings.products[2]!.default = "gone";
    const actions = renderScreen(settings);
    // Reviews follow the top-level default; Climber's jobs follow Climber's own default first.
    const reviews = await screen.findByRole("combobox", { name: "Reviews" });
    expect(within(reviews).getAllByRole("option")[0]).toHaveTextContent("Default (Fake Sandboxes)");
    const judge = screen.getByRole("combobox", { name: "Judge calls" });
    expect(judge).toHaveValue("");
    expect(within(judge).getAllByRole("option")[0]).toHaveTextContent("Default (gone, not installed)");

    // Reviews are pinned to this Mac; choosing the default clears the key.
    expect(reviews).toHaveValue("local");
    choose(reviews, "");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    flush();
    await waitFor(() => expect(actions.saveExecutionSettings).toHaveBeenCalledOnce());
    expect(actions.saveExecutionSettings).toHaveBeenCalledWith({ changes: [{ kind: "job", section: "wooper", job: "review", provider: null }] });
  });

  it("the_default_choice_at_the_top_sets_where_unset_jobs_run", async () => {
    const actions = renderScreen();
    const fallback = await screen.findByRole("combobox", { name: "Where jobs run by default" });
    expect(within(jobsForm()).getAllByRole("combobox")[0]).toBe(fallback);
    expect(fallback).toBeEnabled();
    expect(fallback).toHaveValue("local");
    expect(within(fallback).getAllByRole("option").map((option) => option.textContent)).toEqual(["On this Mac", "Fake Sandboxes"]);
    const judge = screen.getByRole("combobox", { name: "Judge calls" });
    expect(within(judge).getAllByRole("option")[0]).toHaveTextContent("Default (on this Mac)");

    choose(fallback, "coreweave");
    // Unset jobs name the default they will follow before it is saved.
    expect(within(judge).getAllByRole("option")[0]).toHaveTextContent("Default (Fake Sandboxes)");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    flush();

    await waitFor(() => expect(actions.saveExecutionSettings).toHaveBeenCalledOnce());
    expect(actions.saveExecutionSettings).toHaveBeenCalledWith({ changes: [{ kind: "default", provider: "coreweave" }] });
  });

  it("a_default_on_an_uninstalled_provider_is_kept_and_says_so", async () => {
    const settings = fixtureExecution();
    settings.default = "gone";
    renderScreen(settings);
    const fallback = await screen.findByRole("combobox", { name: "Where jobs run by default" });
    expect(fallback).toHaveValue("gone");
    expect(within(fallback).getAllByRole("option").map((option) => option.textContent)).toEqual(["On this Mac", "Fake Sandboxes", "gone (not installed)"]);
  });

  it("an_installed_provider_whose_config_runs_another_program_says_so", async () => {
    const settings = fixtureExecution();
    settings.providers.push({ name: "devbuild", title: "Dev Build", version: "0.2.0", needsKey: false, installed: true, configured: false, runsOtherProgram: true, forgeKeySet: null });
    renderScreen(settings);
    const providers = await screen.findByRole("region", { name: "Providers" });
    const note = "The config file runs a different program for this provider.";
    const row = within(providers).getByText("Dev Build").closest("li")!;
    const shown = within(row).getByText(note);
    expect(shown).toHaveClass("plugin-note");
    expect(shown).not.toHaveClass("inline-error");
    expect(within(row).getByRole("button", { name: "Check Dev Build" })).toBeEnabled();
    // Its manifest doesn't say it needs a key, so it has no key field.
    expect(within(row).queryByLabelText("Dev Build API key")).not.toBeInTheDocument();
    const plain = within(providers).getByText("Fake Sandboxes").closest("li")!;
    expect(within(plain).queryByText(note)).not.toBeInTheDocument();
  });

  it("a_provider_set_up_in_the_config_file_can_be_chosen_and_checked", async () => {
    const settings = fixtureExecution();
    settings.providers.push({ name: "byhand", title: "byhand", version: null, needsKey: false, installed: false, configured: true, runsOtherProgram: false, forgeKeySet: null });
    const actions = renderScreen(settings);
    const judge = await screen.findByRole("combobox", { name: "Judge calls" });
    expect(within(judge).getAllByRole("option").map((option) => option.textContent)).toEqual(["Default (on this Mac)", "On this Mac", "Fake Sandboxes", "byhand"]);
    expect(within(screen.getByRole("combobox", { name: "Where jobs run by default" })).getAllByRole("option").map((option) => option.textContent)).toContain("byhand");
    choose(judge, "byhand");
    expect(judge.closest(".pt-field")).not.toHaveTextContent("not installed");

    const providers = screen.getByRole("region", { name: "Providers" });
    const row = within(providers).getByText("byhand").closest("li")!;
    expect(row).toHaveTextContent("Set up in the config file");
    expect(row).not.toHaveTextContent("Not installed");
    // Without a manifest to say it takes a key, it has no key field.
    expect(within(row).queryByLabelText("byhand API key")).not.toBeInTheDocument();
    fireEvent.click(within(row).getByRole("button", { name: "Check byhand" }));
    flush();
    expect(actions.checkExecutionProvider).toHaveBeenCalledExactlyOnceWith({ provider: "byhand" });
    expect(await within(row).findByText("Ready.")).toBeInTheDocument();
  });

  it("searching_golem_image_shows_only_golems_image_fields", async () => {
    renderScreen();
    input(await screen.findByRole("searchbox", { name: "Search settings" }), "climber image");
    const climber = screen.getByRole("group", { name: "Climber" });
    expect(within(climber).getAllByRole("textbox").map((field) => field.getAttribute("aria-label") ?? field.closest(".pt-field")?.querySelector("label")?.textContent)).toEqual([
      "Image for draft and judge calls",
      "Image for tool-using calls",
    ]);
    expect(screen.getByRole("textbox", { name: "Image for draft and judge calls" })).toHaveValue("registry.example/calls:1");
    // The search's words are marked in a text field's label too.
    const label = screen.getByRole("textbox", { name: "Image for draft and judge calls" }).closest(".pt-field")!.querySelector(".pt-field-label")!;
    expect([...label.querySelectorAll("mark")].map((mark) => mark.textContent)).toEqual(["Image"]);
    expect(within(jobsForm()).queryAllByRole("combobox")).toEqual([]);
    expect(screen.queryByRole("group", { name: "Reviewer" })).toBeNull();
    expect(screen.getByText("2 of 12 settings")).toBeInTheDocument();
  });

  it("a_plugins_own_default_can_be_set_and_cleared_and_its_unset_jobs_follow_it", async () => {
    const settings = fixtureExecution();
    settings.products[2]!.default = "gone";
    const actions = renderScreen(settings);
    const climber = await screen.findByRole("group", { name: "Climber" });
    const own = within(climber).getByRole("combobox", { name: "Default for Climber" });
    expect(within(climber).getAllByRole("combobox")[0]).toBe(own);
    expect(own).toBeEnabled();
    expect(own).toHaveValue("gone");
    expect(within(own).getAllByRole("option").map((option) => option.textContent)).toEqual(["Default (on this Mac)", "On this Mac", "Fake Sandboxes", "gone (not installed)"]);
    // Prompting Time's chats run only on this Mac, so it has no default of its own to choose.
    expect(screen.queryByRole("combobox", { name: "Default for Prompting Time" })).toBeNull();
    const judge = within(climber).getByRole("combobox", { name: "Judge calls" });
    expect(within(judge).getAllByRole("option")[0]).toHaveTextContent("Default (gone, not installed)");

    choose(own, "coreweave");
    // Climber's unset jobs name the default they will follow before it is saved.
    expect(within(judge).getAllByRole("option")[0]).toHaveTextContent("Default (Fake Sandboxes)");
    const reviewer = screen.getByRole("group", { name: "Reviewer" });
    choose(within(reviewer).getByRole("combobox", { name: "Default for Reviewer" }), "local");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    flush();
    await waitFor(() => expect(actions.saveExecutionSettings).toHaveBeenCalledOnce());
    expect(actions.saveExecutionSettings).toHaveBeenCalledWith({
      changes: [
        { kind: "productDefault", section: "wooper", provider: "local" },
        { kind: "productDefault", section: "golem", provider: "coreweave" },
      ],
    });
    expect(await screen.findByText("Saved.")).toBeInTheDocument();

    // Choosing Default clears the plugin's own, so its jobs follow the top-level one.
    choose(own, "");
    expect(within(judge).getAllByRole("option")[0]).toHaveTextContent("Default (on this Mac)");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    flush();
    await waitFor(() => expect(actions.saveExecutionSettings).toHaveBeenCalledTimes(2));
    expect(actions.saveExecutionSettings).toHaveBeenLastCalledWith({ changes: [{ kind: "productDefault", section: "golem", provider: null }] });
  });

  it("a_plugin_sharing_another_plugins_section_is_noted_under_it", async () => {
    const settings = fixtureExecution();
    settings.products.push({ section: "wooper", title: "Impostor", default: null, jobs: [], settings: [], sharesWith: "Reviewer" });
    renderScreen(settings);
    expect(await screen.findByText("Impostor uses the same config section as Reviewer; its jobs are listed under Reviewer.")).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Impostor" })).toBeNull();
    expect(screen.getAllByRole("combobox", { name: "Reviews" })).toHaveLength(1);
    expect(await axeViolations()).toEqual([]);
  });

  it("set_key_sends_the_key_once_and_clears_the_field", async () => {
    const actions = renderScreen();
    const providers = await screen.findByRole("region", { name: "Providers" });
    const key = within(providers).getByLabelText("Fake Sandboxes API key");
    expect(key).toHaveAttribute("type", "password");
    const setKey = within(providers).getByRole("button", { name: "Set key" });
    expect(setKey).toBeDisabled();

    input(key, "fixture-key-123");
    fireEvent.click(setKey);
    flush();

    expect(actions.setExecutionProviderKey).toHaveBeenCalledExactlyOnceWith({ provider: "coreweave", key: "fixture-key-123" });
    expect(key).toHaveValue("");
    expect(await within(providers).findByText("Key saved.")).toBeInTheDocument();
    expect(document.body.innerHTML).not.toContain("fixture-key-123");
  });

  it("in the cloud, says the instance keeps the key, and only whether one is set", async () => {
    const settings = fixtureExecution();
    settings.providers[0] = { ...settings.providers[0]!, forgeKeySet: false };
    renderScreen(settings, "connected", "cloud");
    const providers = await screen.findByRole("region", { name: "Providers" });
    expect(within(providers).getByText("This instance keeps the key. No key is set.")).toBeInTheDocument();
    cleanup();
    settings.providers[0] = { ...settings.providers[0]!, forgeKeySet: true };
    renderScreen(settings, "connected", "cloud");
    expect(await screen.findByText(/A key is set\.$/)).toBeInTheDocument();
    cleanup();
    renderScreen();
    await screen.findByRole("region", { name: "Providers" });
    expect(screen.queryByText(/This instance keeps the key/)).toBeNull();
  });

  it("set_key_shows_the_providers_reason_and_still_clears_the_field", async () => {
    const actions = renderScreen();
    actions.setExecutionProviderKey.mockRejectedValueOnce(new BridgeError("execution-provider-failed", "Fake Sandboxes's set-key failed: the key ••• was refused.", null));
    const providers = await screen.findByRole("region", { name: "Providers" });
    const key = within(providers).getByLabelText("Fake Sandboxes API key");
    input(key, "fixture-key-456");
    fireEvent.click(within(providers).getByRole("button", { name: "Set key" }));
    flush();

    expect(await within(providers).findByText("Fake Sandboxes's set-key failed: the key ••• was refused.")).toBeInTheDocument();
    expect(key).toHaveValue("");
    expect(document.body.innerHTML).not.toContain("fixture-key-456");
  });

  it("check_shows_the_providers_reason_on_failure", async () => {
    const actions = renderScreen();
    const providers = await screen.findByRole("region", { name: "Providers" });
    actions.checkExecutionProvider.mockRejectedValueOnce(new BridgeError("execution-provider-failed", "Fake Sandboxes's check failed: the key was refused: run set-key again.", null));
    fireEvent.click(within(providers).getByRole("button", { name: "Check Fake Sandboxes" }));
    flush();

    expect(actions.checkExecutionProvider).toHaveBeenCalledExactlyOnceWith({ provider: "coreweave" });
    expect(await within(providers).findByText("Fake Sandboxes's check failed: the key was refused: run set-key again.")).toBeInTheDocument();

    fireEvent.click(within(providers).getByRole("button", { name: "Check Fake Sandboxes" }));
    flush();
    expect(await within(providers).findByText("Ready.")).toBeInTheDocument();
  });

  it("installs a provider from a release URL with its SHA-256, then reads the settings again", async () => {
    const actions = renderScreen();
    fireEvent.click(await screen.findByRole("button", { name: "Install provider…" }));
    flush();
    const dialog = screen.getByRole("alertdialog", { name: "Install a provider" });
    const install = within(dialog).getByRole("button", { name: "Install" });
    expect(install).toBeDisabled();

    input(within(dialog).getByRole("textbox", { name: "Release URL or archive file" }), "https://example.test/fake-provider-0.1.0.tar.gz");
    input(within(dialog).getByRole("textbox", { name: "SHA-256" }), "A".repeat(64));
    fireEvent.click(install);
    flush();

    await waitFor(() => expect(actions.installExecutionProvider).toHaveBeenCalledExactlyOnceWith({
      source: { kind: "release", url: "https://example.test/fake-provider-0.1.0.tar.gz", sha256: "a".repeat(64) },
    }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(actions.loadExecutionSettings).toHaveBeenCalledTimes(2);
  });

  it("installs from an archive file the picker chooses, and a refusal stays in the dialog", async () => {
    const actions = renderScreen();
    actions.installExecutionProvider.mockRejectedValueOnce(new BridgeError("execution-checksum-mismatch", "The archive's SHA-256 is b…, not the expected a….", null));
    fireEvent.click(await screen.findByRole("button", { name: "Install provider…" }));
    flush();
    const dialog = screen.getByRole("alertdialog", { name: "Install a provider" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Choose file…" }));
    await waitFor(() => expect(within(dialog).getByRole("textbox", { name: "Release URL or archive file" })).toHaveValue("/synthetic/release/fake-provider.tar.gz"));
    input(within(dialog).getByRole("textbox", { name: "SHA-256" }), "a".repeat(64));
    fireEvent.click(within(dialog).getByRole("button", { name: "Install" }));
    flush();

    expect(await within(dialog).findByText("The archive's SHA-256 is b…, not the expected a….")).toBeInTheDocument();
    expect(actions.installExecutionProvider).toHaveBeenCalledWith({ source: { kind: "archive", path: "/synthetic/release/fake-provider.tar.gz", sha256: "a".repeat(64) } });
  });

  it("in the cloud, installs a provider only from a release URL, since the cloud can't read files on this Mac", async () => {
    const actions = renderScreen(fixtureExecution(), "connected", "cloud");
    fireEvent.click(await screen.findByRole("button", { name: "Install provider…" }));
    flush();
    const dialog = screen.getByRole("alertdialog", { name: "Install a provider" });
    expect(within(dialog).queryByRole("button", { name: "Choose file…" })).toBeNull();
    const location = within(dialog).getByRole("textbox", { name: "Release URL" });
    input(location, "/synthetic/release/fake-provider.tar.gz");
    input(within(dialog).getByRole("textbox", { name: "SHA-256" }), "a".repeat(64));
    const install = within(dialog).getByRole("button", { name: "Install" });
    expect(install).toBeDisabled();

    input(location, "https://example.test/fake-provider-0.1.0.tar.gz");
    fireEvent.click(install);
    flush();
    await waitFor(() => expect(actions.installExecutionProvider).toHaveBeenCalledExactlyOnceWith({
      source: { kind: "release", url: "https://example.test/fake-provider-0.1.0.tar.gz", sha256: "a".repeat(64) },
    }));
  });

  it("shows why the settings can't be read, such as a config left at its old path", async () => {
    const actions = renderScreen();
    actions.loadExecutionSettings.mockRejectedValueOnce(new BridgeError("execution-config-error", "the eevee config is now ~/.config/eevee/config.toml, but there is none there and one is left at its old path.", "Fix the eevee config file, then try again."));
    render(() => <SettingsScreen actions={actions} backups={noBackups()} environments={noEnvironments()} secrets={noSecrets()} cloudSetup={actions.cloudSetup} cloud="off" instance="local" appearance="system" onAppearance={vi.fn()} />);
    expect(await screen.findByText(/one is left at its old path/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Read again" })).toBeInTheDocument();
  });
});

describe("executionFields", () => {
  it("makes a group per product with a choice per job and a text field per setting", () => {
    const fields = executionFields(fixtureExecution());
    expect(fields.map((field) => field.title)).toEqual(["Where jobs run by default", "Prompting Time", "Reviewer", "Climber"]);
    const fallback = fields[0]!;
    expect(fallback.kind === "choice" && [fallback.path, fallback.options]).toEqual([["default"], ["local", "coreweave"]]);
    const climber = fields[3]!;
    expect(climber.kind).toBe("group");
    if (climber.kind !== "group") return;
    expect(climber.fields.map((field) => [field.kind, field.path, field.title])).toEqual([
      ["choice", ["golem", "default"], "Default for Climber"],
      ["choice", ["golem", "draft_calls"], "Draft calls"],
      ["choice", ["golem", "judge_calls"], "Judge calls"],
      ["choice", ["golem", "tool_calls"], "Tool-using calls"],
      ["text", ["golem", "calls_image"], "Image for draft and judge calls"],
      ["text", ["golem", "tools_image"], "Image for tool-using calls"],
    ]);
    const own = climber.fields[0]!;
    expect(own.kind === "choice" && own.options).toEqual(["local", "coreweave"]);
    const draft = climber.fields[1]!;
    expect(draft.kind === "choice" && draft.options).toEqual(["local", "coreweave", "gone"]);
    const judge = climber.fields[2]!;
    expect(judge.kind === "choice" && judge.options).toEqual(["local", "coreweave"]);
  });
});

describe("runsOnProvider", () => {
  it("counts a job by its own provider, else its product's default, else the top-level one, and never a local-only job", () => {
    const settings = fixtureExecution();
    // Reviewer's one editable job runs locally; Climber's draft calls name the provider "gone".
    expect(runsOnProvider(settings, "Reviewer")).toBe(false);
    expect(runsOnProvider(settings, "Climber")).toBe(true);
    const climberLocal = { ...settings, products: settings.products.map((product) => ({ ...product, jobs: product.jobs.map((job) => ({ ...job, provider: null })) })) };
    expect(runsOnProvider(climberLocal, "Climber")).toBe(false);
    expect(runsOnProvider({ ...climberLocal, default: "coreweave" }, "Climber")).toBe(true);
    // Reviewer's local-only jobs stay local whatever the default; its review job falls to it.
    expect(runsOnProvider({ ...climberLocal, default: "coreweave" }, "Reviewer")).toBe(true);
    expect(runsOnProvider({ ...settings, default: "coreweave" }, "Reviewer")).toBe(false);
    expect(runsOnProvider(settings, "Not installed")).toBe(false);
  });
});
