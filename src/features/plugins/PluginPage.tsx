import { createEffect, createSignal, onSettled, Show, untrack } from "solid-js";
import { Button, type ThemeMode } from "solid-ditto";
import type { PluginActions, PluginFilesChange } from "../../app/store";
import type { PluginSnapshot } from "../../bridge/types";
import { ConfirmActionDialog, type ConfirmOutcome } from "../agents/ConfirmActionDialog";
import { createPageHost } from "./pageHost";

type Props = {
  plugin: PluginSnapshot;
  /**
   * The route the user opened, from an item's or blocker's row, Command-J, or the plugin's name
   * (`/`), or the next item Prompting Time opened when the last one left Needs you. Each new object
   * sends `open` again, so opening the same row twice shows it again after the page moved on.
   */
  target: { route: string } | null;
  /** Whether the page shows; a hidden one stays loaded (`PluginPages`). */
  shown: boolean;
  /** Whether Prompting Time shows light or dark; the page hears it in a `theme` message. */
  theme: ThemeMode;
  actions: PluginActions;
  onPluginFilesChange(listener: (change: PluginFilesChange) => void): () => void;
  /** Shows a notice when a confirmed action fails after its confirmation closed, even once this page is gone. */
  onNotice(text: string): void;
  /** Shows a confirmed action's latest step in a notice while it runs, and takes it down when it ends, as `ConfirmActionDialog`'s `onProgress`. */
  onProgress(run: string, text: string | null): void;
  /** Open Logs, offered when the page didn't start. */
  onOpenLogs(): void;
};

/** How long a page may take to say it is ready once its frame loaded, and at all, before it reads as not started. */
const READY_AFTER_LOAD_MS = 3000;
const READY_AT_ALL_MS = 15_000;
/** How long a page may load before the cover over it says so, so a quick one doesn't flash the words. */
const LOADING_WORDS_MS = 500;
/**
 * How long a ready that came before any load counts for the next load. Chrome can hear a new
 * document's ready just before its frame's load, so that load must not cover the page again; but a
 * page that says ready twice leaves a ready no document's load is coming for, which events alone
 * can't tell from an early one. An early ready precedes its own load closely, its page's files
 * coming from this Mac, so a load later than this is another document's, and the ready is stale.
 */
const EARLY_READY_MS = 5000;

type Confirmation = { action: string; args: readonly string[]; resolve(outcome: ConfirmOutcome): void };

/**
 * A plugin's page of page protocol 2, in a frame sandboxed to scripts only: the page gets an
 * origin of its own ("null"), so it cannot reach this window, Tauri, or its own files' origin, and
 * talks to Prompting Time only through postMessage. The page runs its plugin's declared actions
 * through the page host; an action the manifest marks confirm opens the confirmation first. The
 * caller makes one per plugin and keeps it while the user opens the plugin's rows, and while it
 * hides, so the page shows again as it was.
 */
