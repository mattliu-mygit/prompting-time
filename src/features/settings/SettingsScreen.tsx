import { createMemo, createSignal, For, onSettled, Show, untrack } from "solid-js";
import { AlertIcon, Button, ConfirmDialog, fieldKey, Highlight, leafFields, searchSettingFields, Select, SettingsSearch, SettingsSearchNotes, TextField, type LeafField, type SettingField } from "solid-ditto";
import type { BackupActions, CloudSetupActions, EnvironmentActions, ExecutionActions, SecretActions } from "../../app/store";
import type { Appearance, CloudStatus, ExecutionProvider, ExecutionSettingChange, Instance, ExecutionSettings, ProviderSource } from "../../bridge/types";
import { Backups } from "./Backups";
import { Cloud } from "./Cloud";
import { Secrets } from "./Secrets";
import { executionFields, isDefaultField, isProductDefaultField, jobAt, LOCAL } from "./executionFields";

export type { ExecutionActions } from "../../app/store";

type Props = {
  actions: ExecutionActions;
  /** "Sync with cloud" and the backups on this Mac, whichever instance the app is in. */
  backups: BackupActions;
  /** Where config.json says the cloud instance is, which Set Up Cloud… writes. */
  cloudSetup: CloudSetupActions;
  /** "Sync environment files", which sends this Mac's to the cloud, whichever instance the app is in. */
  environments: EnvironmentActions;
  /** The cloud's secrets, shown while the cloud is connected. */
  secrets: SecretActions;
  cloud: CloudStatus;
  /** The instance the app is in, whose execution settings the screen edits. */
  instance: Instance;
  /** Light, dark, or macOS's, which this device keeps; a choice applies at once. */
  appearance: Appearance;
  onAppearance(choice: Appearance): void;
};

const APPEARANCES: { value: Appearance; label: string }[] = [
  { value: "system", label: "System" },
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
];

/**
 * Prompting Time's Settings screen, which the app menu's Settings… (⌘,) opens. First General's
 * Appearance. Then, for the instance the left bar's switch picks, where agent work runs: where
 * jobs run by default, and for Prompting Time and each plugin that declares jobs, its default and
 * each job's place, this Mac or a provider installed or set up in the config file, with image
 * settings beside them, all saved in eevee's config; a search box narrows them as the plugin
 * settings form does; a job whose provider has no key yet, or whose last Check said it needs
 * sign-in, says so. Then the providers, each with its version, a Check, and, when it takes one,
 * its API key, which goes once to the provider and is never kept. Last the cloud instance (one row
 * until it is set up), its secrets while it is connected, and the backups from it.
 */
