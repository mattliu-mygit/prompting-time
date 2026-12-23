import { createSignal, createUniqueId, Match, Show, Switch, untrack } from "solid-js";
import { ConfirmDialog, NumberField, Select, TextField, Textarea } from "solid-ditto";
import type { SecretActions } from "../../app/store";
import type { SecretRow, SecretSource } from "../../bridge/types";
import { runsOnMac } from "./secretsWork";

type Props = {
  actions: SecretActions;
  /** "source" adds a secret, or edits `row`'s source and schedule; "value" sets `row`'s value alone. */
  mode: "source" | "value";
  row: SecretRow | null;
  /** Called once it saved, with what to say, or when Matt cancels, with null. */
  onClose(saved: string | null): void;
};

type Kind = "paste" | "mac_command" | "mac_keychain" | "cloud_refresher";

const KINDS: { value: Kind; label: string }[] = [
  { value: "paste", label: "A value you paste" },
  { value: "mac_command", label: "A command on a Mac" },
  { value: "mac_keychain", label: "A Keychain item on a Mac" },
  { value: "cloud_refresher", label: "A refresher the cloud runs" },
];

const DAY = 24 * 60 * 60;
const NAME = /^[A-Z_][A-Z0-9_]*$/;

/** Words split on commas and spaces, such as hosts. */
const words = (text: string) => text.split(/[\s,]+/).filter(Boolean);

/** An argument as a shell would read it back: bare when it's plain, else in single quotes. */
const quoted = (arg: string) => (/^[A-Za-z0-9\-_./=:@%+,]+$/.test(arg) ? arg : `'${arg.replaceAll("'", "'\\''")}'`);

/** What runs, as Matt reads it before approving or saving: the command, the Keychain item, or the script and what it reaches; null for a source that runs nothing. */
export function sourceText(source: SecretSource): string | null {
  switch (source.kind) {
    case "mac_command": {
      const command = source.argv.map(quoted).join(" ");
      return source.jsonField ? `${command}\n(its JSON's ${source.jsonField})` : command;
    }
    case "mac_keychain":
      return `the Keychain item with service ${source.service} and account ${source.account}`;
    case "cloud_refresher":
      return `${source.script}\n\nreaches: ${source.hosts.join(", ") || "nothing"}\nwrites: ${source.writes.join(", ") || "nothing"}`;
    default:
      return null;
  }
}

/**
 * Adds or edits a cloud secret: where its value comes from and how often it's refreshed, or sets
 * its value alone. A value goes in a hidden field and is never shown again. What a source runs is
 * shown in full before saving, and saving is the approval: a command or Keychain item is approved
 * on this Mac, and a cloud refresher's script and hosts are what the cloud runs.
 */
