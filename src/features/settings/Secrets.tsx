import { createSignal, For, onSettled, Show, untrack } from "solid-js";
import { Button, Checkbox, ConfirmDialog, EllipsisIcon, Menu, StatusDot, type MenuItem, type Status } from "solid-ditto";
import type { SecretActions } from "../../app/store";
import type { SecretRow, SecretSource, SecretStatus, SecretsView } from "../../bridge/types";
import { SecretDialog, sourceText } from "./SecretDialog";

type Props = {
  actions: SecretActions;
};

type Note = { text: string; error: boolean };
type Dialog = { mode: "source" | "value"; row: SecretRow | null };

const statusDots: Record<SecretStatus, Status> = { fresh: "idle", due: "running", stale: "attention", failing: "error" };
const statusWords: Record<SecretStatus, string> = { fresh: "Fresh", due: "Due", stale: "Stale", failing: "Failing" };

/** Where the value comes from, in one line: "Mac command example-cli", "Cloud refresher". */
export function sourceLine(source: SecretSource): string {
  switch (source.kind) {
    case "paste": return "Pasted";
    case "sign_in": return `Sign-in to ${source.cli} from Slack`;
    case "mac_command": return `Mac command ${source.argv[0] ?? ""}`;
    case "mac_keychain": return `Mac Keychain ${source.service}`;
    case "cloud_refresher": return "Cloud refresher";
    case "server": return "Set when the cloud was deployed";
  }
}

/** "3 d", "5 h", "12 min", "now": how far `seconds` since 1970 is from `now`, in milliseconds. */
export function span(seconds: string, now: number): string {
  const minutes = Math.round(Math.abs(Number(seconds) * 1000 - now) / 60_000);
  if (minutes < 1) return "now";
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.round(minutes / 60);
  return hours < 48 ? `${hours} h` : `${Math.round(hours / 24)} d`;
}

/** The row's gray line: what uses it, where its value comes from, when it was saved and when it expires. */
export function rowMeta(row: SecretRow, now: number): string {
  const expires = row.expiresAt && (Number(row.expiresAt) * 1000 > now ? `expires in ${span(row.expiresAt, now)}` : `expired ${span(row.expiresAt, now)} ago`);
  return [
    row.usedBy.length > 0 ? `Used by ${row.usedBy.join(", ")}` : null,
    sourceLine(row.source),
    row.savedAt ? `saved ${span(row.savedAt, now)} ago` : "never saved",
    expires,
  ].filter(Boolean).join(" · ");
}

/** The actions a row's ⋯ menu offers: a refresh of a source that runs, a value and an edit of a secret the screen manages, and Delete. */
function menuItems(row: SecretRow): MenuItem[] {
  const managed = row.source.kind !== "sign_in" && row.source.kind !== "server";
  return [
    ...(sourceText(row.source) !== null ? [{ value: "refresh", label: "Refresh now" }] : []),
    ...(managed ? [{ value: "value", label: "Set value…" }, { value: "edit", label: "Edit…" }] : []),
    ...(row.source.kind !== "server" ? [{ value: "delete", label: "Delete…" }] : []),
  ];
}

/**
 * Settings → Cloud → Secrets: every secret the cloud uses, the same on each connected Mac, with
 * what uses it, where its value comes from, when it was saved and expires, and its status; never
 * a value. A command or Keychain item runs on this Mac only once its full text is approved here.
 * Forge's other secrets are listed under "In Forge, not managed", each adopted with one click.
 */