export function SettingsScreen(props: Props) {
  const actions = untrack(() => props.actions);
  const [settings, setSettings] = createSignal<ExecutionSettings | null>(null);
  const [loadError, setLoadError] = createSignal<string | null>(null);
  const [draft, setDraft] = createSignal<Readonly<Record<string, string>>>({});
  const [query, setQuery] = createSignal("");
  const [saving, setSaving] = createSignal(false);
  const [saveError, setSaveError] = createSignal<string | null>(null);
  const [savedNote, setSavedNote] = createSignal(false);
  const [installing, setInstalling] = createSignal(false);
  const [checkStates, setCheckStates] = createSignal<Readonly<Record<string, CheckState>>>({});
  const [signIns, setSignIns] = createSignal<Readonly<Record<string, string>>>({});
  let disposed = false;
  /**
   * Each provider's Check, by its name and version, so a reinstall starts afresh as its row does:
   * the row shows the last result, and a job on a provider whose last Check said it needs sign-in
   * shows that, with Check again, until a Check says otherwise.
   */
  const checks: ProviderChecks = {
    of: (provider) => checkStates()[providerKey(provider)] ?? { kind: "idle" },
    signIn: (provider) => signIns()[providerKey(provider)] ?? null,
    async run(provider) {
      const key = providerKey(provider);
      if (checks.of(provider).kind === "checking") return { kind: "checking" };
      const record = (state: CheckState) => {
        if (!disposed) setCheckStates({ ...checkStates(), [key]: state });
        return state;
      };
      record({ kind: "checking" });
      let result: CheckState;
      let signIn: string | null = null;
      try {
        await actions.checkExecutionProvider({ provider: provider.name });
        result = { kind: "ready" };
      } catch (reason) {
        const message = messageFor(reason, `Prompting Time could not check ${provider.title}.`);
        if (reason instanceof Error && "code" in reason && reason.code === "execution-needs-sign-in") signIn = message;
        result = { kind: "failed", message };
      }
      if (!disposed) {
        const next = { ...signIns() };
        if (signIn === null) delete next[key];
        else next[key] = signIn;
        setSignIns(next);
      }
      return record(result);
    },
  };

  const fields = createMemo(() => {
    const current = settings();
    return current ? executionFields(current) : [];
  });
  const search = createMemo(() => searchSettingFields(fields(), query()));
  /** What the config says for a field now: a job's provider, "" when unset, or a setting's text. */
  const savedValue = (field: LeafField): string => {
    const current = settings();
    if (!current) return "";
    if (isDefaultField(field.path)) return current.default ?? LOCAL;
    if (isProductDefaultField(field.path)) return current.products.find((product) => product.section === field.path[0])?.default ?? "";
    const job = jobAt(current, field.path);
    if (job) return job.job.editable ? job.job.provider ?? "" : LOCAL;
    const setting = current.products.find((product) => product.section === field.path[0])?.settings.find((item) => item.key === field.path[1]);
    return setting?.value ?? "";
  };
  const value = (field: LeafField) => draft()[fieldKey(field)] ?? savedValue(field);
  const changed = (field: LeafField) => {
    const edited = draft()[fieldKey(field)];
    return edited !== undefined && edited.trim() !== savedValue(field).trim();
  };
  const changes = createMemo((): ExecutionSettingChange[] => {
    const current = settings();
    if (!current) return [];
    return leafFields(fields()).filter(changed).map((field) => {
      const [section = "", key = ""] = field.path;
      const next = value(field).trim();
      if (isDefaultField(field.path)) return { kind: "default", provider: next === "" ? null : next };
      if (isProductDefaultField(field.path)) return { kind: "productDefault", section, provider: next === "" ? null : next };
      return jobAt(current, field.path)
        ? { kind: "job", section, job: key, provider: next === "" ? null : next }
        : { kind: "setting", section, key, value: next === "" ? null : next };
    });
  });
  const dirty = () => changes().length > 0;
  /** Where unset jobs run as the form stands: the default choice, edited or saved. */
  const topDefault = () => {
    const field = leafFields(fields()).find((item) => isDefaultField(item.path));
    return field ? value(field) || LOCAL : LOCAL;
  };
  /** Where `section`'s unset jobs run as the form stands: its own default, else the top-level one. */
  const productDefault = (section: string) => {
    const field = leafFields(fields()).find((item) => isProductDefaultField(item.path) && item.path[0] === section);
    return (field ? value(field) : "") || topDefault();
  };
  // Changed settings the search hides: their edits stay in the draft and Save sends them.
  const hiddenEdits = () => {
    const shown = new Set(leafFields(search().fields).map(fieldKey));
    return leafFields(fields()).filter((field) => !shown.has(fieldKey(field)) && changed(field)).length;
  };

  async function load() {
    setLoadError(null);
    try {
      const loaded = await actions.loadExecutionSettings();
      if (!disposed) setSettings(loaded);
    } catch (reason) {
      if (!disposed) setLoadError(messageFor(reason, "Prompting Time could not read where agent work runs."));
    }
  }

  async function save() {
    if (!dirty() || saving()) return;
    setSaving(true);
    setSaveError(null);
    setSavedNote(false);
    try {
      const saved = await actions.saveExecutionSettings({ changes: changes() });
      if (disposed) return;
      setSettings(saved);
      setDraft({});
      setSavedNote(true);
    } catch (reason) {
      if (!disposed) setSaveError(messageFor(reason, "Prompting Time could not save these settings."));
    } finally {
      if (!disposed) setSaving(false);
    }
  }

  function change(field: LeafField, next: string) {
    setDraft({ ...draft(), [fieldKey(field)]: next });
    setSavedNote(false);
  }

  onSettled(() => {
    void load();
    return () => {
      disposed = true;
    };
  });

  return (
    <div class="plugin-settings settings-screen" aria-busy={saving() ? "true" : "false"}>
      <div class="plugin-scroll">
        <div class="plugin-column">
          {/* This device's own settings, which apply at once rather than through the save bar. */}
          <section class="plugin-section" aria-labelledby="general-heading">
            <h2 id="general-heading" class="section-heading">General</h2>
            <Select
              label="Appearance"
              hint="System follows macOS. View › Appearance in the menu bar and ⇧⌘L switch it too."
              options={APPEARANCES}
              value={props.appearance}
              onChange={(event) => props.onAppearance(event.currentTarget.value as Appearance)}
            />
          </section>
          <Show when={loadError()}>
            {(error) => (
              <div role="alert" class="plugin-note">
                <p>{error()}</p>
                <Button onClick={() => void load()}>Read again</Button>
              </div>
            )}
          </Show>
          <Show when={settings()} fallback={<Show when={!loadError()}><p role="status" class="plugin-note">Reading where agent work runs…</p></Show>}>
            {(current) => (
              <>
                <form
                  class="plugin-section"
                  aria-labelledby="execution-jobs-heading"
                  novalidate
                  onSubmit={(event) => {
                    event.preventDefault();
                    void save();
                  }}
                >
                  <h2 id="execution-jobs-heading" class="section-heading">Where agent work runs</h2>
                  <p class="plugin-note">Each job runs on this Mac or on a provider. Prompting Time writes your choices to eevee's config, which each product reads when a job starts.</p>
                  <div class="settings-search">
                    <SettingsSearch value={query()} onInput={setQuery} count={search().count} total={search().total} />
                    <SettingsSearchNotes query={query()} count={search().count} hiddenEdits={hiddenEdits()} onClear={() => setQuery("")} />
                  </div>
                  <div class="settings-fields">
                    <FieldList fields={search().fields} words={search().words} settings={current()} topDefault={topDefault()} productDefault={productDefault} value={value} onChange={change} disabled={saving()} checks={checks} />
                  </div>
                  <For each={current().products.filter((product) => product.sharesWith !== null)}>
                    {(product) => <p class="plugin-note">{`${product.title} uses the same config section as ${product.sharesWith}; its jobs are listed under ${product.sharesWith}.`}</p>}
                  </For>
                </form>
                <Providers settings={current()} actions={actions} checks={checks} onInstall={() => setInstalling(true)} onKeySaved={() => void load()} />
              </>
            )}
          </Show>
          {/* After where agent work runs and its providers, which most visits change: the cloud, its secrets, and backups. */}
          <Cloud actions={props.cloudSetup} environments={props.environments} cloud={props.cloud} instance={props.instance} />
          <Show when={props.cloud === "connected"}>
            <Secrets actions={props.secrets} />
          </Show>
          <Backups actions={props.backups} cloud={props.cloud} />
        </div>
      </div>
      {/* Only once something changed, and while it says what saving did. */}
      <Show when={settings() && (dirty() || saving() || savedNote() || saveError())}>
        <div class="plugin-save-bar">
          <div class="plugin-save-text">
            <Show when={saveError()} fallback={<p class="plugin-note" role="status">{savedNote() ? "Saved." : "Saving keeps the config's comments and the keys this screen doesn't show."}</p>}>
              {(error) => <p role="alert" class="inline-error plugin-refusal">{error()}</p>}
            </Show>
          </div>
          <Button disabled={!dirty() || saving()} onClick={() => { setDraft({}); setSaveError(null); }}>Revert</Button>
          <Button variant="primary" disabled={!dirty() || saving()} onClick={() => void save()}>{saving() ? "Saving…" : "Save"}</Button>
        </div>
      </Show>
      <Show when={installing()}>
        <InstallProviderDialog
          actions={actions}
          instance={props.instance}
          onInstalled={() => {
            setInstalling(false);
            void load();
          }}
          onCancel={() => setInstalling(false)}
        />
      </Show>
    </div>
  );
}

