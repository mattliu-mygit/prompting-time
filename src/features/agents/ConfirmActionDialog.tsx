import { createMemo, createSignal, onSettled, Show, untrack } from "solid-js";
import { ConfirmDialog } from "solid-ditto";
import type { PluginActionResult, PluginSnapshot } from "../../bridge/types";
import type { PluginActions } from "../../app/store";

type Props = {
  plugin: PluginSnapshot;
  /** The name of an action the manifest marks `confirm: true`, such as a submit that posts a review. */
  action: string;
  /** The arguments after the action's own, such as a review's run ID. */
  args: readonly string[];
  actions: PluginActions;
  /**
   * How the confirmation ended. After a confirm it hears the run for real once that ends, which may
   * be long after the dialog closed; it never hears it once the dialog's host is gone.
   */
  onClose(outcome: ConfirmOutcome): void;
  /**
   * A run for real failed, in words for a notice that name the plugin, the action, and its error
   * line. It hears this even once the dialog's host is gone, since the run went on without it.
   */
  onRunFailed(notice: string): void;
  /**
   * The run for real's latest step, in words for a notice that name the plugin and the action, such
   * as "Whooper · Submit review: Committing fix 2 of 4…", or "…: Sending…" before its first step;
   * null once the run ended, so its notice comes down. `run` tells the plugin's actions apart, so a
   * host takes down only this run's notice. It hears this even once the dialog's host is gone.
   */
  onProgress(run: string, notice: string | null): void;
  /** Whether the dialog is hidden while the confirmed request runs in the background. */
  onSending?(sending: boolean): void;
};

/**
 * How a confirmation ended: cancelled by the user before anything ran for real; or at the step
 * that ended it, the preview or the run for real, with what the plugin returned (exit 0 at "run"
 * when it ran) or the reason Prompting Time could not run it.
 */
export type ConfirmOutcome =
  | { stage: "cancelled" }
  | { stage: "preview" | "run"; result: PluginActionResult }
  | { stage: "preview" | "run"; error: string };

type Step =
  | { kind: "previewing"; note: string | null }
  | { kind: "ready"; fingerprint: string; preview: string; note: string | null }
  | { kind: "sending" }
  | { kind: "stopped"; message: string; detail: string; outcome: ConfirmOutcome };

/** The exit code of a run for real whose request changed after the preview showed it. */
const CHANGED = 13;

/**
 * The confirmed requests still running, by plugin, action name, and arguments. The dialog closes as
 * the user confirms, so nothing modal stops a second confirmation of the same request from another
 * host, such as the row menu, or the page opened again; this refuses it instead. The same action
 * with other arguments, such as a submit of another review, runs beside it.
 */
const sending = new Set<string>();

/**
 * The confirmation every action marked `confirm` waits for. It runs the action's preview, which
 * changes nothing outside this Mac, shows exactly what the action will send, and runs it for real
 * only when the user confirms, with the fingerprint of the request shown. The dialog closes as the
 * user confirms and the run goes on in the background. A request that changed since (exit 13) is
 * shown again for a new confirmation; a preview's refusal shows the exit code and the plugin's own
 * words. While the run goes on, its steps go to `onProgress` for a notice, and its failure to
 * `onRunFailed`.
 */
