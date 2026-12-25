import { createSignal, For, onSettled, Show, untrack } from "solid-js";
import { Button, ChatIcon, ChevronDownIcon, ChevronRightIcon, FolderIcon, FolderOpenIcon, Select, TextField } from "solid-ditto";
import type { CloudStatus, CreateConversationRequest, Instance } from "../bridge/types";
import type { Routed } from "../bridge/api";
import { ROUTING_PROFILES } from "../features/timeline/Composer";
import { readComposerChoice } from "./preferences";

type Props = {
  /** Whether a cloud instance is set up ("off" when not); only then can a chat run there. */
  cloud: CloudStatus;
  /** The instance the app is in, where a new chat runs unless the user picks the other. */
  instance: Instance;
  /** The folders of recent chats, most recent first, each once. */
  recentFolders: readonly string[];
  pickProjectDirectory(): Promise<string | null>;
  inspectProject(path: string): Promise<{ isGit: boolean }>;
  onCancel(): void;
  onCreate(request: Routed<CreateConversationRequest>): Promise<void>;
  onCreated(): void;
};

/** Where the agent works: a recent folder, one picked in the native picker, a repo on GitHub (in the cloud), or no folder. */
type Place = { folder: string } | { repository: string; branch: string } | "another" | "none";

const folderName = (path: string) => path.replace(/\/+$/, "").split("/").pop() || "New chat";

/**
 * New chat asks where the agent should work: one of the recent chats' folders, another folder from
 * the native picker, or no folder, for questions that need no code. A chosen folder is checked,
 * and the chat is created with the folder's name as its title. Advanced, folded, picks the current
 * Git checkout instead of an isolated worktree, or the routing profile, which starts on the last Auto
 * profile chosen in a composer. One pick, check, or create runs at
 * a time, and closing the dialog drops results that arrive later. While a cloud instance is set up,
 * "Where it runs" picks this Mac or the cloud, starting from the left bar's "Run tasks in the cloud"; a
 * cloud chat works on a repo, `owner/name` at a branch or its default branch, or without one.
 */
