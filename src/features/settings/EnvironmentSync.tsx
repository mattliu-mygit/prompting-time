import { createSignal, For, Show, untrack } from "solid-js";
import { Button } from "solid-ditto";
import type { EnvironmentActions } from "../../app/store";
import type { CloudStatus, EnvironmentFileCopy, EnvironmentImages, EnvironmentMacSecret, EnvironmentSyncReport, EnvironmentSyncResult } from "../../bridge/types";

type Props = {
  actions: EnvironmentActions;
  cloud: CloudStatus;
};

type Note = { text: string; error: boolean };

/**
 * Settings' "Sync environment files": sends this Mac's eevee environment files to the cloud
 * instance, which writes each where its eevee reads it, and the images config.json names for the
 * files the cloud proposes. The report says which synced, which were unchanged, and which were
 * refused and why, naming the setup secrets to save as Forge secrets first; such a file syncs
 * without them once Matt chooses so, or, with "Manage it here", naming them, once each is a cloud
 * secret this Mac makes. A file that differs from the cloud's waits: this Mac's copy
 * replaces it once Matt confirms what changes.
 */
export function EnvironmentSync(props: Props) {
  const actions = untrack(() => props.actions);
  const [busy, setBusy] = createSignal(false);
  const [report, setReport] = createSignal<EnvironmentSyncReport | null>(null);
  const [note, setNote] = createSignal<Note | null>(null);
  const differing = () => report()?.files.filter((file) => file.outcome.kind === "differs") ?? [];

  async function run(call: () => Promise<EnvironmentSyncReport>, merge: boolean) {
    setBusy(true);
    setNote(null);
    try {
      const next = await call();
      const before = report();
      setReport(merge && before ? { ...next, files: before.files.map((file) => next.files.find((item) => item.repository === file.repository) ?? file) } : next);
    } catch (reason) {
      setNote({ text: messageFor(reason, "Prompting Time could not sync the environment files."), error: true });
    } finally {
      setBusy(false);
    }
  }

  function replace() {
    const files = differing().flatMap((file): EnvironmentFileCopy[] =>
      file.outcome.kind === "differs" ? [{ repository: file.repository, text: file.outcome.text, replaces: file.outcome.replaces, without: file.outcome.without ?? [] }] : [],
    );
    void run(() => actions.replaceEnvironmentFiles(files), true);
  }

  function syncWithout(file: EnvironmentSyncResult) {
    const outcome = file.outcome;
    if (outcome.kind !== "refused" || !outcome.text) return;
    const copy = { repository: file.repository, text: outcome.text, without: (outcome.without ?? []).map((secret) => secret.name) };
    void run(() => actions.replaceEnvironmentFiles([copy]), true);
  }

  function manageHere(file: EnvironmentSyncResult) {
    const outcome = file.outcome;
    if (outcome.kind !== "refused" || !outcome.text) return;
    const copy = { repository: file.repository, text: outcome.text, without: [] };
    void run(() => actions.manageEnvironmentSecrets(copy, (outcome.without ?? []).map((secret) => secret.name)), true);
  }

  function keep() {
    const kept = differing().length;
    setReport((current) => current && { ...current, files: current.files.filter((file) => file.outcome.kind !== "differs") });
    setNote({ text: `Kept the cloud's ${files(kept)}.`, error: false });
  }

  return (
    <div class="provider-row">
      <p class="plugin-note">Sync environment files sends this Mac's eevee environment files to the cloud, where its tasks on those repos start from them.</p>
      <div>
        <Button disabled={props.cloud === "off" || busy()} onClick={() => void run(() => actions.syncEnvironmentFiles(), false)}>{busy() ? "Syncing…" : "Sync environment files"}</Button>
      </div>
      <Show when={report()}>
        {(current) => (
          <>
            <p class="plugin-note" role="status">{summary(current())}</p>
            <ul class="provider-rows" aria-label="Environment files">
              <For each={current().files} keyed={(file) => file.repository}>
                {(file) => <FileRow file={file()} busy={busy()} onSyncWithout={() => syncWithout(file())} onManageHere={() => manageHere(file())} />}
              </For>
            </ul>
            <Show when={differing().length > 0}>
              <p class="plugin-note">{`This Mac's copy replaces the cloud's ${differing().length === 1 ? "file that differs" : "files that differ"}, with the changes above.`}</p>
              <div>
                <Button variant="primary" disabled={busy()} onClick={replace}>{`Replace ${files(differing().length)}`}</Button>
                <Button disabled={busy()} onClick={keep}>Keep the cloud's</Button>
              </div>
            </Show>
            <p class="plugin-note">{imagesText(current().images)}</p>
          </>
        )}
      </Show>
      <Show when={note()}>{(current) => <p class={current().error ? "inline-error" : "plugin-note"} role="status">{current().text}</p>}</Show>
    </div>
  );
}

