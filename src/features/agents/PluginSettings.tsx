import { createMemo, createSignal, createUniqueId, flush, For, onSettled, Show, untrack } from "solid-js";
import { Button, changedSettings, Checkbox, ConfirmDialog, fieldKey, formValue, Highlight, leafFields, NumberField, rangeError, searchSettingFields, Select, settingFields, SettingsSearch, SettingsSearchNotes, StatusDot, Textarea, TextField, valueAt, type FormValue, type LeafField, type SettingField } from "solid-ditto";
import type { PluginGrant, PluginNeed, PluginSnapshot, PluginSource } from "../../bridge/types";
import type { PluginActions, PluginStatusRead } from "../../app/store";
import { needRisk } from "./needs";
import { describeAgent, missingPrograms } from "./status";

/** Prints the settings as one JSON object; the host's convention, as Whooper's whooper-settings get. */
const GET_SETTINGS = "get-settings";
/** Checks and saves the settings given as one JSON argument; the host's save_plugin_settings runs it. */
const SAVE_SETTINGS = "save-settings";

type Props = {
  plugin: PluginSnapshot;
  status: PluginStatusRead | undefined;
  actions: PluginActions;
  /** Takes back one of the plugin's needs the user allowed; a refusal is thrown. */
  onRemoveAccess(need: PluginNeed): Promise<void>;
  onAllowAccess(need: PluginNeed): Promise<void>;
};

/**
 * A background agent's Settings tab: first its settings in a form drawn from its settings schema,
 * then what it is and where it came from, what the user allowed it beyond its own folders, whether
 * its process runs and who started it, and the programs it needs. The form refuses a number outside its schema's range; the plugin checks the rest and
 * saves the settings, and a refusal shows the plugin's own words. A search box above the fields
 * narrows them; fields it hides keep their edits, and Save sends them. A number out of range that the
 * search hides shows its title and reason under the search, with a Show button that clears the search
 * and focuses the field. The caller makes one per plugin.
 */
