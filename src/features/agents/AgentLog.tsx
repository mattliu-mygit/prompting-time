import { createMemo, createSignal, onSettled, Show, untrack } from "solid-js";
import { CopyButton, TextField } from "solid-ditto";
import type { PluginFilesChange } from "../../app/store";
import type { PluginLog, PluginSnapshot } from "../../bridge/types";
import { messageOf } from "./actions";

/**
 * While the plugin keeps changing its files, its log is read again at most this often: a review
 * writes its transcript several times a second, and each read is a command.
 */
const REREAD_INTERVAL_MS = 2000;

type Props = {
  plugin: PluginSnapshot;
  readLog(name: string): Promise<PluginLog>;
  onPluginFilesChange(listener: (change: PluginFilesChange) => void): () => void;
};

/**
 * The end of what the agent's start command printed since Prompting Time last started it, with a
 * search that keeps only matching lines and a copy of the lines shown. It reads the log when it
 * opens and again as the plugin's files change, which they do while it works.
 */
export function AgentLog(props: Props) {
  const name = untrack(() => props.plugin.name);
  const [log, setLog] = createSignal<PluginLog | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [query, setQuery] = createSignal("");
  let reading = false;
  let again = false;
  let disposed = false;
  let box: HTMLPreElement | undefined;

  // Memos: the count, Copy log, and the box each read the shown lines, and a working plugin's log is
  // read again as often as every two seconds, so it is split and searched once per read or keystroke.
  const lines = createMemo(() => (log()?.text ? log()!.text.split("\n") : []));
  const shown = createMemo(() => matching(lines(), query()));
  // What screen readers hear: the count as the user changes the search, while it holds words, and
  // not as each read changes it, which a working plugin's log does as often as every two seconds;
  // a read empties it, so it doesn't keep a count the screen no longer shows, but not before it has
  // stood ANNOUNCE_MS: a screen reader speaks a status when it is free, and one emptied sooner can go
  // unsaid. A read inside that time empties it when the time is up.
  const [announced, setAnnounced] = createSignal("");
  let announcedAt = 0;
  let quieting: ReturnType<typeof setTimeout> | undefined;

  function search(text: string) {
    clearTimeout(quieting);
    quieting = undefined;
    setQuery(text);
    setAnnounced(text.trim() ? lineCount(matching(lines(), text).length) : "");
    announcedAt = Date.now();
  }

  /** Empties the status for a read, now or once it has stood ANNOUNCE_MS. */
  function quiet() {
    const left = ANNOUNCE_MS - (Date.now() - announcedAt);
    if (left <= 0) setAnnounced("");
    else quieting ??= setTimeout(() => {
      quieting = undefined;
      setAnnounced("");
    }, left);
  }

  async function read() {
    if (reading) {
      again = true;
      return;
    }
    reading = true;
    do {
      again = false;
      try {
        const next = await props.readLog(name);
        if (disposed) return;
        const atEnd = !box || box.scrollTop + box.clientHeight >= box.scrollHeight - 4;
        setLog(next);
        // The count the status said is out of date; an empty status says nothing.
        quiet();
        setError(null);
        // Follow new lines while the reader is at the end, as a terminal does.
        if (atEnd) queueMicrotask(() => box && (box.scrollTop = box.scrollHeight));
      } catch (reason) {
        if (!disposed) setError(messageOf(reason));
      }
      if (again && !disposed) await new Promise((resolve) => setTimeout(resolve, REREAD_INTERVAL_MS));
    } while (again && !disposed);
    reading = false;
  }

  onSettled(() => {
    void read();
    const stop = props.onPluginFilesChange((change) => {
      if (change.plugin === name) void read();
    });
    return () => {
      disposed = true;
      clearTimeout(quieting);
      stop();
    };
  });

  return (
    <div class="agent-panel agent-log">
      <div class="agent-log-bar">
        <TextField label="Search the log" value={query()} onInput={(event) => search(event.currentTarget.value)} />
        <span class="agent-muted">{lineCount(shown().length)}</span>
        <span class="visually-hidden" role="status">{announced()}</span>
        <CopyButton content={shown().join("\n")} label="Copy log" />
      </div>
      <Show when={error()}>{(text) => <p role="alert" class="inline-error plugin-refusal">{text()}</p>}</Show>
      <Show when={props.plugin.process.kind === "runningElsewhere"}>
        <p class="plugin-note">A copy started elsewhere runs {props.plugin.title}, so its output goes where it was started; this is what Prompting Time's last copy printed.</p>
      </Show>
      <Show when={log()} fallback={<Show when={!error()}><p role="status" class="plugin-note">Reading the log…</p></Show>}>
        {(current) => (
          <>
            <Show when={current().truncated}><p class="plugin-note">The end of {current().path}.</p></Show>
            <Show when={lines().length > 0} fallback={<p class="work-empty">{props.plugin.title} has printed nothing since Prompting Time started it.</p>}>
              <pre ref={(element: HTMLPreElement) => { box = element; }} class="plugin-log agent-log-text" tabindex="0" aria-label={`${props.plugin.title}'s log`}>{shown().join("\n")}</pre>
            </Show>
          </>
        )}
      </Show>
    </div>
  );
}

/** How long the status keeps a count before a read may empty it. */
const ANNOUNCE_MS = 3_000;

/** The lines of `lines` that hold the search's words, ignoring case; all of them for no words. */
function matching(lines: string[], query: string): string[] {
  const words = query.trim().toLowerCase();
  return words ? lines.filter((line) => line.toLowerCase().includes(words)) : lines;
}

function lineCount(count: number): string {
  return count === 1 ? "1 line" : `${count} lines`;
}
