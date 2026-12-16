import { createEffect, createSignal, createUniqueId, For, Show } from "solid-js";
import { ChevronDownIcon, ChevronRightIcon } from "solid-ditto";
import type { ArchivedConversation } from "../../bridge/types";
import type { AppStore } from "../../app/store";

type Props = {
  /** Changes when a chat is archived, so the list reads again. */
  version: number;
  load: AppStore["listArchivedConversations"];
  /** Restores the chat; a refusal is thrown and shows under the list. */
  onRestore(chat: ArchivedConversation): Promise<void>;
};

const folderName = (path: string) => path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;

/**
 * "Archived · N" at the bottom of All work, folded until clicked, shown while any chat is archived.
 * It opens the archived chats, most recently archived first, each with its folder, whether its
 * worktree was removed, and Restore, which puts it back in the list.
 */
export function ArchivedChats(props: Props) {
  const listId = createUniqueId();
  const [items, setItems] = createSignal<readonly ArchivedConversation[]>([]);
  const [nextCursor, setNextCursor] = createSignal<string | null>(null);
  const [open, setOpen] = createSignal(false);
  // The chat being restored, or "more" while the next page loads.
  const [busy, setBusy] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  // A read started before the latest one finishes after it is out of date, so it is dropped.
  let reads = 0;

  async function read(cursor: string | null) {
    const read = ++reads;
    try {
      const page = await props.load(cursor);
      if (read !== reads) return;
      setItems((current) => (cursor === null ? page.items : [...current, ...page.items]));
      setNextCursor(page.nextCursor);
      setError(null);
    } catch (reason) {
      if (read === reads) setError(reason instanceof Error ? reason.message : "Prompting Time could not list the archived chats.");
    }
  }

  createEffect(() => props.version, () => {
    void read(null);
  });

  async function loadMore() {
    setBusy("more");
    await read(nextCursor());
    setBusy(null);
  }

  async function restore(chat: ArchivedConversation) {
    setBusy(chat.id);
    setError(null);
    try {
      await props.onRestore(chat);
      setItems((current) => current.filter(({ id }) => id !== chat.id));
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : `Prompting Time could not restore ${chat.title}.`);
    } finally {
      setBusy(null);
    }
  }

  const meta = (chat: ArchivedConversation) => {
    const folder = chat.projectRoot ? folderName(chat.projectRoot) : "no folder";
    if (chat.worktreeRemoved) return `${folder} · worktree removed`;
    return chat.worktreeKeptReason ? `${folder} · worktree kept: ${chat.worktreeKeptReason}` : folder;
  };

  return (
    <Show when={items().length > 0 || error()}>
      <section class="sidebar-archived" aria-label="Archived chats">
        <Show when={items().length > 0}>
          <button type="button" class="work-fold-toggle" aria-expanded={open() ? "true" : "false"} aria-controls={listId} onClick={() => setOpen((value) => !value)}>
            {open() ? <ChevronDownIcon /> : <ChevronRightIcon />}
            Archived · {items().length}{nextCursor() ? "+" : ""}
          </button>
        </Show>
        <Show when={open() && items().length > 0}>
          <ul id={listId} class="work-fold-list" aria-label="Archived">
            <For each={items()} keyed={(chat) => chat.id}>
              {(chat) => (
                <li class="work-fold-row">
                  <span class="work-fold-text">
                    <span class="work-fold-title" title={chat().title}>{chat().title}</span>
                    <span class="work-fold-meta">{meta(chat())}</span>
                  </span>
                  <button type="button" class="pt-button" aria-label={`Restore ${chat().title}`} disabled={busy() !== null} onClick={() => void restore(chat())}>
                    {busy() === chat().id ? "Restoring…" : "Restore"}
                  </button>
                </li>
              )}
            </For>
          </ul>
          <Show when={nextCursor()}>
            <button type="button" class="pt-button" disabled={busy() !== null} onClick={() => void loadMore()}>Load more archived chats</button>
          </Show>
        </Show>
        <Show when={error()}>{(text) => <p class="work-empty" role="alert">{text()}</p>}</Show>
      </section>
    </Show>
  );
}