export function PluginPage(props: Props) {
  const name = untrack(() => props.plugin.name);
  let frame: HTMLIFrameElement | undefined;
  const [confirmation, setConfirmation] = createSignal<Confirmation | null>(null);
  // Until the page says it is ready, a cover in the app's own background hides its frame, so a page
  // drawn before it hears the theme doesn't flash, and the scheme's bare "No such plugin page file."
  // never shows; it says the page loads once that takes a moment, and that it didn't start after
  // READY_AFTER_LOAD_MS from its frame's load, or READY_AT_ALL_MS in all.
  const [start, setStart] = createSignal<"loading" | "slow" | "stalled" | "ready">("loading");
  // One timer of each kind, so a frame that loads again replaces its timer rather than adding one.
  const timers = new Map<"slow" | "atAll" | "afterLoad", ReturnType<typeof setTimeout>>();
  const clearTimers = () => {
    timers.forEach(clearTimeout);
    timers.clear();
  };
  const wait = (kind: "slow" | "atAll" | "afterLoad", ms: number, next: "slow" | "stalled") => {
    clearTimeout(timers.get(kind));
    timers.set(kind, setTimeout(() => {
      if (untrack(start) !== "ready") setStart(next);
    }, ms));
  };
  // Each document in the frame fires the frame's load and says ready once, in either order: Chrome
  // hears ready first, WebKit the load. A load with no ready waiting for it is a document that
  // hasn't said ready yet, which is how a page that reloads itself shows: the sandboxed frame's own
  // unload can't be heard here, so the cover comes back from the new document's load. Only the
  // first ready between two loads counts: a document that says ready again would otherwise leave
  // a ready waiting for the next document's load, which then would never be covered. A second ready
  // after its document's load can't be told from the next document's early one, so a ready waits
  // for a load only EARLY_READY_MS, the timer here, and a later load covers the page as any other.
  let readyAwaitsLoad: ReturnType<typeof setTimeout> | undefined;
  const forgetReady = () => {
    clearTimeout(readyAwaitsLoad);
    readyAwaitsLoad = undefined;
  };
  let loadAwaitsReady = false;
  let readySinceLoad = false;
  const loading = () => {
    clearTimers();
    setStart("loading");
    wait("slow", LOADING_WORDS_MS, "slow");
  };
  wait("slow", LOADING_WORDS_MS, "slow");
  wait("atAll", READY_AT_ALL_MS, "stalled");
  function frameLoaded() {
    readySinceLoad = false;
    if (readyAwaitsLoad !== undefined) {
      forgetReady();
      return;
    }
    loadAwaitsReady = true;
    if (untrack(start) === "ready") loading();
    wait("afterLoad", READY_AFTER_LOAD_MS, "stalled");
  }
  function pageReady() {
    if (readySinceLoad) return;
    readySinceLoad = true;
    if (loadAwaitsReady) loadAwaitsReady = false;
    else {
      // Once stale, the ready no longer stands for this load's document either, so the next
      // document's early ready counts.
      readyAwaitsLoad = setTimeout(() => {
        readyAwaitsLoad = undefined;
        readySinceLoad = false;
      }, EARLY_READY_MS);
    }
    clearTimers();
    setStart("ready");
  }
  function reload() {
    forgetReady();
    loadAwaitsReady = false;
    readySinceLoad = false;
    loading();
    wait("atAll", READY_AT_ALL_MS, "stalled");
    // Setting the address again loads the frame's page anew.
    if (frame) frame.src = untrack(() => props.plugin.pageUrl);
  }
  const host = createPageHost({
    // The host reads the latest plugin each time the page calls; each read is a snapshot.
    plugin: () => untrack(() => props.plugin),
    actions: props.actions,
    // The sandboxed page's origin is opaque, so no origin names it; the message goes to this frame's window only.
    post: (message) => frame?.contentWindow?.postMessage(message, "*"),
    onReady: pageReady,
    confirm: (action, args) => new Promise((resolve, reject) => {
      if (untrack(confirmation)) {
        // The confirmation holds its place until its run for real ends, though it closed as the user confirmed.
        reject(new Error("Another action is waiting for your confirmation or still running."));
        return;
      }
      setConfirmation({ action, args, resolve });
    }),
  });

  onSettled(() => {
    const onMessage = (event: MessageEvent) => {
      if (frame?.contentWindow && event.source === frame.contentWindow) host.receive(event.data);
    };
    window.addEventListener("message", onMessage);
    const stopListening = props.onPluginFilesChange((change) => {
      if (change.plugin === name) host.filesChanged(change.files);
    });
    return () => {
      clearTimers();
      forgetReady();
      window.removeEventListener("message", onMessage);
      stopListening();
      host.dispose();
      untrack(confirmation)?.resolve({ stage: "cancelled" });
    };
  });

  createEffect(() => props.target, (target) => host.open(target?.route ?? null));
  createEffect(() => props.theme, (mode) => host.theme(mode));
  createEffect(() => props.shown, (shown) => host.show(shown));

  return (
    <>
      {/* Hidden, not removed: taking a frame out of the document unloads its page. */}
      <div class="plugin-page" hidden={!props.shown}>
        <iframe
          ref={(element: HTMLIFrameElement) => {
            frame = element;
          }}
          class="plugin-frame"
          // aria-label, not title: a title shows as the browser's tooltip over the page on hover.
          aria-label={`${props.plugin.title}'s page`}
          // allow-forms only lets a form's submit event fire, which pages' Enter and Send rely on: the
          // page's CSP (form-action 'none', src-tauri/src/plugin_pages.rs) still blocks any submission.
          sandbox="allow-scripts allow-forms"
          src={props.plugin.pageUrl}
          onLoad={frameLoaded}
        />
        <Show when={start() !== "ready"}>
          <div class="plugin-page-status" role="status">
            <Show when={start() === "slow"}>
              <p>Loading the page…</p>
            </Show>
            <Show when={start() === "stalled"}>
              <p>The page didn't start: it never said it was ready, so its page file may be missing or its script failed. Its Logs may say why.</p>
              {/* The focus, which opening the page put in its frame, moves to Reload page, over the frame. */}
              <div
                class="plugin-page-status-actions"
                ref={(element: HTMLDivElement) => queueMicrotask(() => {
                  if (frame && document.activeElement === frame) element.querySelector("button")?.focus();
                })}
              >
                <Button onClick={reload}>Reload page</Button>
                <Button onClick={() => props.onOpenLogs()}>Open Logs</Button>
              </div>
            </Show>
          </div>
        </Show>
      </div>
      {/* Outside the hidden part, so a confirmation the page asked for stays on screen. */}
      <Show when={confirmation()} keyed>
        {(current: Confirmation) => (
          <ConfirmActionDialog
            plugin={props.plugin}
            action={current.action}
            args={current.args}
            actions={props.actions}
            onRunFailed={(text) => props.onNotice(text)}
            onProgress={(run, text) => props.onProgress(run, text)}
            onClose={(outcome) => {
              setConfirmation(null);
              current.resolve(outcome);
            }}
          />
        )}
      </Show>
    </>
  );
}