export function PluginSettings(props: Props) {
  const name = untrack(() => props.plugin.name);
  const fields = createMemo(() => settingFields(props.plugin.settingsSchema));
  const editable = () => [GET_SETTINGS, SAVE_SETTINGS].every((action) => props.plugin.actions.some((item) => item.name === action && !item.confirm));
  const [saved, setSaved] = createSignal<Record<string, unknown> | null>(null);
  const [loadError, setLoadError] = createSignal<string | null>(null);
  const [draft, setDraft] = createSignal<Readonly<Record<string, FormValue>>>({});
  const [saving, setSaving] = createSignal(false);
  const [saveError, setSaveError] = createSignal<string | null>(null);
  const [savedNote, setSavedNote] = createSignal(false);
  const [query, setQuery] = createSignal("");
  let disposed = false;

  const changes = createMemo(() => changedSettings(fields(), saved(), draft()));
  const dirty = () => Object.keys(changes()).length > 0;
  const value = (field: LeafField) => draft()[fieldKey(field)] ?? formValue(field, valueAt(saved(), field.path));
  // Save stays off while a field shows a number outside its schema's range, which the field explains beside it.
  const canSave = () => dirty() && !saving() && leafFields(fields()).every((field) => rangeError(field, value(field)) === null);
  const search = createMemo(() => searchSettingFields(fields(), query()));
  const shown = createMemo(() => new Set(leafFields(search().fields).map(fieldKey)));
  // Changed settings the search hides: their edits stay in the draft and Save sends them.
  const hiddenEdits = () => leafFields(fields()).filter((field) => !shown().has(fieldKey(field)) && Object.keys(changedSettings([field], saved(), draft())).length > 0).length;
  // The first number out of range that the search hides, so Save is off for a reason the form doesn't show.
  const hiddenProblem = createMemo(() => {
    const field = leafFields(fields()).find((field) => !shown().has(fieldKey(field)) && rangeError(field, value(field)) !== null);
    return field ? { field, reason: rangeError(field, value(field))! } : null;
  });
  let form: HTMLFormElement | undefined;
  function reveal(field: LeafField) {
    setQuery("");
    flush();
    const key = fieldKey(field);
    const control = [...(form?.querySelectorAll<HTMLElement>("[data-setting]") ?? [])].find((control) => control.dataset.setting === key);
    control?.focus();
  }

  async function readSettings(): Promise<Record<string, unknown>> {
    const result = await props.actions.pluginRequest({ plugin: name, action: GET_SETTINGS, args: [], confirmedFingerprint: null });
    if (result.exitCode !== 0) throw new Error(result.stderr.trim() || `${GET_SETTINGS} exited with ${result.exitCode ?? "a signal"}.`);
    let settings: unknown;
    try {
      settings = JSON.parse(result.stdout);
    } catch {
      settings = null;
    }
    if (typeof settings !== "object" || settings === null || Array.isArray(settings)) {
      throw new Error(`${props.plugin.title} did not print its settings as JSON.`);
    }
    return settings as Record<string, unknown>;
  }

  async function load() {
    setLoadError(null);
    try {
      const settings = await readSettings();
      if (!disposed) setSaved(settings);
    } catch (reason) {
      if (!disposed) setLoadError(messageFor(reason));
    }
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!canSave()) return;
    setSaving(true);
    setSaveError(null);
    setSavedNote(false);
    try {
      const result = await props.actions.savePluginSettings({ plugin: name, values: JSON.stringify(changes()) });
      if (disposed) return;
      if (result.exitCode !== 0) {
        setSaveError(result.stderr.trim() || result.stdout.trim() || `${props.plugin.title} refused the settings.`);
        return;
      }
      // Show what the plugin saved, which it may have written differently than the form sent.
      let settings: Record<string, unknown>;
      try {
        settings = await readSettings();
      } catch (reason) {
        if (!disposed) setSaveError(`Saved, but Prompting Time could not read the settings back: ${messageFor(reason)}`);
        return;
      }
      if (disposed) return;
      setSaved(settings);
      setDraft({});
      setSavedNote(true);
    } catch (reason) {
      if (!disposed) setSaveError(messageFor(reason));
    } finally {
      if (!disposed) setSaving(false);
    }
  }

  function change(field: LeafField, next: FormValue) {
    setDraft({ ...draft(), [fieldKey(field)]: next });
    setSavedNote(false);
  }

  onSettled(() => {
    if (untrack(editable)) void load();
    return () => {
      disposed = true;
    };
  });

  return (
    // novalidate: the form shows its own message for a number outside its schema's range, and leaves every other check, such as whether an integer is whole, to the plugin, whose refusal shows.
    <form ref={form} class="plugin-settings" aria-label={`${props.plugin.title} settings`} aria-busy={saving() ? "true" : "false"} novalidate onSubmit={(event) => void save(event)}>
      <div class="plugin-scroll">
        <div class="plugin-column">
          <section class="plugin-section" aria-labelledby="plugin-settings-heading">
            <h3 id="plugin-settings-heading" class="section-heading">Settings</h3>
            <Show when={editable()} fallback={<p class="plugin-note">{props.plugin.title} cannot print and save its settings, so they cannot be edited here.</p>}>
              <Show when={loadError()}>
                {(error) => (
                  <div role="alert" class="plugin-note">
                    <p>{props.plugin.title} could not print its settings: {error()}</p>
                    <Button onClick={() => void load()}>Read settings again</Button>
                  </div>
                )}
              </Show>
              <Show when={saved()} fallback={<Show when={!loadError()}><p role="status" class="plugin-note">Reading {props.plugin.title}'s settings…</p></Show>}>
                <Show when={fields().length > 0} fallback={<p class="plugin-note">{props.plugin.title} describes no settings.</p>}>
                  <div class="settings-search">
                    <SettingsSearch value={query()} onInput={setQuery} count={search().count} total={search().total} />
                    <SettingsSearchNotes query={query()} count={search().count} hiddenEdits={hiddenEdits()} onClear={() => setQuery("")} />
                    <Show when={hiddenProblem()}>
                      {(problem) => (
                        <p class="pt-settings-search-note">
                          <span class="pt-field-error">{problem().field.title}: {problem().reason}</span>
                          <Button onClick={() => reveal(problem().field)}>Show</Button>
                        </p>
                      )}
                    </Show>
                  </div>
                  <div class="settings-fields">
                    <FieldList fields={search().fields} words={search().words} value={value} onChange={change} disabled={saving()} />
                  </div>
                </Show>
              </Show>
            </Show>
          </section>
          <section class="plugin-section" aria-labelledby="plugin-about-heading">
            <h3 id="plugin-about-heading" class="section-heading">About</h3>
            <p>{props.plugin.description}</p>
            <p class="plugin-meta">Version {props.plugin.version} · {sourceText(props.plugin.source)}</p>
          </section>
          <Access plugin={props.plugin} onRemove={(need) => props.onRemoveAccess(need)} onAllow={(need) => props.onAllowAccess(need)} />
          <ProcessState plugin={props.plugin} status={props.status} />
          <Programs plugin={props.plugin} />
        </div>
      </div>
      <Show when={editable() && saved()}>
        <div class="plugin-save-bar">
          <div class="plugin-save-text">
            <Show
              when={saveError()}
              fallback={<p class="plugin-note" role="status">{savedNote() ? "Saved." : `${props.plugin.title} checks these settings and saves them in its own config.`}</p>}
            >
              {(error) => <p role="alert" class="inline-error plugin-refusal">{error()}</p>}
            </Show>
          </div>
          <Button disabled={!dirty() || saving()} onClick={() => { setDraft({}); setSaveError(null); }}>Revert</Button>
          <Button type="submit" variant="primary" disabled={!canSave()}>{saving() ? "Saving…" : "Save"}</Button>
        </div>
      </Show>
    </form>
  );
}

