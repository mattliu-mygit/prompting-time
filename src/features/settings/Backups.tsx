import { createSignal, For, onSettled, Show, untrack } from "solid-js";
import { Button, Checkbox, formatLocalTime, Select } from "solid-ditto";
import type { BackupActions } from "../../app/store";
import type { BackupContents, BackupSummary, CloudStatus, CopyState, OnChanged, RestoreOutcome } from "../../bridge/types";

type Props = {
  actions: BackupActions;
  cloud: CloudStatus;
};

type Note = { text: string; error: boolean };

/** When a backup was made, as "Dec 20, 2026, 6:50 PM". */
export function backupDate(millis: string): string {
  return formatLocalTime(Number(millis));
}

/** Where a restored chat came from: "Restored from cloud, Dec 20, 2026". */
export function restoredLabel(millis: string): string {
  return `Restored from cloud, ${new Date(Number(millis)).toLocaleDateString(undefined, { dateStyle: "medium" })}`;
}

const copyText: Record<CopyState, string | null> = {
  none: null,
  same: "Already on this Mac",
  changed: "Changed since it was restored here",
};

/**
 * Settings' Backups: "Sync with cloud" downloads the cloud's finished tasks as a dated backup on
 * this Mac, in either mode; a backup opens to its tasks, and the ticked ones restore as new tasks
 * here. A task already here is skipped; one that changed gets a second copy or replaces the copy
 * here, as chosen. The cloud keeps its tasks.
 */