type FieldProps = {
  settings: ExecutionSettings;
  /** Where jobs run by default as the form stands, which a product's Default option names. */
  topDefault: string;
  /** Where a product's unset jobs run as the form stands, which a job's Default option names. */
  productDefault: (section: string) => string;
  value: (field: LeafField) => string;
  onChange(field: LeafField, value: string): void;
  disabled: boolean;
  /** The search's words, marked in each group's title and each field's label and hint. */
  words: readonly string[];
  /** The providers' Checks, whose sign-in failures mark the jobs on them. */
  checks: ProviderChecks;
};

/** Fields in their order; a group is keyed by its path, which keeps its fieldset as the query changes. */
function FieldList(props: FieldProps & { fields: readonly SettingField[] }) {
  return (
    <For each={props.fields} keyed={(field) => (field.kind === "group" ? `group ${JSON.stringify(field.path)}` : field)}>
      {(field) => <FieldView field={field()} settings={props.settings} topDefault={props.topDefault} productDefault={props.productDefault} words={props.words} value={props.value} onChange={props.onChange} disabled={props.disabled} checks={props.checks} />}
    </For>
  );
}

/** A product's group, a job's choice of where it runs, or a text setting. */
function FieldView(props: FieldProps & { field: SettingField }) {
  const field = untrack(() => props.field);
  switch (field.kind) {
    case "group": {
      const group = () => props.field as typeof field;
      return (
        <fieldset class="settings-group">
          <legend><Highlight text={group().title} words={props.words} /></legend>
          <FieldList fields={group().fields} settings={props.settings} topDefault={props.topDefault} productDefault={props.productDefault} words={props.words} value={props.value} onChange={props.onChange} disabled={props.disabled} checks={props.checks} />
        </fieldset>
      );
    }
    case "choice": {
      const located = () => jobAt(props.settings, field.path);
      const ownDefault = isProductDefaultField(field.path);
      const editable = () => isDefaultField(field.path) || ownDefault || (located()?.job.editable ?? false);
      const options = () => {
        const job = located();
        return [
          // A product's unset default follows the top-level one; choosing this clears the product's key.
          ...(ownDefault ? [{ value: "", label: defaultLabel(props.settings, props.topDefault) }] : []),
          // An unset job follows its product's default, then the top-level one, then this Mac; choosing this clears the job's key.
          ...(job?.job.editable ? [{ value: "", label: defaultLabel(props.settings, props.productDefault(job.product.section)) }] : []),
          ...field.options.map((option) => ({ value: option, label: providerLabel(props.settings, option) })),
        ];
      };
      // The provider an editable job runs on as the form stands.
      const jobProvider = () => {
        const job = located();
        if (!job?.job.editable) return null;
        const name = props.value(field) || props.productDefault(job.product.section);
        return props.settings.providers.find((item) => item.name === name) ?? null;
      };
      // That provider, when it takes a key and is known to have none.
      const missingKey = () => {
        const provider = jobProvider();
        return provider?.needsKey && provider.forgeKeySet === false ? provider : null;
      };
      // That provider and its message, when its last Check said it needs sign-in; a missing key comes first.
      const needsSignIn = () => {
        const provider = jobProvider();
        const message = provider && !missingKey() ? props.checks.signIn(provider) : null;
        return provider && message !== null ? { provider, message } : null;
      };
      let jobElement!: HTMLDivElement;
      // Check again: once the provider is ready, the mark and its button go, so the focus, left on
      // the page, moves to the job's choice; a focus the user moved elsewhere meanwhile stays.
      async function checkAgain(provider: ExecutionProvider) {
        const result = await props.checks.run(provider);
        const focus = document.activeElement;
        if (result.kind === "ready" && (focus === null || focus === document.body)) jobElement.querySelector("select")?.focus();
      }
      return (
        <div class="settings-job" ref={jobElement}>
          <Select
            label={<Highlight text={field.title} words={props.words} />}
            hint={field.description ? <Highlight text={field.description} words={props.words} /> : undefined}
            options={options()}
            value={props.value(field)}
            disabled={props.disabled || !editable()}
            onChange={(event) => props.onChange(field, event.currentTarget.value)}
          />
          <Show when={missingKey()}>
            {(provider) => (
              <div class="settings-job-needs" role="group" aria-label={`Needs API key for ${provider().title}: ${field.title}`}>
                <AlertIcon />
                <span>Needs API key —</span>{" "}
                <Button onClick={() => document.getElementById(providerKeyId(provider().name))?.focus()}>Add key</Button>
              </div>
            )}
          </Show>
          <Show when={needsSignIn()}>
            {(needs) => (
              <div class="settings-job-needs" role="group" aria-label={`Needs sign-in for ${needs().provider.title}: ${field.title}`}>
                <AlertIcon />
                <span>Needs sign-in —</span>{" "}
                <Button onClick={() => void checkAgain(needs().provider)}>
                  {props.checks.of(needs().provider).kind === "checking" ? "Checking…" : "Check again"}
                </Button>
                <span class="settings-job-needs-reason">{needs().message}</span>
              </div>
            )}
          </Show>
        </div>
      );
    }
    case "text":
      return (
        <TextField
          label={<Highlight text={field.title} words={props.words} />}
          value={props.value(field)}
          spellcheck={false}
          autocomplete="off"
          disabled={props.disabled}
          onInput={(event) => props.onChange(field, event.currentTarget.value)}
        />
      );
    default:
      return null;
  }
}

