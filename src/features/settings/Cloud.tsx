import { createSignal, onSettled, Show, untrack } from "solid-js";
import { Button, ConfirmDialog, Select, TextField } from "solid-ditto";
import type { CloudSetupActions, EnvironmentActions } from "../../app/store";
import type { CloudLocation, CloudSetup, CloudStatus, Instance } from "../../bridge/types";
import { EnvironmentSync } from "./EnvironmentSync";

type Props = {
  actions: CloudSetupActions;
  environments: EnvironmentActions;
  cloud: CloudStatus;
  instance: Instance;
};

/** What the summary says of a set-up instance, as the last list of chats found it. */
const statusText: Record<Exclude<CloudStatus, "off">, string> = {
  connected: "Connected",
  unreachable: "Unreachable: its chats are grayed until it answers again",
};

type Kind = CloudLocation["kind"];
/** The sheet's fields as typed, which wait while it is closed, so a cancelled setup isn't lost. */
type Draft = { kind: Kind; tag: string; url: string };

/**
 * Settings' Cloud: one row for the cloud instance. When config.json can't be read, the row says so
 * and offers Try Again. Until config.json names one, the row says it isn't set up and offers Set Up Cloud…, a sheet that asks only where the instance is: the tag of
 * the CoreWeave sandbox it runs in, or its WebSocket's URL. Once it names one, the row sums it up
 * with its status, and Manage… shows the rest: where it is, and Sync environment files. Prompting
 * Time connects to an instance it saved from its next start.
 */