function FileRow(props: { file: EnvironmentSyncResult; busy: boolean; onSyncWithout: () => void; onManageHere: () => void }) {
  const outcome = () => props.file.outcome;
  const without = () => { const current = outcome(); return current.kind === "differs" ? [] : current.without ?? []; };
  const refused = () => { const current = outcome(); return current.kind === "refused" ? current : null; };
  const differs = () => { const current = outcome(); return current.kind === "differs" ? current : null; };
  const replaced = () => { const current = outcome(); return current.kind === "synced" && current.replaced; };
  return (
    <li class="provider-row" aria-label={props.file.repository}>
      <div class="provider-row-head">
        <span class="provider-row-title">{props.file.repository}</span>
        <span class="plugin-meta">{replaced() ? "Replaced the cloud's" : outcomeText[outcome().kind]}</span>
      </div>
      <Show when={refused()}>
        {(current) => (
          <>
            <p class="inline-error">{`Refused: ${current().reason}`}</p>
            <Show when={current().forgeSecrets.length > 0}>
              <p class="plugin-note">{`Save as Forge secrets: ${current().forgeSecrets.join(", ")}.`}</p>
            </Show>
            <Show when={current().text && without().length > 0}>
              <p class="plugin-note">{`Or sync it without them: ${goesWithout(without())}`}</p>
              <MacSecretFixes secrets={without()} />
              <p class="plugin-note">Or manage them here: each becomes a cloud secret this Mac makes from the file's own command or Keychain item, approved on this Mac, and the cloud's copy names it.</p>
              <div>
                <Button disabled={props.busy} onClick={() => props.onSyncWithout()}>Sync without these secrets</Button>
                <Button disabled={props.busy} onClick={() => props.onManageHere()}>Manage it here</Button>
              </div>
            </Show>
          </>
        )}
      </Show>
      <Show when={outcome().kind !== "refused" && without().length > 0}>
        <p class="plugin-note">{`The cloud's copy goes without them: ${goesWithout(without())}`}</p>
        <MacSecretFixes secrets={without()} />
      </Show>
      <Show when={differs()}>
        {(current) => (
          <ul class="stop-reviews" aria-label={`What changes in ${props.file.repository}`}>
            <For each={current().changes} keyed={(change) => change.key}>
              {(change) => <li><code>{change().key}</code>{`: ${change().before ?? "none"} → ${change().after ?? "none"}`}</li>}
            </For>
          </ul>
        )}
      </Show>
    </li>
  );
}

/** How to mend each secret's source on this Mac, as the file says. */
function MacSecretFixes(props: { secrets: EnvironmentMacSecret[] }) {
  const fixed = () => props.secrets.filter((secret) => secret.fix);
  return (
    <Show when={fixed().length > 0}>
      <ul class="stop-reviews">
        <For each={fixed()} keyed={(secret) => secret.name}>
          {(secret) => <li><code>{secret().name}</code>{`: ${secret().fix}`}</li>}
        </For>
      </ul>
    </Show>
  );
}

/** "the cloud's setup runs without NPM_TOKEN, so whatever in it needs it is skipped or fails." */
export function goesWithout(secrets: EnvironmentMacSecret[]): string {
  const names = secrets.map((secret) => secret.name).join(", ");
  return `the cloud's setup runs without ${names}, so whatever in it needs ${secrets.length === 1 ? "it" : "them"} is skipped or fails.`;
}

const outcomeText: Record<EnvironmentSyncResult["outcome"]["kind"], string> = {
  synced: "Synced",
  unchanged: "Unchanged",
  refused: "Refused",
  differs: "Differs from the cloud's",
};

function files(count: number): string {
  return count === 1 ? "1 file" : `${count} files`;
}

/** "Synced 2 files. 1 unchanged. 1 refused. 1 differs from the cloud's." */
export function summary(report: EnvironmentSyncReport): string {
  if (report.files.length === 0) return "This Mac has no environment files.";
  const count = (kind: string) => report.files.filter((file) => file.outcome.kind === kind).length;
  const parts = [
    count("synced") > 0 ? `Synced ${files(count("synced"))}.` : null,
    count("unchanged") > 0 ? `${count("unchanged")} unchanged.` : null,
    count("refused") > 0 ? `${count("refused")} refused.` : null,
    count("differs") > 0 ? `${count("differs")} ${count("differs") === 1 ? "differs" : "differ"} from the cloud's.` : null,
  ];
  return parts.filter((part) => part !== null).join(" ");
}

/** Which image the cloud's proposed environment files start from, which must hold the agent CLIs. */
export function imagesText(images: EnvironmentImages): string {
  const owners = Object.entries(images.imagesByOwner).map(([owner, image]) => ` ${owner}'s repos: ${image}.`);
  return `Files the cloud proposes start from ${images.defaultImage ?? "the cloud instance's own image"}.${owners.join("")} Each image must contain claude, codex and git.`;
}

function messageFor(reason: unknown, fallback: string): string {
  if (!(reason instanceof Error)) return fallback;
  const action = (reason as { action?: string | null }).action;
  return action ? `${reason.message} ${action}` : reason.message;
}
