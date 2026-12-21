import { fireEvent, screen, waitFor } from "@testing-library/dom";
import { describe, expect, it, vi } from "vitest";
import type { PluginActionRequest, PluginActionResult } from "../../bridge/types";
import { actionResult, fixturePlugin } from "../../test/plugins";
import { axeViolations, render, settle } from "../../test/render";
import { ConfirmActionDialog } from "./ConfirmActionDialog";

const first = "1".repeat(64);
const second = "2".repeat(64);
const request = (event: string) => JSON.stringify({ event, body: "Pre-approving to unblock", comments: [{ path: "src/lib.rs", line: 12, body: "AI comment (vetted)\n\n**nit:** fixture" }] }, null, 2);
const preview = (fingerprint: string, event = "APPROVE") => actionResult({ stdout: `fingerprint: ${fingerprint}\n`, fingerprint, preview: request(event) });

/** A promise the test settles itself, for a run for real that is still going. */
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

/** A result, a run still going, or a request Prompting Time could not run, made only when asked for. */
type Answer = PluginActionResult | Promise<PluginActionResult> | (() => Promise<PluginActionResult>);

/** Renders the confirmation for the fixture's submit of run-1, answering requests in order. */
function renderConfirmation(...answers: Answer[]) {
  return renderConfirmationFor(["run-1"], ...answers);
}

function renderConfirmationFor(args: string[], ...answers: Answer[]) {
  const pluginRequest = vi.fn<(request: PluginActionRequest, onProgress?: (step: string) => void) => Promise<PluginActionResult>>();
  for (const answer of answers) pluginRequest.mockImplementationOnce(() => (typeof answer === "function" ? answer() : Promise.resolve(answer)));
  const onClose = vi.fn();
  const onRunFailed = vi.fn();
  const onSending = vi.fn();
  const onProgress = vi.fn<(run: string, notice: string | null) => void>();
  const view = render(() => (
    <ConfirmActionDialog
      plugin={fixturePlugin()}
      action="submit"
      args={args}
      actions={{ pluginRequest, savePluginSettings: vi.fn(), openUrl: vi.fn(), openPluginFile: vi.fn(), startPlugin: vi.fn() }}
      onClose={onClose}
      onRunFailed={onRunFailed}
      onSending={onSending}
      onProgress={onProgress}
    />
  ));
  return { pluginRequest, onClose, onRunFailed, onSending, onProgress, unmount: view.unmount };
}

/** Waits for the preview, then confirms. */
async function confirmShown() {
  const confirm = await screen.findByRole("button", { name: "Submit review" });
  await waitFor(() => expect(confirm).toBeEnabled());
  fireEvent.click(confirm);
}

const call = (confirmedFingerprint: string | null, args = ["run-1"]) => ({ plugin: "whooper", action: "submit", args, confirmedFingerprint });

