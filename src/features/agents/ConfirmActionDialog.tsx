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
  /** How the confirmation ended. */
  onClose(outcome: ConfirmOutcome): void;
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
  | { kind: "ready" | "running"; fingerprint: string; preview: string; note: string | null }
  | { kind: "stopped"; message: string; detail: string; outcome: ConfirmOutcome };

/** The exit code of a run for real whose request changed after the preview showed it. */
const CHANGED = 13;

/**
 * The confirmation every action marked `confirm` waits for. It runs the action's preview, which
 * changes nothing outside this Mac, shows exactly what the action will send, and runs it for real
 * only when the user confirms, with the fingerprint of the request shown. A request that changed
 * since (exit 13) is shown again for a new confirmation; any other refusal shows the exit code and
 * the plugin's own words.
 */
export function ConfirmActionDialog(props: Props) {
  const plugin = untrack(() => props.plugin);
  const name = untrack(() => props.action);
  const action = plugin.actions.find((item) => item.name === name);
  const title = action?.title ?? name;
  const [step, setStep] = createSignal<Step>({ kind: "previewing", note: null });
  /** The last step the run for real reported, such as "Committing fix 2 of 4"; null before one arrives. */
  const [progress, setProgress] = createSignal<string | null>(null);
  let active = true;

  function request(confirmedFingerprint: string | null) {
    const sent = { plugin: plugin.name, action: name, args: [...untrack(() => props.args)], confirmedFingerprint };
    // Only the run for real shows its steps; the preview's take no time worth showing.
    if (confirmedFingerprint === null) return props.actions.pluginRequest(sent);
    return props.actions.pluginRequest(sent, (text) => {
      if (active) setProgress(text);
    });
  }

  function stop(stage: "preview" | "run", result: PluginActionResult) {
    setStep({
      kind: "stopped",
      message: `${title} stopped ${result.exitCode === null ? "on a signal" : `with exit code ${result.exitCode}`}. ${plugin.title} said:`,
      detail: result.stderr.trim() || result.stdout.trim(),
      outcome: { stage, result },
    });
  }

  function fail(stage: "preview" | "run", reason: unknown) {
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

  async function confirm() {
    const current = step();
    if (current.kind !== "ready") return;
    setProgress(null);
    setStep({ ...current, kind: "running" });
    let result: PluginActionResult;
    try {
      result = await request(current.fingerprint);
    } catch (reason) {
      fail("run", reason);
      return;
    }
    if (!active) return;
    if (result.exitCode === 0) props.onClose({ stage: "run", result });
    else if (result.exitCode === CHANGED) void preview("Nothing was sent: what it would send changed after you saw it. This is the new request; confirm again to send it.");
    else stop("run", result);
  }

  onSettled(() => {
    void preview(null);
    return () => {
      active = false;
    };
  });

  const shown = createMemo(() => {
    const now = step();
    return now.kind === "ready" || now.kind === "running" ? now : null;
  });
  const stopped = createMemo(() => {
    const now = step();
    return now.kind === "stopped" ? now : null;
  });
  const note = () => {
    const now = step();
    return now.kind === "stopped" ? null : now.note;
  };
  return (
    <ConfirmDialog
      open
      title={title}
      cancelLabel={stopped() ? "Close" : "Cancel"}
      confirmLabel={title}
      busy={step().kind === "running"}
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
            <Show when={ready().kind === "running"}><p role="status">{`${progress()?.replace(/[.…]+$/, "") ?? "Sending"}…`}</p></Show>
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
  );
}

function messageFor(reason: unknown): string {
  return reason instanceof Error ? reason.message : "Prompting Time could not run the action.";
}