type FieldProps = {
  value: (field: LeafField) => FormValue;
  onChange(field: LeafField, value: FormValue): void;
  disabled: boolean;
  /** The search's words, marked in each title and description. */
  words: readonly string[];
};

/**
 * Fields in their order. The search makes a new object for each group it narrows, so a group is
 * keyed by its path, which keeps its fieldset and the fields in it as the query changes.
 */
function FieldList(props: FieldProps & { fields: readonly SettingField[] }) {
  return (
    <For each={props.fields} keyed={(field) => (field.kind === "group" ? `group ${JSON.stringify(field.path)}` : field)}>
      {(field) => <FieldView field={field()} words={props.words} value={props.value} onChange={props.onChange} disabled={props.disabled} />}
    </For>
  );
}

/** One field, or a group of fields as a fieldset with its title as the legend. */
function FieldView(props: FieldProps & { field: SettingField }) {
  const field = untrack(() => props.field);
  const hint = field.description ?? undefined;
  switch (field.kind) {
    case "group": {
      // The same group at each query, narrowed to the fields that match.
      const group = () => props.field as typeof field;
      return (
        <fieldset class="settings-group">
          <legend><Highlight text={group().title} words={props.words} /></legend>
          <Show when={group().description}>{(description) => <p class="plugin-note"><Highlight text={description()} words={props.words} /></p>}</Show>
          <FieldList fields={group().fields} words={props.words} value={props.value} onChange={props.onChange} disabled={props.disabled} />
        </fieldset>
      );
    }
    case "integer":
    case "number":
      return (
        <NumberField
          data-setting={fieldKey(field)}
          label={<Highlight text={field.title} words={props.words} />}
          unit={field.unit ?? undefined}
          hint={hint ? <Highlight text={hint} words={props.words} /> : undefined}
          error={rangeError(field, props.value(field)) ?? undefined}
          min={field.minimum ?? undefined}
          max={field.maximum ?? undefined}
          step={field.kind === "integer" ? 1 : "any"}
          value={props.value(field) as string}
          disabled={props.disabled}
          onInput={(event) => props.onChange(field, event.currentTarget.value)}
        />
      );
    case "text":
      return <TextField label={<Highlight text={field.title} words={props.words} />} hint={hint ? <Highlight text={hint} words={props.words} /> : undefined} value={props.value(field) as string} disabled={props.disabled} onInput={(event) => props.onChange(field, event.currentTarget.value)} />;
    case "choice": {
      const options = () => [
        // An unset choice shows as unset rather than as the first option, which would read as chosen.
        ...(props.value(field) === "" ? [{ value: "", label: "Not set" }] : []),
        ...field.options.map((option) => ({ value: option, label: optionLabel(option) })),
      ];
      return <Select label={<Highlight text={field.title} words={props.words} />} hint={hint ? <Highlight text={hint} words={props.words} /> : undefined} options={options()} value={props.value(field) as string} disabled={props.disabled} onChange={(event) => props.onChange(field, event.currentTarget.value)} />;
    }
    case "choices":
      return (
        <fieldset class="settings-choices">
          <legend><Highlight text={field.title} words={props.words} /></legend>
          <div class="settings-choice-row">
            <For each={field.options}>
              {(option) => (
                <Checkbox
                  label={<Highlight text={optionLabel(option)} words={props.words} />}
                  checked={(props.value(field) as string[]).includes(option)}
                  disabled={props.disabled}
                  onChange={(event) => {
                    const chosen = props.value(field) as string[];
                    props.onChange(field, event.currentTarget.checked ? [...chosen, option] : chosen.filter((item) => item !== option));
                  }}
                />
              )}
            </For>
          </div>
          <Show when={hint}>{(text) => <p class="plugin-note"><Highlight text={text()} words={props.words} /></p>}</Show>
        </fieldset>
      );
    case "list": {
      const id = createUniqueId();
      return (
        <div class="settings-list">
          <label class="settings-label" for={id}><Highlight text={field.title} words={props.words} /></label>
          <Textarea
            id={id}
            label={field.title}
            rows={3}
            grow
            value={props.value(field) as string}
            disabled={props.disabled}
            aria-describedby={`${id}-hint`}
            onInput={(event) => props.onChange(field, event.currentTarget.value)}
          />
          <p id={`${id}-hint`} class="plugin-note">One per line.<Show when={hint}>{(text) => <> <Highlight text={text()} words={props.words} /></>}</Show></p>
        </div>
      );
    }
    case "switch":
      return (
        <div class="settings-switch">
          <Checkbox label={<Highlight text={field.title} words={props.words} />} checked={props.value(field) === true} disabled={props.disabled} onChange={(event) => props.onChange(field, event.currentTarget.checked)} />
          <Show when={hint}>{(text) => <p class="plugin-note"><Highlight text={text()} words={props.words} /></p>}</Show>
        </div>
      );
  }
}