export function ConfirmActionDialog(props: Props) {
  const plugin = untrack(() => props.plugin);
  const name = untrack(() => props.action);
  const action = plugin.actions.find((item) => item.name === name);
  const title = action?.title ?? name;
  const [step, setStep] = createSignal<Step>({ kind: "previewing", note: null });
  const key = [plugin.name, name, ...untrack(() => props.args)].join("\0");
  const named = `${plugin.title} · ${title}`;
  let active = true;

  /** Whether the run for real is going, so a step that arrives after it ended shows nothing. */
  let running = false;

  function request(confirmedFingerprint: string | null) {
    const sent = { plugin: plugin.name, action: name, args: [...untrack(() => props.args)], confirmedFingerprint };
    // Only the run for real shows its steps; the preview's take no time worth showing.
    if (confirmedFingerprint === null) return props.actions.pluginRequest(sent);
    // The dialog closed as the user confirmed, so each step goes to a notice, even once its host is gone.
    return props.actions.pluginRequest(sent, (text) => {
      if (running) props.onProgress(key, `${named}: ${text.replace(/[.…]+$/, "")}…`);
    });
  }

  function stop(stage: "preview", result: PluginActionResult) {
    setStep({
      kind: "stopped",
      message: `${title} stopped ${result.exitCode === null ? "on a signal" : `with exit code ${result.exitCode}`}. ${plugin.title} said:`,
      detail: result.stderr.trim() || result.stdout.trim(),
      outcome: { stage, result },
    });
  }

  function fail(stage: "preview", reason: unknown) {
    const message = messageFor(reason);
    if (active) setStep({ kind: "stopped", message, detail: "", outcome: { stage, error: message } });
  }

  async function preview(note: string | null) {
    setStep({ kind: "previewing", note });
    try {
      const result = await request(null);
      if (!active) return;
      if (result.exitCode === 0 && result.fingerprint && result.preview !== null) {
        setStep({ kind: "ready", fingerprint: result.fingerprint, preview: result.preview, note });
      } else {
        stop("preview", result);
      }
    } catch (reason) {
      fail("preview", reason);
    }
  }

  /**
   * Runs exactly the request the user saw, by its fingerprint, with the dialog closed while it runs.
   * A request that changed since (exit 13) opens the dialog again on the new one; a failure ends the
   * confirmation with the plugin's result and a notice, since no dialog is left to show it in.
   */
  async function confirm() {
    const current = step();
    if (current.kind !== "ready" || sending.has(key)) return;
    sending.add(key);
    setStep({ kind: "sending" });
    props.onSending?.(true);
    running = true;
    props.onProgress(key, `${named}: Sending…`);
    let outcome: { stage: "run"; result: PluginActionResult } | { stage: "run"; error: string };
    try {
      outcome = { stage: "run", result: await request(current.fingerprint) };
    } catch (reason) {
      outcome = { stage: "run", error: messageFor(reason) };
    } finally {
      sending.delete(key);
      running = false;
      props.onProgress(key, null);
    }
    const changed = "result" in outcome && outcome.result.exitCode === CHANGED;
    if (active && changed) {
      props.onSending?.(false);
      void preview("Nothing was sent: what it would send changed after you saw it. This is the new request; confirm again to send it.");
      return;
    }
    if ("error" in outcome) props.onRunFailed(`${named} failed: ${outcome.error}`);
    else if (outcome.result.exitCode !== 0) props.onRunFailed(`${named} failed: ${errorLine(outcome.result)}`);
    if (active) {
      active = false;
      props.onClose(outcome);
    }
  }

  onSettled(() => {
    if (sending.has(key)) {
      const message = `Nothing ran: ${named} is still running from your last confirmation. Try again once it finishes.`;
      setStep({ kind: "stopped", message, detail: "", outcome: { stage: "preview", error: message } });
    } else {
      void preview(null);
    }
    return () => {
      active = false;
    };
  });

  const shown = createMemo(() => {
    const now = step();
    return now.kind === "ready" ? now : null;
  });
  const stopped = createMemo(() => {
    const now = step();
    return now.kind === "stopped" ? now : null;
  });
  const note = () => {
    const now = step();
    return now.kind === "previewing" || now.kind === "ready" ? now.note : null;
  };
  return (
    // While the confirmed request runs, there is no dialog: it closed as the user confirmed.
    <Show when={step().kind !== "sending"}>
      <ConfirmDialog
        open
        title={title}
        cancelLabel={stopped() ? "Close" : "Cancel"}
        confirmLabel={title}
        confirmDisabled={step().kind === "previewing" || stopped() !== null}
        onConfirm={() => void confirm()}
        onCancel={() => {
          active = false;
          props.onClose(stopped()?.outcome ?? { stage: "cancelled" });
        }}
      >
        <Show when={action?.description}>{(description) => <p>{description()}</p>}</Show>
        <Show when={note()}>{(text) => <p role="status" class="plugin-confirm-note">{text()}</p>}</Show>
        <Show when={step().kind === "previewing"}>
          <p role="status">{plugin.title} is preparing what it will send. Nothing is sent until you confirm.</p>
        </Show>
        <Show when={shown()}>
          {(ready) => (
            <>
              <p>{plugin.title} will send exactly this:</p>
              <pre class="plugin-preview" tabindex="0" aria-label="What it will send">{ready().preview}</pre>
              <p class="plugin-note">If it changes before it is sent, nothing is sent and you see the new version.</p>
            </>
          )}
        </Show>
        <Show when={stopped()}>
          {(refused) => (
            <>
              <p role="alert">{refused().message}</p>
              <Show when={refused().detail}>
                <pre class="plugin-preview plugin-preview-text" tabindex="0" aria-label={`What ${plugin.title} said`}>{refused().detail}</pre>
              </Show>
            </>
          )}
        </Show>
      </ConfirmDialog>
    </Show>
  );
}

/** The line of a failed run's output a notice shows: the last of its stderr, else of its stdout, else its exit. */
function errorLine(result: PluginActionResult): string {
  for (const text of [result.stderr, result.stdout]) {
    const line = text.split("\n").map((item) => item.trim()).filter(Boolean).at(-1);
    if (line) return line;
  }
  return result.exitCode === null ? "stopped on a signal" : `exit code ${result.exitCode}`;
}

function messageFor(reason: unknown): string {
  return reason instanceof Error ? reason.message : "Prompting Time could not run the action.";
}