/** How an option reads: this Mac, a usable provider's title, or a name the config holds that isn't installed. */
function providerLabel(settings: ExecutionSettings, name: string): string {
  if (name === LOCAL) return "On this Mac";
  const provider = settings.providers.find((item) => item.name === name);
  if (!provider || !usable(provider)) return `${name} (not installed)`;
  return provider.title;
}

/** The option for an unset job, naming where it runs: "Default (on this Mac)" or "Default (Fake Cloud)". */
function defaultLabel(settings: ExecutionSettings, name: string): string {
  if (name === LOCAL) return "Default (on this Mac)";
  const provider = settings.providers.find((item) => item.name === name);
  return provider && usable(provider) ? `Default (${provider.title})` : `Default (${name}, not installed)`;
}

/** Whether jobs can run on a provider: it is installed, or the config file sets it up by hand. */
function usable(provider: ExecutionProvider): boolean {
  return provider.installed || provider.configured;
}

/** The installed providers and those the config names that aren't installed, and Install provider…. */
function Providers(props: { settings: ExecutionSettings; actions: ExecutionActions; checks: ProviderChecks; onInstall(): void; onKeySaved(): void }) {
  return (
    <section class="plugin-section" aria-labelledby="execution-providers-heading">
      <h2 id="execution-providers-heading" class="section-heading">Providers</h2>
      <Show when={props.settings.providers.length > 0} fallback={<p class="plugin-note">No provider is installed, so every job runs on this Mac.</p>}>
        <ul class="provider-rows">
          <For each={props.settings.providers} keyed={providerKey}>
            {(provider) => <ProviderRow provider={provider()} actions={props.actions} checks={props.checks} onKeySaved={() => props.onKeySaved()} />}
          </For>
        </ul>
      </Show>
      <div>
        <Button onClick={() => props.onInstall()}>Install provider…</Button>
      </div>
    </section>
  );
}