export function SecretDialog(props: Props) {
  const row = untrack(() => props.row);
  const actions = untrack(() => props.actions);
  const editing: SecretSource = row?.source ?? { kind: "paste" };
  const [name, setName] = createSignal(row?.name ?? "");
  const [kind, setKind] = createSignal<Kind>(editing.kind === "sign_in" || editing.kind === "server" ? "paste" : editing.kind);
  const [value, setValue] = createSignal("");
  const [argv, setArgv] = createSignal(editing.kind === "mac_command" ? editing.argv.join("\n") : "");
  const [jsonField, setJsonField] = createSignal(editing.kind === "mac_command" ? editing.jsonField ?? "" : "");
  const [service, setService] = createSignal(editing.kind === "mac_keychain" ? editing.service : "");
  const [account, setAccount] = createSignal(editing.kind === "mac_keychain" ? editing.account : "");
  const [script, setScript] = createSignal(editing.kind === "cloud_refresher" ? editing.script : "");
  const [hosts, setHosts] = createSignal(editing.kind === "cloud_refresher" ? editing.hosts.join(", ") : "");
  const [writes, setWrites] = createSignal(editing.kind === "cloud_refresher" ? editing.writes.join(", ") : "");
  const [days, setDays] = createSignal(row?.everySeconds ? String(row.everySeconds / DAY) : "");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const valueId = createUniqueId();

  const source = (): SecretSource | null => {
    switch (kind()) {
      case "paste":
        return { kind: "paste" };
      case "mac_command": {
        const args = argv().split("\n").map((arg) => arg.trim()).filter(Boolean);
        return args.length > 0 ? { kind: "mac_command", argv: args, jsonField: jsonField().trim() || null } : null;
      }
      case "mac_keychain":
        return service().trim() && account().trim() ? { kind: "mac_keychain", service: service().trim(), account: account().trim() } : null;
      case "cloud_refresher":
        return script().trim() ? { kind: "cloud_refresher", script: script(), hosts: words(hosts()), writes: words(writes()) } : null;
    }
  };
  const everySeconds = () => (days().trim() === "" ? null : Math.round(Number(days()) * DAY));
  const daysError = () => {
    const seconds = everySeconds();
    return seconds !== null && !(seconds >= DAY) ? "At least 1 day, or empty to refresh only by hand." : undefined;
  };
  const nameError = () => (name() === "" || NAME.test(name()) ? undefined : "Capitals, digits and _, such as EXAMPLE_TOKEN.");
  const ready = () => {
    if (props.mode === "value") return value().trim() !== "";
    return NAME.test(name()) && source() !== null && !daysError();
  };
  const text = () => {
    const current = source();
    return current ? sourceText(current) : null;
  };
  const title = () => {
    if (props.mode === "value") return `Set ${row?.name}'s value`;
    return row ? `Edit ${row.name}` : "Add a secret";
  };
  const confirmLabel = () => {
    if (props.mode === "value") return "Save to Forge";
    const current = source();
    return current && runsOnMac(current) ? "Save and approve on this Mac" : "Save";
  };

  async function save() {
    if (!ready() || busy()) return;
    setBusy(true);
    setError(null);
    try {
      if (props.mode === "value") {
        await actions.setSecretValue({ name: row!.name, value: value() });
        props.onClose(`Saved ${row!.name}'s value to Forge.`);
        return;
      }
      await actions.saveSecretSource({ name: name(), source: source()!, everySeconds: everySeconds() });
      if (kind() === "paste" && value().trim() !== "") await actions.setSecretValue({ name: name(), value: value() });
      props.onClose(`Saved ${name()}.`);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : "Prompting Time could not save the secret.");
      setBusy(false);
    }
  }

  return (
    <ConfirmDialog open title={title()} confirmLabel={confirmLabel()} busy={busy()} confirmDisabled={!ready()} onConfirm={() => void save()} onCancel={() => props.onClose(null)}>
      <div class="secret-form">
        <Show when={props.mode === "source"}>
          <Show when={!row}>
            <TextField label="Name" hint="Its Forge name, which setups and refreshers read it by." value={name()} error={nameError()} onInput={(event) => setName(event.currentTarget.value.trim())} />
          </Show>
          <Select label="Its value comes from" options={KINDS} value={kind()} onChange={(event) => setKind(event.currentTarget.value as Kind)} />
          <Switch>
            <Match when={kind() === "mac_command"}>
              <Textarea label="Command, one argument per line" rows={3} value={argv()} onInput={(event) => setArgv(event.currentTarget.value)} />
              <TextField label="JSON field" hint="When it prints JSON: the field holding the value, such as credentials.token." value={jsonField()} onInput={(event) => setJsonField(event.currentTarget.value)} />
            </Match>
            <Match when={kind() === "mac_keychain"}>
              <TextField label="Service" value={service()} onInput={(event) => setService(event.currentTarget.value)} />
              <TextField label="Account" value={account()} onInput={(event) => setAccount(event.currentTarget.value)} />
            </Match>
            <Match when={kind() === "cloud_refresher"}>
              <Textarea label="Script" rows={5} value={script()} onInput={(event) => setScript(event.currentTarget.value)} />
              <p class="plugin-note">It gets its secrets by name and prints {"{\"values\": {\"NAME\": \"…\"}, \"expires_in\": seconds}"}.</p>
              <TextField label="Hosts it reaches" hint="Separated by commas; it reaches nothing else." value={hosts()} onInput={(event) => setHosts(event.currentTarget.value)} />
              <TextField label="Secrets it also writes" hint="Companions such as a refresh token, by name." value={writes()} onInput={(event) => setWrites(event.currentTarget.value)} />
            </Match>
          </Switch>
          <NumberField label="Refresh every" unit="days" min="1" value={days()} error={daysError()} hint="Empty refreshes it only when you ask." onInput={(event) => setDays(event.currentTarget.value)} />
          <Show when={text()}>
            {(shown) => (
              <>
                <p class="plugin-note">{kind() === "cloud_refresher" ? "The cloud runs exactly this:" : "This Mac runs exactly this:"}</p>
                <pre class="secret-source" aria-label="What runs">{shown()}</pre>
              </>
            )}
          </Show>
        </Show>
        <Show when={props.mode === "value" || kind() === "paste"}>
          <div class="pt-field">
            <label class="pt-field-label" for={valueId}>{row && props.mode === "source" ? "New value (optional)" : "Value"}</label>
            <div class="pt-field-control">
              <input id={valueId} class="pt-input" type="password" autocomplete="off" spellcheck={false} value={value()} onInput={(event) => setValue(event.currentTarget.value)} />
            </div>
          </div>
        </Show>
        <Show when={error()}>{(message) => <p class="inline-error" role="alert">{message()}</p>}</Show>
      </div>
    </ConfirmDialog>
  );
}