export function Secrets(props: Props) {
  const actions = untrack(() => props.actions);
  const [view, setView] = createSignal<SecretsView | null>(null);
  const [note, setNote] = createSignal<Note | null>(null);
  const [dialog, setDialog] = createSignal<Dialog | null>(null);
  const [approving, setApproving] = createSignal<SecretRow | null>(null);
  const [deleting, setDeleting] = createSignal<SecretRow | null>(null);
  const [fromForge, setFromForge] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  let disposed = false;

  async function load() {
    try {
      const listed = await actions.listSecrets();
      if (!disposed) setView(listed);
    } catch (reason) {
      if (!disposed) setNote({ text: messageFor(reason, "Prompting Time could not list the cloud's secrets."), error: true });
    }
  }

  /** Runs `call`, says `done` once it succeeds, and lists the secrets again. */
  async function act(call: () => Promise<void>, done: string, fallback: string) {
    setBusy(true);
    setNote(null);
    try {
      await call();
      if (!disposed) setNote({ text: done, error: false });
      await load();
    } catch (reason) {
      if (!disposed) setNote({ text: messageFor(reason, fallback), error: true });
    } finally {
      if (!disposed) setBusy(false);
    }
  }

  function choose(row: SecretRow, value: string) {
    if (value === "refresh") void act(() => actions.refreshSecret({ name: row.name }), `Asked for a refresh of ${row.name}.`, "Prompting Time could not ask for a refresh.");
    if (value === "value") setDialog({ mode: "value", row });
    if (value === "edit") setDialog({ mode: "source", row });
    if (value === "delete") {
      setFromForge(false);
      setDeleting(row);
    }
  }

  onSettled(() => {
    void load();
    const stop = actions.onSecretsChange(() => void load());
    return () => {
      disposed = true;
      stop();
    };
  });

  return (
    <section class="plugin-section" aria-labelledby="secrets-heading">
      <h3 id="secrets-heading" class="section-heading">Secrets</h3>
      <p class="plugin-note">The secrets the cloud uses. Forge holds each value; Prompting Time never shows one.</p>
      <div>
        <Button disabled={busy()} onClick={() => setDialog({ mode: "source", row: null })}>Add a secret</Button>
      </div>
      <Show when={note()}>{(current) => <p class={current().error ? "inline-error" : "plugin-note"} role="status">{current().text}</p>}</Show>
      <Show when={view()}>
        {(current) => (
          <>
            <ul class="provider-rows" aria-label="Secrets">
              <For each={current().rows} keyed={(row) => row.name}>
                {(row) => (
                  <li class="provider-row" aria-label={row().name}>
                    <div class="provider-row-head">
                      <span class="provider-row-title"><code>{row().name}</code></span>
                      <span class="plugin-meta"><StatusDot status={statusDots[row().status]} />{statusWords[row().status]}</span>
                      <Show when={row().approvedHere === false}>
                        <Button disabled={busy()} onClick={() => setApproving(row())}>Approve on this Mac</Button>
                      </Show>
                      <Show when={menuItems(row()).length > 0}>
                        <Menu label={`Actions for ${row().name}`} icon={<EllipsisIcon />} items={menuItems(row())} onSelect={(value) => choose(row(), value)} />
                      </Show>
                    </div>
                    <p class="plugin-meta">{rowMeta(row(), Date.now())}</p>
                    <Show when={row().error}>{(error) => <p class="inline-error">{error()}</p>}</Show>
                  </li>
                )}
              </For>
            </ul>
            <Show when={current().unmanaged.length > 0}>
              <h4 class="section-heading">In Forge, not managed</h4>
              <ul class="provider-rows" aria-label="In Forge, not managed">
                <For each={current().unmanaged} keyed={(name) => name}>
                  {(name) => (
                    <li class="provider-row">
                      <div class="provider-row-head">
                        <span class="provider-row-title"><code>{name()}</code></span>
                        <Button
                          aria-label={`Adopt ${name()}`}
                          disabled={busy()}
                          onClick={() => void act(() => actions.saveSecretSource({ name: name(), source: { kind: "paste" }, everySeconds: null }), `${name()} is managed here now.`, "Prompting Time could not adopt it.")}
                        >
                          Adopt
                        </Button>
                      </div>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
          </>
        )}
      </Show>
      <Show when={dialog()}>
        {(current) => (
          <SecretDialog
            actions={actions}
            mode={current().mode}
            row={current().row}
            onClose={(saved) => {
              setDialog(null);
              if (saved) {
                setNote({ text: saved, error: false });
                void load();
              }
            }}
          />
        )}
      </Show>
      <Show when={approving()}>
        {(row) => (
          <ConfirmDialog
            open
            title={`Approve ${row().name} on this Mac`}
            confirmLabel="Approve"
            busy={busy()}
            onCancel={() => setApproving(null)}
            onConfirm={() => {
              const shown = row();
              setApproving(null);
              void act(() => actions.approveSecret({ name: shown.name, source: shown.source }), `This Mac refreshes ${shown.name} when it's due.`, "Prompting Time could not approve it.");
            }}
          >
            <p>This Mac runs exactly this each time {row().name} is due, and sends its output to the cloud:</p>
            <pre class="secret-source" aria-label="What runs">{sourceText(row().source)}</pre>
          </ConfirmDialog>
        )}
      </Show>
      <Show when={deleting()}>
        {(row) => (
          <ConfirmDialog
            open
            title={`Delete ${row().name}`}
            confirmLabel="Delete"
            busy={busy()}
            onCancel={() => setDeleting(null)}
            onConfirm={() => {
              const name = row().name;
              setDeleting(null);
              void act(() => actions.deleteSecret({ name, fromForge: fromForge() }), `Deleted ${name}.`, "Prompting Time could not delete it.");
            }}
          >
            <p>Prompting Time stops managing {row().name}.</p>
            <Checkbox label="Also delete its value from Forge, which tasks then go without" checked={fromForge()} onChange={(event) => setFromForge(event.currentTarget.checked)} />
          </ConfirmDialog>
        )}
      </Show>
    </section>
  );
}

function messageFor(reason: unknown, fallback: string): string {
  if (!(reason instanceof Error)) return fallback;
  const action = (reason as { action?: string | null }).action;
  return action ? `${reason.message} ${action}` : reason.message;
}