describe("confirming a plugin action", () => {
  it("shows exactly what the preview saved, and Cancel runs nothing for real", async () => {
    const { pluginRequest, onClose } = renderConfirmation(preview(first));
    const dialog = await screen.findByRole("alertdialog", { name: "Submit review" });
    const shown = await screen.findByLabelText("What it will send");
    expect(shown.textContent).toBe(request("APPROVE"));
    expect(dialog).toHaveTextContent("Posts the chosen comments to GitHub as one review.");
    expect(pluginRequest).toHaveBeenCalledExactlyOnceWith(call(null));
    expect(await axeViolations()).toEqual([]);

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledExactlyOnceWith({ stage: "cancelled" }));
    expect(pluginRequest).toHaveBeenCalledTimes(1);
  });

  it("closes as soon as the user confirms, and runs for real in the background with the fingerprint it showed", async () => {
    const posted = actionResult({ stdout: "posted the review: https://example.invalid/review/1\n" });
    const run = deferred<PluginActionResult>();
    const { pluginRequest, onClose, onRunFailed, onSending } = renderConfirmation(preview(first), run.promise);
    await confirmShown();

    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(pluginRequest.mock.calls.map(([sent]) => sent)).toEqual([call(null), call(first)]);
    expect(onSending).toHaveBeenLastCalledWith(true);
    expect(onClose).not.toHaveBeenCalled();

    run.resolve(posted);
    await waitFor(() => expect(onClose).toHaveBeenCalledExactlyOnceWith({ stage: "run", result: posted }));
    expect(onRunFailed).not.toHaveBeenCalled();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  it("sends each step the run for real reports to a notice in place of Sending, outside the closed dialog, then takes it down when it ran", async () => {
    const posted = actionResult({ stdout: "posted the review\n" });
    let report: ((step: string) => void) | undefined;
    let finish: (result: PluginActionResult) => void = () => {};
    const { pluginRequest, onClose, onProgress } = renderConfirmation(preview(first));
    pluginRequest.mockImplementationOnce((_sent, onStep) => {
      report = onStep;
      return new Promise((resolve) => (finish = resolve));
    });
    await confirmShown();

    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(onProgress).toHaveBeenLastCalledWith(expect.any(String), "Whooper · Submit review: Sending…");
    const run = onProgress.mock.lastCall![0];
    report?.("Committing fix 1 of 2");
    expect(onProgress).toHaveBeenLastCalledWith(run, "Whooper · Submit review: Committing fix 1 of 2…");
    report?.("Committing fix 2 of 2.");
    expect(onProgress).toHaveBeenLastCalledWith(run, "Whooper · Submit review: Committing fix 2 of 2…");
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    finish(posted);
    await waitFor(() => expect(onClose).toHaveBeenCalledExactlyOnceWith({ stage: "run", result: posted }));
    expect(onProgress).toHaveBeenLastCalledWith(run, null);
    // A step that arrives after the run ended shows nothing.
    const calls = onProgress.mock.calls.length;
    report?.("Cleaning up");
    expect(onProgress).toHaveBeenCalledTimes(calls);
    expect(new Set(onProgress.mock.calls.map(([key]) => key))).toEqual(new Set([run]));
  });

  it("shows the new request and asks again when it changed after the preview (exit 13)", async () => {
    const changed = actionResult({ exitCode: 13, stderr: "whooper-submit: nothing posted: the drafts changed" });
    const posted = actionResult({ stdout: "posted the review\n" });
    const run = deferred<PluginActionResult>();
    const { pluginRequest, onClose, onRunFailed, onSending, onProgress } = renderConfirmation(preview(first), run.promise, preview(second, "COMMENT"), posted);
    await confirmShown();
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());

    run.resolve(changed);
    await waitFor(() => expect(screen.getByLabelText("What it will send").textContent).toBe(request("COMMENT")));
    expect(screen.getByText(/changed after you saw it/)).toBeInTheDocument();
    expect(onSending).toHaveBeenLastCalledWith(false);
    // The run's notice comes down as the dialog opens again.
    expect(onProgress).toHaveBeenLastCalledWith(expect.any(String), null);
    expect(onClose).not.toHaveBeenCalled();
    expect(onRunFailed).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Submit review" }));

    await waitFor(() => expect(onClose).toHaveBeenCalledExactlyOnceWith({ stage: "run", result: posted }));
    expect(pluginRequest.mock.calls.map(([sent]) => sent)).toEqual([call(null), call(first), call(null), call(second)]);
  });

  it("counts a cancel after the request changed as a cancel", async () => {
    const changed = actionResult({ exitCode: 13, stderr: "whooper-submit: nothing posted: the drafts changed" });
    const { onClose } = renderConfirmation(preview(first), changed, preview(second, "COMMENT"));
    await confirmShown();
    await waitFor(() => expect(screen.getByLabelText("What it will send").textContent).toBe(request("COMMENT")));
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledExactlyOnceWith({ stage: "cancelled" }));
  });

  it("closes with the run's refusal and names the plugin, the action, and its error line in a notice", async () => {
    const refused = actionResult({ exitCode: 11, stderr: "posting to GitHub\nwhooper-submit: nothing posted: the run was deleted\n" });
    const { onClose, onRunFailed } = renderConfirmation(preview(first), refused);
    await confirmShown();
    await waitFor(() => expect(onClose).toHaveBeenCalledExactlyOnceWith({ stage: "run", result: refused }));
    expect(onRunFailed).toHaveBeenCalledExactlyOnceWith("Whooper · Submit review failed: whooper-submit: nothing posted: the run was deleted");
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  it("names the exit code in the notice when the failed run printed nothing", async () => {
    const refused = actionResult({ exitCode: 1 });
    const { onRunFailed } = renderConfirmation(preview(first), refused);
    await confirmShown();
    await waitFor(() => expect(onRunFailed).toHaveBeenCalledExactlyOnceWith("Whooper · Submit review failed: exit code 1"));
  });

  it("closes with the reason in a notice when Prompting Time could not run the confirmed request", async () => {
    const { onClose, onRunFailed } = renderConfirmation(preview(first), () => Promise.reject(new Error("Whooper is not installed.")));
    await confirmShown();
    await waitFor(() => expect(onClose).toHaveBeenCalledExactlyOnceWith({ stage: "run", error: "Whooper is not installed." }));
    expect(onRunFailed).toHaveBeenCalledExactlyOnceWith("Whooper · Submit review failed: Whooper is not installed.");
  });

  it("still names a failure once the confirmation's host is gone", async () => {
    const run = deferred<PluginActionResult>();
    const { onClose, onRunFailed, unmount } = renderConfirmation(preview(first), run.promise);
    await confirmShown();
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    unmount();
    run.resolve(actionResult({ exitCode: 13, stderr: "whooper-submit: nothing posted: the drafts changed" }));
    await waitFor(() => expect(onRunFailed).toHaveBeenCalledExactlyOnceWith("Whooper · Submit review failed: whooper-submit: nothing posted: the drafts changed"));
    expect(onClose).not.toHaveBeenCalled();
  });

  it("refuses to confirm the same action again while its last run is still going", async () => {
    const run = deferred<PluginActionResult>();
    renderConfirmation(preview(first), run.promise);
    await confirmShown();
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());

    const again = renderConfirmation(preview(second));
    expect(await screen.findByRole("alert")).toHaveTextContent("Nothing ran: Whooper · Submit review is still running from your last confirmation. Try again once it finishes.");
    expect(screen.getByRole("button", { name: "Submit review" })).toBeDisabled();
    expect(again.pluginRequest).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(again.onClose).toHaveBeenCalledExactlyOnceWith({ stage: "preview", error: "Nothing ran: Whooper · Submit review is still running from your last confirmation. Try again once it finishes." }));

    run.resolve(actionResult());
    await settle();
    const later = renderConfirmation(preview(second));
    await waitFor(() => expect(later.pluginRequest).toHaveBeenCalledExactlyOnceWith(call(null)));
  });

  it("confirms the same action for another request while the first still runs, each with its own progress", async () => {
    const run = deferred<PluginActionResult>();
    const first_ = renderConfirmation(preview(first), run.promise);
    await confirmShown();
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());

    const other = deferred<PluginActionResult>();
    const again = renderConfirmationFor(["run-2"], preview(second), other.promise);
    await confirmShown();
    await waitFor(() => expect(again.pluginRequest).toHaveBeenLastCalledWith(call(second, ["run-2"]), expect.any(Function)));
    const [firstRun] = first_.onProgress.mock.calls.at(-1)!;
    const [otherRun] = again.onProgress.mock.calls.at(-1)!;
    expect(otherRun).not.toBe(firstRun);

    other.resolve(actionResult());
    await waitFor(() => expect(again.onProgress).toHaveBeenLastCalledWith(otherRun, null));
    expect(first_.onProgress).not.toHaveBeenCalledWith(firstRun, null);
    run.resolve(actionResult());
    await waitFor(() => expect(first_.onProgress).toHaveBeenLastCalledWith(firstRun, null));
  });

  it("closes with the reason when Prompting Time could not run the preview", async () => {
    const pluginRequest = vi.fn<(request: PluginActionRequest) => Promise<PluginActionResult>>().mockRejectedValue(new Error("Whooper is not installed."));
    const onClose = vi.fn();
    render(() => <ConfirmActionDialog plugin={fixturePlugin()} action="submit" args={["run-1"]} actions={{ pluginRequest, savePluginSettings: vi.fn(), openUrl: vi.fn(), openPluginFile: vi.fn(), startPlugin: vi.fn() }} onClose={onClose} onRunFailed={vi.fn()} onProgress={vi.fn()} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Whooper is not installed.");
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledExactlyOnceWith({ stage: "preview", error: "Whooper is not installed." }));
  });

  it.each([10, 11, 12, 1])("names exit %i and shows the plugin's own words, with no way to send", async (exitCode) => {
    const refused = actionResult({ exitCode, stderr: "whooper-submit: nothing posted: fixture reason" });
    const { pluginRequest, onClose } = renderConfirmation(refused);
    expect(await screen.findByRole("alert")).toHaveTextContent(`Submit review stopped with exit code ${exitCode}. Whooper said:`);
    expect(screen.getByLabelText("What Whooper said")).toHaveTextContent("fixture reason");
    expect(screen.getByRole("button", { name: "Submit review" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledExactlyOnceWith({ stage: "preview", result: refused }));
    expect(pluginRequest).toHaveBeenCalledTimes(1);
  });
});