export function NewConversationDialog(props: Props) {
  const [error, setError] = createSignal<string | null>(null);
  const [executionMode, setExecutionMode] = createSignal<"isolated" | "direct">("isolated");
  // The last Auto profile chosen in a composer, or Best fit.
  const last = readComposerChoice();
  const [routingProfile, setRoutingProfile] = createSignal<CreateConversationRequest["routingProfile"]>(last?.kind === "auto" ? last.profile : "bestFit");
  const [advanced, setAdvanced] = createSignal(false);
  const [instance, setInstance] = createSignal<Instance>(untrack(() => props.cloud) !== "off" ? untrack(() => props.instance) : "local");
  const [busy, setBusy] = createSignal(false);
  const [repository, setRepository] = createSignal("");
  const [branch, setBranch] = createSignal("");
  let pending = false;
  let active = true;
  let places: HTMLUListElement | undefined;
  // The first place is the most recent folder, or Another folder… when there is none, or the repo in the cloud.
  const focusFirstPlace = () => places?.querySelector<HTMLElement>("input, button")?.focus();

  onSettled(() => {
    focusFirstPlace();
    return () => {
      active = false;
    };
  });

  function cancel() {
    if (!pending) props.onCancel();
  }

  async function create(place: Place) {
    if (pending) return;
    pending = true;
    const options = { executionMode: executionMode(), routingProfile: routingProfile() };
    setBusy(true);
    setError(null);
    try {
      let title = "New chat";
      let workspace: CreateConversationRequest["workspace"] = { kind: "projectless" };
      if (typeof place === "object" && "repository" in place) {
        const repository = place.repository.trim();
        title = repository.split("/").pop() || title;
        workspace = { kind: "remote", repository, gitRef: place.branch.trim() || null };
      } else if (place !== "none") {
        const path = place === "another" ? await props.pickProjectDirectory() : place.folder;
        if (!active || path === null) return;
        const { isGit } = await props.inspectProject(path);
        if (!active) return;
        title = folderName(path);
        workspace = { kind: isGit ? options.executionMode : "direct", path };
      }
      await props.onCreate({ instance: instance(), title, objective: "", constraints: [], workspace, routingProfile: options.routingProfile });
      if (active) props.onCreated();
    } catch (reason) {
      if (active) setError(reason instanceof Error ? reason.message : "Prompting Time could not create the chat.");
    } finally {
      pending = false;
      if (active) {
        setBusy(false);
        queueMicrotask(focusFirstPlace);
      }
    }
  }

  return (
    <div class="dialog-backdrop">
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="new-conversation-title"
        aria-describedby="new-conversation-question"
        class="lifecycle-dialog new-chat"
        aria-busy={busy() ? "true" : "false"}
        onKeyDown={(event) => trapDialogKeys(event, cancel, pending)}
      >
        <h2 id="new-conversation-title">New chat</h2>
        <p id="new-conversation-question">Where should the agent work?</p>
        <Show when={error()}><p role="alert" class="inline-error">{error()}</p></Show>
        <Show when={props.cloud !== "off"}>
          <Select
            label="Where it runs"
            hint={instance() === "cloud" ? "A cloud chat works on a repo on GitHub, or without one." : undefined}
            value={instance()}
            disabled={busy()}
            options={[{ value: "local", label: "Mac" }, { value: "cloud", label: "Cloud" }]}
            onChange={(event) => setInstance(event.currentTarget.value as Instance)}
          />
        </Show>
        <ul ref={places} class="new-chat-places">
          <Show when={instance() === "cloud"}>
            <li>
              <form
                class="new-chat-repo"
                onSubmit={(event) => {
                  event.preventDefault();
                  void create({ repository: repository(), branch: branch() });
                }}
              >
                <TextField
                  label="Repo"
                  placeholder="owner/name"
                  value={repository()}
                  spellcheck={false}
                  autocomplete="off"
                  disabled={busy()}
                  onInput={(event) => setRepository(event.currentTarget.value)}
                />
                <TextField
                  label="Branch"
                  placeholder="The repo's default branch"
                  value={branch()}
                  spellcheck={false}
                  autocomplete="off"
                  disabled={busy()}
                  onInput={(event) => setBranch(event.currentTarget.value)}
                />
                <Button type="submit" variant="primary" disabled={busy() || !repository().trim()}>Start on this repo</Button>
              </form>
            </li>
          </Show>
          <For each={instance() === "cloud" ? [] : props.recentFolders}>
            {(folder) => (
              <li>
                <button type="button" class="new-chat-place" disabled={busy()} onClick={() => void create({ folder })}>
                  <FolderIcon />
                  <span class="new-chat-place-name">{folderName(folder)}</span>
                  <span class="new-chat-place-detail new-chat-place-path">{folder}</span>
                </button>
              </li>
            )}
          </For>
          <Show when={instance() === "local"}>
            <li>
              <button type="button" class="new-chat-place" disabled={busy()} onClick={() => void create("another")}>
                <FolderOpenIcon />
                <span class="new-chat-place-name">Another folder…</span>
              </button>
            </li>
          </Show>
          <li>
            <button type="button" class="new-chat-place" disabled={busy()} onClick={() => void create("none")}>
              <ChatIcon />
              <span class="new-chat-place-name">No folder</span>
              <span class="new-chat-place-detail">· for questions that don't need code</span>
            </button>
          </li>
        </ul>
        <button
          type="button"
          class="new-chat-advanced"
          aria-expanded={advanced() ? "true" : "false"}
          aria-controls="new-conversation-advanced"
          disabled={busy()}
          onClick={() => setAdvanced((open) => !open)}
        >
          {advanced() ? <ChevronDownIcon /> : <ChevronRightIcon />}
          Advanced
        </button>
        <Show when={advanced()}>
          <div id="new-conversation-advanced" class="conversation-options">
            <Select
              label="In a Git folder, work in"
              hint="An isolated worktree starts from the last commit, without your uncommitted edits. A folder without Git is always used as it is."
              value={executionMode()}
              disabled={busy()}
              options={[{ value: "isolated", label: "An isolated worktree" }, { value: "direct", label: "The current checkout" }]}
              onChange={(event) => setExecutionMode(event.currentTarget.value as "isolated" | "direct")}
            />
            <Select
              label="Routing profile"
              value={routingProfile()}
              disabled={busy()}
              hint={ROUTING_PROFILES.find((profile) => profile.value === routingProfile())?.description}
              options={ROUTING_PROFILES.map(({ value, label }) => ({ value, label }))}
              onChange={(event) => setRoutingProfile(event.currentTarget.value as CreateConversationRequest["routingProfile"])}
            />
          </div>
        </Show>
        <div class="dialog-actions">
          <Button disabled={busy()} onClick={cancel}>Cancel</Button>
        </div>
      </div>
    </div>
  );
}

/** Keeps Tab inside the dialog and lets Escape cancel, except while work runs. */
function trapDialogKeys(event: KeyboardEvent, onCancel: () => void, busy: boolean) {
  if (event.key === "Escape" && !busy) {
    event.preventDefault();
    onCancel();
    return;
  }
  if (event.key !== "Tab") return;
  const controls = [...(event.currentTarget as HTMLElement).querySelectorAll<HTMLElement>("button:not(:disabled), select:not(:disabled), input:not(:disabled), textarea:not(:disabled)")];
  const first = controls[0];
  const last = controls.at(-1);
  if (!first || !last) {
    event.preventDefault();
    return;
  }
  if (event.shiftKey && document.activeElement === first) {
    event.preventDefault();
    last.focus();
  } else if (!event.shiftKey && document.activeElement === last) {
    event.preventDefault();
    first.focus();
  }
}