type CheckState = { kind: "idle" } | { kind: "checking" } | { kind: "ready" } | { kind: "failed"; message: string };
/** The providers' Checks, which SettingsScreen keeps so a provider's row and its jobs' marks agree. */
type ProviderChecks = {
  of(provider: ExecutionProvider): CheckState;
  /** The provider's message when its last finished Check said it needs sign-in, else null. */
  signIn(provider: ExecutionProvider): string | null;
  /** Checks the provider, unless a Check of it is running, and gives the result. */
  run(provider: ExecutionProvider): Promise<CheckState>;
};
type KeyState = { kind: "idle" } | { kind: "saving" } | { kind: "saved" } | { kind: "failed"; message: string };

/**
 * One provider: its title and version, Check with its result under it, and, for one that needs a
 * key, a password field whose key goes once to the provider's set-key. The field clears as the key
 * is sent, so Prompting Time holds it no longer than the request.
 */
function ProviderRow(props: { provider: ExecutionProvider; actions: ExecutionActions; checks: ProviderChecks; onKeySaved(): void }) {
  const keyId = providerKeyId(untrack(() => props.provider.name));
  const check = () => props.checks.of(props.provider);
  const [key, setKey] = createSignal("");
  const [keyState, setKeyState] = createSignal<KeyState>({ kind: "idle" });
  let disposed = false;
  onSettled(() => () => {
    disposed = true;
  });

  async function saveKey(event: SubmitEvent) {
    event.preventDefault();
    const entered = key();
    if (entered.trim() === "" || keyState().kind === "saving") return;
    setKey("");
    setKeyState({ kind: "saving" });
    try {
      await props.actions.setExecutionProviderKey({ provider: props.provider.name, key: entered });
      if (disposed) return;
      setKeyState({ kind: "saved" });
      // What the screen knows of the key, such as the jobs it marks, comes from the providers' list.
      props.onKeySaved();
    } catch (reason) {
      if (!disposed) setKeyState({ kind: "failed", message: messageFor(reason, `Prompting Time could not give ${props.provider.title} the key.`) });
    }
  }

  return (
    <li class="provider-row">
      <div class="provider-row-head">
        <span class="provider-row-title">{props.provider.title}</span>
        <span class="plugin-meta">{providerMeta(props.provider)}</span>
        <Show when={usable(props.provider)}>
          <Button aria-label={`Check ${props.provider.title}`} disabled={check().kind === "checking"} onClick={() => void props.checks.run(props.provider)}>
            {check().kind === "checking" ? "Checking…" : "Check"}
          </Button>
        </Show>
      </div>
      <Show when={props.provider.installed && props.provider.runsOtherProgram}>
        <p class="plugin-note">The config file runs a different program for this provider.</p>
      </Show>
      <Show when={usable(props.provider) && check().kind !== "idle"}>
        <p class={check().kind === "failed" ? "inline-error" : "plugin-note"} role="status">{checkText(check())}</p>
      </Show>
      <Show when={props.provider.installed && props.provider.needsKey}>
        <form class="provider-key" onSubmit={(event) => void saveKey(event)}>
          <div class="pt-field">
            <label class="pt-field-label" for={keyId}>{props.provider.title} API key</label>
            <div class="pt-field-control">
              <input
                id={keyId}
                class="pt-input"
                type="password"
                autocomplete="off"
                spellcheck={false}
                value={key()}
                disabled={keyState().kind === "saving"}
                onInput={(event) => setKey(event.currentTarget.value)}
              />
            </div>
          </div>
          <Button type="submit" disabled={key().trim() === "" || keyState().kind === "saving"}>Set key</Button>
        </form>
        <Show when={props.provider.forgeKeySet !== null}>
          <p class="plugin-note">This instance keeps the key. {props.provider.forgeKeySet ? "A key is set." : "No key is set."}</p>
        </Show>
        <Show when={keyState().kind !== "idle"}>
          <p class={keyState().kind === "failed" ? "inline-error" : "plugin-note"} role="status">{keyText(keyState(), props.provider.title)}</p>
        </Show>
      </Show>
    </li>
  );
}

