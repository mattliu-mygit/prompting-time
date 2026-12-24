import { createEffect, createSignal, onSettled, Show, untrack } from "solid-js";
import type { ThemeMode } from "solid-ditto";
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
};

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
  const host = createPageHost({
    // The host reads the latest plugin each time the page calls; each read is a snapshot.
    plugin: () => untrack(() => props.plugin),
    actions: props.actions,
    // The sandboxed page's origin is opaque, so no origin names it; the message goes to this frame's window only.
    post: (message) => frame?.contentWindow?.postMessage(message, "*"),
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
        />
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