export function Cloud(props: Props) {
  const actions = untrack(() => props.actions);
  const [setup, setSetup] = createSignal<CloudSetup | null>(null);
  const [readError, setReadError] = createSignal<string | null>(null);
  // Saved during this visit: config.json names it, but the running app hasn't connected to it.
  const [savedNow, setSavedNow] = createSignal(false);
  const [sheetOpen, setSheetOpen] = createSignal(false);
  const [draft, setDraft] = createSignal<Draft>({ kind: "tag", tag: "", url: "" });
  const [saving, setSaving] = createSignal(false);
  const [saveError, setSaveError] = createSignal<string | null>(null);
  const [managing, setManaging] = createSignal(false);
  let disposed = false;

  function load() {
    setReadError(null);
    actions.loadCloudSetup().then(
      (loaded) => {
        if (disposed) return;
        setSetup(loaded);
        const location = loaded.location;
        if (location) setDraft({ ...draft(), kind: location.kind, ...(location.kind === "tag" ? { tag: location.tag } : { url: location.url }) });
      },
      (reason: unknown) => !disposed && setReadError(messageFor(reason, "Prompting Time could not read config.json.")),
    );
  }

  onSettled(() => {
    load();
    return () => {
      disposed = true;
    };
  });

  const location = () => setup()?.location ?? null;
  /** Connected or unreachable: the running app knows the instance. */
  const known = () => props.cloud !== "off";
  const typed = () => (draft().kind === "tag" ? draft().tag : draft().url).trim();

  async function save() {
    if (typed() === "" || saving()) return;
    setSaving(true);
    setSaveError(null);
    const chosen: CloudLocation = draft().kind === "tag" ? { kind: "tag", tag: typed() } : { kind: "url", url: typed() };
    try {
      const saved = await actions.saveCloudSetup(chosen);
      if (disposed) return;
      setSetup(saved);
      setSavedNow(true);
      setSheetOpen(false);
    } catch (reason) {
      if (!disposed) setSaveError(messageFor(reason, "Prompting Time could not save the cloud instance in config.json."));
    } finally {
      if (!disposed) setSaving(false);
    }
  }

  function openSheet() {
    setSaveError(null);
    setSheetOpen(true);
  }

  /** config.json couldn't be read, and the running app knows no instance: whether one is set up is unknown. */
  const unread = () => readError() !== null && !location() && !known();

  /** "Not set up", or where the instance is and what the app knows of it. */
  const summary = () => {
    const where = location();
    if (unread()) return "Couldn't read whether it is set up";
    if (!where) return known() ? statusText[props.cloud as "connected"] : "Not set up";
    const named = where.kind === "tag" ? `Tag ${where.tag}` : where.url;
    if (savedNow() || !known()) return `${named} · Connects when Prompting Time reopens`;
    return `${named} · ${statusText[props.cloud as "connected" | "unreachable"]}`;
  };

  return (
    <section class="plugin-section" aria-labelledby="cloud-heading">
      <h2 id="cloud-heading" class="section-heading">Cloud</h2>
      <div class="provider-row" role="group" aria-label="Cloud instance">
        <div class="provider-row-head">
          <span class="provider-row-title">Cloud instance</span>
          <span class="plugin-meta" role="status">{summary()}</span>
          {/* One action: read config.json again, set it up, change where it is before Prompting Time connects, or see the rest. */}
          <Show
            when={known() && !savedNow()}
            fallback={
              <Show when={!unread()} fallback={<Button onClick={load}>Try Again</Button>}>
                <Button onClick={openSheet}>{location() ? "Change…" : "Set Up Cloud…"}</Button>
              </Show>
            }
          >
            <Button aria-expanded={managing() ? "true" : "false"} aria-controls="cloud-manage" onClick={() => setManaging((open) => !open)}>Manage…</Button>
          </Show>
        </div>
        <Show when={!location() && setup()}>
          {(current) => <p class="plugin-note">{`Prompting Time keeps where it is in ${current().configPath}.`}</p>}
        </Show>
        <Show when={readError()}>{(error) => <p class="inline-error" role="alert">{error()}</p>}</Show>
      </div>
      <Show when={props.instance === "cloud"}>
        <p class="plugin-note">The jobs and providers above are the cloud instance's.</p>
        <p class="plugin-note">Backups are this Mac's, and the tasks restored from them show when "Run tasks in the cloud" is off.</p>
      </Show>
      <Show when={known() && !savedNow() && managing()}>
        <div id="cloud-manage" class="cloud-manage">
          <div>
            <Button onClick={openSheet}>Change where it is…</Button>
          </div>
          <EnvironmentSync actions={props.environments} cloud={props.cloud} />
        </div>
      </Show>
      <Show when={sheetOpen()}>
        <ConfirmDialog
          open
          title="Set up the cloud instance"
          confirmLabel={saving() ? "Saving…" : "Save"}
          busy={saving()}
          confirmDisabled={typed() === ""}
          onConfirm={() => void save()}
          onCancel={() => setSheetOpen(false)}
        >
          <p>{`Prompting Time saves where the cloud instance is in ${setup()?.configPath ?? "config.json"} and connects to it when you reopen Prompting Time.`}</p>
          <Select
            label="Find it by"
            options={[
              { value: "tag", label: "Its sandbox's tag on CoreWeave" },
              { value: "url", label: "Its WebSocket URL" },
            ]}
            value={draft().kind}
            disabled={saving()}
            onChange={(event) => setDraft({ ...draft(), kind: event.currentTarget.value as Kind })}
          />
          <Show
            when={draft().kind === "tag"}
            fallback={
              <TextField
                label="WebSocket URL"
                hint="For an instance this Mac reaches directly, such as wss://cloud.example.com/ws."
                value={draft().url}
                spellcheck={false}
                autocomplete="off"
                disabled={saving()}
                onInput={(event) => setDraft({ ...draft(), url: event.currentTarget.value })}
              />
            }
          >
            <TextField
              label="Tag"
              hint="The tag of the running CoreWeave sandbox the instance is in, such as prompting-time."
              value={draft().tag}
              spellcheck={false}
              autocomplete="off"
              disabled={saving()}
              onInput={(event) => setDraft({ ...draft(), tag: event.currentTarget.value })}
            />
          </Show>
          <Show when={saveError()}>{(message) => <p role="alert" class="inline-error">{message()}</p>}</Show>
        </ConfirmDialog>
      </Show>
    </section>
  );
}

function messageFor(reason: unknown, fallback: string): string {
  return reason instanceof Error ? reason.message : fallback;
}