/** A time the host sends, in milliseconds since 1970, as the reader's date and time. */
function when(millis: string): string {
  return new Date(Number(millis)).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

/** `bytes` for reading, such as "1.5 GB". */
function byteSize(bytes: number): string {
  const units = ["bytes", "KB", "MB", "GB", "TB"];
  let size = bytes;
  let unit = 0;
  while (size >= 1000 && unit < units.length - 1) {
    size /= 1000;
    unit += 1;
  }
  return unit === 0 ? `${size} bytes` : `${size.toFixed(size < 10 ? 1 : 0)} ${units[unit]}`;
}

/**
 * Access: for a plugin that asks for more than its own folders, each need the user allowed, as its
 * risk, when it was allowed, and, for files on the machine, when the plugin last used them, with
 * Remove access, which takes effect at its next command or request. A need the user refused or took
 * back is listed as not allowed, with Allow…, which shows the same risk the install dialog did and
 * gives it on confirm; an update asks only about needs the installed version didn't declare. For
 * files on the machine it also says what the storage helper holds for the plugin, which Prompting
 * Time deletes 7 days after each was held, access or not. On the Mac, where the plugin runs as the
 * user, one line says so instead.
 */
function Access(props: { plugin: PluginSnapshot; onRemove(need: PluginNeed): Promise<void>; onAllow(need: PluginNeed): Promise<void> }) {
  const [removing, setRemoving] = createSignal<PluginNeed | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [asking, setAsking] = createSignal<PluginNeed | null>(null);
  const [allowing, setAllowing] = createSignal(false);
  const [allowError, setAllowError] = createSignal<string | null>(null);
  function ask(need: PluginNeed) {
    setAllowError(null);
    setAsking(need);
  }
  async function allow(need: PluginNeed) {
    setAllowing(true);
    setAllowError(null);
    try {
      await props.onAllow(need);
      setAsking(null);
    } catch (reason) {
      setAllowError(reason instanceof Error ? reason.message : "Prompting Time could not allow the access.");
    } finally {
      setAllowing(false);
    }
  }
  const needs = () => props.plugin.needs ?? [];
  const grant = (need: PluginNeed): PluginGrant | undefined => (props.plugin.grants ?? []).find((grant) => grant.need === need);
  async function remove(need: PluginNeed) {
    setRemoving(need);
    setError(null);
    try {
      await props.onRemove(need);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : "Prompting Time could not remove the access.");
    } finally {
      setRemoving(null);
    }
  }
  return (
    <Show when={needs().length > 0}>
      <section class="plugin-section" aria-labelledby="plugin-access-heading">
        <h3 id="plugin-access-heading" class="section-heading">Access</h3>
        <Show
          when={props.plugin.ownUser}
          fallback={<p class="plugin-note">On this Mac, plugins run as you and can already read and delete your files; what {props.plugin.title} asks for applies only on a cloud machine.</p>}
        >
          <ul class="plugin-access" aria-label={`What ${props.plugin.title} may do`}>
            <For each={needs()}>
              {(need) => (
                <li>
                  <p>{needRisk(need, props.plugin.title).risk}</p>
                  <Show
                    when={grant(need)}
                    fallback={
                      <>
                        <p class="plugin-meta">Not allowed.</p>
                        <Button disabled={removing() !== null || asking() !== null} onClick={() => ask(need)}>
                          Allow…
                        </Button>
                      </>
                    }
                  >
                    {(allowed) => (
                      <>
                        <p class="plugin-meta">
                          {`Allowed ${when(allowed().grantedAt)}`}
                          <Show when={need === "machine_storage"}>
                            {" · "}
                            {allowed().lastUsed === null ? "Not used yet" : `Last used ${when(allowed().lastUsed!)}`}
                          </Show>
                        </p>
                        <Button disabled={removing() !== null} onClick={() => void remove(need)}>
                          {removing() === need ? "Removing…" : "Remove access"}
                        </Button>
                      </>
                    )}
                  </Show>
                  <Show when={need === "machine_storage" && props.plugin.held}>
                    {(held) => (
                      <p class="plugin-meta">
                        {`Holding ${held().count === 1 ? "1 item" : `${held().count} items`} (${byteSize(Number(held().bytes))}) it moved aside. Prompting Time deletes each 7 days after it was held, even if you remove access.`}
                      </p>
                    )}
                  </Show>
                </li>
              )}
            </For>
          </ul>
          <Show when={error()}>{(message) => <p role="alert" class="inline-error">{message()}</p>}</Show>
          <Show when={asking()}>
            {(need) => (
              <ConfirmDialog
                open
                title={`Allow ${props.plugin.title} this access?`}
                confirmLabel={allowing() ? "Allowing…" : "Allow"}
                busy={allowing()}
                onConfirm={() => void allow(need())}
                onCancel={() => setAsking(null)}
              >
                <p><strong>{needRisk(need(), props.plugin.title).risk}</strong></p>
                <p>{needRisk(need(), props.plugin.title).detail}</p>
                <p>{need() === "forge_key" ? "Prompting Time restarts it with the key now" : "It takes effect at its next command or request"}, and Remove access here takes it back.</p>
                <Show when={allowError()}>{(message) => <p role="alert" class="inline-error">{message()}</p>}</Show>
              </ConfirmDialog>
            )}
          </Show>
        </Show>
      </section>
    </Show>
  );
}