export function Backups(props: Props) {
  const actions = untrack(() => props.actions);
  const [backups, setBackups] = createSignal<readonly BackupSummary[] | null>(null);
  const [syncing, setSyncing] = createSignal(false);
  const [note, setNote] = createSignal<Note | null>(null);
  const [opened, setOpened] = createSignal<BackupContents | null>(null);
  const [ticked, setTicked] = createSignal<readonly string[]>([]);
  const [onChanged, setOnChanged] = createSignal<OnChanged>("keepBoth");
  const [restoring, setRestoring] = createSignal(false);
  const [restoreNote, setRestoreNote] = createSignal<Note | null>(null);
  let disposed = false;

  async function list() {
    try {
      const listed = await actions.listBackups();
      if (!disposed) setBackups(listed);
    } catch (reason) {
      if (!disposed) setNote({ text: messageFor(reason, "Prompting Time could not list its backups."), error: true });
    }
  }

  async function sync() {
    setSyncing(true);
    setNote(null);
    try {
      const made = await actions.syncWithCloud();
      if (disposed) return;
      setNote({
        text: made ? `Downloaded a backup of ${tasks(made.taskCount)}.` : "No cloud task finished since the last sync.",
        error: false,
      });
      await list();
    } catch (reason) {
      if (!disposed) setNote({ text: messageFor(reason, "Prompting Time could not sync with the cloud."), error: true });
    } finally {
      if (!disposed) setSyncing(false);
    }
  }

  async function open(backupId: string) {
    setRestoreNote(null);
    try {
      const contents = await actions.loadBackup({ backupId });
      if (disposed) return;
      setOpened(contents);
      setTicked([]);
    } catch (reason) {
      if (!disposed) setRestoreNote({ text: messageFor(reason, "Prompting Time could not open the backup."), error: true });
    }
  }

  async function restore() {
    const backup = opened();
    if (!backup || ticked().length === 0) return;
    setRestoring(true);
    setRestoreNote(null);
    try {
      const outcome = await actions.restoreBackup({ backupId: backup.id, conversationIds: [...ticked()], onChanged: onChanged() });
      if (disposed) return;
      await open(backup.id);
      setRestoreNote({ text: outcomeText(outcome), error: false });
    } catch (reason) {
      if (!disposed) setRestoreNote({ text: messageFor(reason, "Prompting Time could not restore these tasks."), error: true });
    } finally {
      if (!disposed) setRestoring(false);
    }
  }

  const toggle = (id: string, on: boolean) => setTicked((current) => (on ? [...current, id] : current.filter((item) => item !== id)));
  const changedTicked = () => opened()?.tasks.some((task) => task.copy === "changed" && ticked().includes(task.conversationId)) ?? false;

  onSettled(() => {
    void list();
    return () => {
      disposed = true;
    };
  });

  return (
    <section class="plugin-section" aria-labelledby="backups-heading">
      <h2 id="backups-heading" class="section-heading">Backups</h2>
      {/* Backups come from the cloud: without one, nothing here can run, though backups made before stay listed. */}
      <Show
        when={props.cloud !== "off"}
        fallback={<p class="plugin-note">Available once a cloud instance is set up.</p>}
      >
        <p class="plugin-note">Sync with cloud downloads the cloud's finished tasks as a dated backup on this Mac. Restoring a task makes a copy on this Mac; the cloud keeps its own.</p>
        <div>
          <Button disabled={syncing()} onClick={() => void sync()}>{syncing() ? "Syncing…" : "Sync with cloud"}</Button>
        </div>
      </Show>
      <Show when={note()}>{(current) => <p class={current().error ? "inline-error" : "plugin-note"} role="status">{current().text}</p>}</Show>
      <Show when={backups()}>
        {(listed) => (
          <Show when={listed().length > 0} fallback={<Show when={props.cloud !== "off"}><p class="plugin-note">No backups on this Mac yet.</p></Show>}>
            <ul class="provider-rows" aria-label="Backups">
              <For each={listed()} keyed={(backup) => backup.id}>
                {(backup) => (
                  <li class="provider-row">
                    <div class="provider-row-head">
                      <span class="provider-row-title">{backupDate(backup().createdAt)}</span>
                      <span class="plugin-meta">{tasks(backup().taskCount)}</span>
                      <Button aria-label={`Open the backup of ${backupDate(backup().createdAt)}`} onClick={() => void open(backup().id)}>Open</Button>
                    </div>
                  </li>
                )}
              </For>
            </ul>
          </Show>
        )}
      </Show>
      <Show when={opened()}>
        {(backup) => (
          <form
            class="backup-tasks"
            aria-label={`Backup of ${backupDate(backup().createdAt)}`}
            onSubmit={(event) => {
              event.preventDefault();
              void restore();
            }}
          >
            <fieldset class="settings-group">
              <legend>{`Backup of ${backupDate(backup().createdAt)}`}</legend>
              <For each={backup().tasks} keyed={(task) => task.conversationId}>
                {(task) => (
                  <div>
                    <Checkbox
                      label={task().title}
                      checked={ticked().includes(task().conversationId)}
                      disabled={restoring()}
                      onChange={(event) => toggle(task().conversationId, event.currentTarget.checked)}
                    />
                    <Show when={copyText[task().copy]}>{(text) => <p class="plugin-note">{text()}</p>}</Show>
                  </div>
                )}
              </For>
            </fieldset>
            <Show when={changedTicked()}>
              <Select
                label="A ticked task changed since it was restored"
                options={[
                  { value: "keepBoth", label: "Keep both copies" },
                  { value: "replace", label: "Replace the copy here (it's archived)" },
                ]}
                value={onChanged()}
                disabled={restoring()}
                onChange={(event) => setOnChanged(event.currentTarget.value as OnChanged)}
              />
            </Show>
            <Show when={restoreNote()}>{(current) => <p class={current().error ? "inline-error" : "plugin-note"} role="status">{current().text}</p>}</Show>
            <div>
              <Button type="submit" disabled={ticked().length === 0 || restoring()}>{restoring() ? "Restoring…" : "Restore"}</Button>
              <Button
                disabled={restoring()}
                onClick={() => {
                  setOpened(null);
                  setRestoreNote(null);
                }}
              >
                Close
              </Button>
            </div>
          </form>
        )}
      </Show>
      <Show when={!opened() && restoreNote()}>{(current) => <p class="inline-error" role="status">{current().text}</p>}</Show>
    </section>
  );
}

function tasks(count: number): string {
  return count === 1 ? "1 task" : `${count} tasks`;
}

/** "Restored 2 tasks. Skipped 1, already on this Mac." */
function outcomeText(outcome: RestoreOutcome): string {
  const count = (result: string) => outcome.tasks.filter((task) => task.result === result).length;
  const parts = [
    count("restored") > 0 ? `Restored ${tasks(count("restored"))}.` : null,
    count("replaced") > 0 ? `Replaced ${tasks(count("replaced"))}; the earlier copies are archived.` : null,
    count("skipped") > 0 ? `Skipped ${count("skipped")}, already on this Mac.` : null,
  ];
  return parts.filter((part) => part !== null).join(" ");
}

function messageFor(reason: unknown, fallback: string): string {
  if (!(reason instanceof Error)) return fallback;
  const action = (reason as { action?: string | null }).action;
  return action ? `${reason.message} ${action}` : reason.message;
}