/** A provider's name and version, which key its row and its Check. */
function providerKey(provider: ExecutionProvider): string {
  return `${provider.name} ${provider.version ?? ""}`;
}

/** The ID of a provider's key field, which a job's Add key focuses. */
function providerKeyId(name: string): string {
  return `provider-key-${name}`;
}

function providerMeta(provider: ExecutionProvider): string {
  if (provider.installed) return `Version ${provider.version ?? "unknown"}`;
  return provider.configured ? "Set up in the config file" : "Not installed";
}

function checkText(state: CheckState): string {
  switch (state.kind) {
    case "checking": return "Checking…";
    case "ready": return "Ready.";
    case "failed": return state.message;
    case "idle": return "";
  }
}

function keyText(state: KeyState, title: string): string {
  switch (state.kind) {
    case "saving": return `Giving ${title} the key…`;
    case "saved": return "Key saved.";
    case "failed": return state.message;
    case "idle": return "";
  }
}

/**
 * Installs a provider from a release archive's https URL or an archive file on this Mac, checked
 * against the SHA-256 the user gives, as a plugin installs. A refusal stays in the dialog; an
 * install replaces a provider of the same name whole, or leaves it as it was.
 */
function InstallProviderDialog(props: { actions: ExecutionActions; instance: Instance; onInstalled(): void; onCancel(): void }) {
  // The cloud instance can't read an archive on this Mac, so it takes only a release URL.
  const onMac = untrack(() => props.instance === "local");
  const [location, setLocation] = createSignal("");
  const [sha256, setSha256] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const checksum = () => sha256().trim().toLowerCase();
  const source = (): ProviderSource | null => {
    const where = location().trim();
    if (!/^[0-9a-f]{64}$/.test(checksum())) return null;
    if (where.startsWith("https://")) return { kind: "release", url: where, sha256: checksum() };
    if (onMac && where.startsWith("/")) return { kind: "archive", path: where, sha256: checksum() };
    return null;
  };

  async function choose() {
    try {
      const path = await props.actions.pickProviderArchive();
      if (path) setLocation(path);
    } catch (reason) {
      setError(messageFor(reason, "Prompting Time could not open the archive picker."));
    }
  }

  async function install() {
    const chosen = source();
    if (!chosen) return;
    setBusy(true);
    setError(null);
    try {
      await props.actions.installExecutionProvider({ source: chosen });
      props.onInstalled();
    } catch (reason) {
      setError(messageFor(reason, "Prompting Time could not install the provider."));
      setBusy(false);
    }
  }

  return (
    <ConfirmDialog
      open
      title="Install a provider"
      confirmLabel={busy() ? "Installing…" : "Install"}
      busy={busy()}
      confirmDisabled={source() === null}
      onConfirm={() => void install()}
      onCancel={() => props.onCancel()}
    >
      <p>Prompting Time installs the archive only if its SHA-256 matches and the provider speaks contract version 1. It replaces an installed provider of the same name. A program the config file names for it by hand stays the one jobs run.</p>
      <div class="install-provider-location">
        <TextField
          label={onMac ? "Release URL or archive file" : "Release URL"}
          hint={onMac ? "An https URL, or the path of a .tar.gz on this Mac." : "An https URL. The cloud instance downloads it; it can't read files on this Mac."}
          value={location()}
          spellcheck={false}
          autocomplete="off"
          disabled={busy()}
          onInput={(event) => setLocation(event.currentTarget.value)}
        />
        <Show when={onMac}>
          <Button disabled={busy()} onClick={() => void choose()}>Choose file…</Button>
        </Show>
      </div>
      <TextField
        label="SHA-256"
        hint="The archive's checksum, 64 hexadecimal digits, such as the ones in its .sha256 file."
        value={sha256()}
        spellcheck={false}
        autocomplete="off"
        disabled={busy()}
        onInput={(event) => setSha256(event.currentTarget.value)}
      />
      <Show when={error()}>{(message) => <p role="alert" class="inline-error">{message()}</p>}</Show>
    </ConfirmDialog>
  );
}

function messageFor(reason: unknown, fallback: string): string {
  return reason instanceof Error ? reason.message : fallback;
}