/** Who runs the plugin's start command, and how its last run ended. */
function ProcessState(props: { plugin: PluginSnapshot; status: PluginStatusRead | undefined }) {
  const row = () => describeAgent(props.plugin, props.status);
  const process = () => props.plugin.process;
  const exit = () => {
    const current = process();
    return current.kind === "notRunning" ? current.exit : null;
  };
  const sentence = () => {
    const current = process();
    if (current.kind === "started") return `Prompting Time started it (process ${current.pid}) and stops it when Prompting Time quits.`;
    if (current.kind === "runningElsewhere") return `A copy started elsewhere, such as in a terminal, runs it (process ${current.pid}); Prompting Time leaves that copy running.`;
    if (props.plugin.settingsError || missingPrograms(props.plugin).length > 0) return "Prompting Time starts it when it opens once nothing below is missing.";
    return "Prompting Time starts it when it opens.";
  };
  return (
    <section class="plugin-section" aria-labelledby="plugin-process-heading">
      <h3 id="plugin-process-heading" class="section-heading">Process</h3>
      <p class="plugin-state"><StatusDot status={row().status} /><span>{row().meta}</span></p>
      <p class="plugin-note">{sentence()}</p>
      <Show when={props.status?.error}>{(error) => <p class="plugin-note">Its status action failed: {error()}</p>}</Show>
      <Show when={exit()?.output}>{(output) => <pre class="plugin-log" aria-label="The end of its output">{output()}</pre>}</Show>
    </section>
  );
}

/** The programs the manifest lists, each found, missing, or not needed with these settings. */
function Programs(props: { plugin: PluginSnapshot }) {
  const missing = () => missingPrograms(props.plugin);
  return (
    <section class="plugin-section" aria-labelledby="plugin-programs-heading">
      <h3 id="plugin-programs-heading" class="section-heading">Programs</h3>
      <Show when={props.plugin.settingsError}>
        {(error) => <p role="alert" class="inline-error">Prompting Time could not read the settings that decide which programs are needed: {error()}</p>}
      </Show>
      <Show when={missing().length > 0}>
        <p role="alert" class="inline-error">Missing: {missing().join(", ")}. Install {missing().length === 1 ? "it" : "them"} on the PATH, then reopen Prompting Time to start {props.plugin.title}.</p>
      </Show>
      <ul class="plugin-programs">
        <For each={props.plugin.prerequisites}>
          {(program) => (
            <li data-state={program.path ? "found" : program.needed ? "missing" : "unneeded"}>
              <code>{program.command}</code>
              <span>{program.path ?? (program.needed ? `missing. ${program.purpose}` : "not needed with these settings")}</span>
            </li>
          )}
        </For>
      </ul>
    </section>
  );
}

/** The actions the plugin declares, and which of them wait for your confirmation. */
export function PluginInspector(props: { plugin: PluginSnapshot }) {
  return (
    <>
      <section class="inspector-section" aria-labelledby="plugin-actions-heading">
        <div class="inspector-section-heading"><h2 id="plugin-actions-heading">Actions</h2></div>
        <dl class="inspector-list">
          <For each={props.plugin.actions}>
            {(action) => (
              <div title={action.description}>
                <dt>{action.title}</dt>
                <dd>{action.confirm ? "Asks you first" : "Runs without asking"}</dd>
              </div>
            )}
          </For>
        </dl>
      </section>
      <section class="inspector-section" aria-labelledby="plugin-files-heading">
        <div class="inspector-section-heading"><h2 id="plugin-files-heading">Files</h2></div>
        <dl class="inspector-list">
          <div><dt>Plugin</dt><dd>{props.plugin.folder}</dd></div>
          <div><dt>State</dt><dd>{props.plugin.stateFolder}</dd></div>
        </dl>
      </section>
    </>
  );
}

export function sourceText(source: PluginSource): string {
  switch (source.kind) {
    case "release": return `release archive ${source.url}, SHA-256 ${source.sha256.slice(0, 12)}…`;
    case "archive": return `local archive ${source.path}, SHA-256 ${source.sha256.slice(0, 12)}…`;
    case "folder": return `folder ${source.path}, run in place`;
  }
}

function optionLabel(option: string): string {
  return option.charAt(0).toUpperCase() + option.slice(1);
}

function messageFor(reason: unknown): string {
  return reason instanceof Error ? reason.message : "Prompting Time could not reach the plugin.";
}
