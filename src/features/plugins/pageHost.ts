import type { ThemeMode } from "solid-ditto";
import type { PluginActions } from "../../app/store";
import { PLUGIN_ACTION_OUTPUT_LIMIT, type PluginActionResult, type PluginSnapshot } from "../../bridge/types";
import type { ConfirmOutcome } from "../agents/ConfirmActionDialog";
import { describeAgent } from "../agents/status";
import { callArgsRefusal, MAX_CALLS_IN_FLIGHT, MAX_CALLS_QUEUED, PROTOCOL_VERSION, readPageMessage, type ActionFailure, type ActionStage, type HostMessage, type HostUpdate } from "./protocol";

export type PageHostOptions = {
  /** The plugin's latest snapshot: its name, title, declared actions, each with its confirm flag, and the origins its page may open. */
  plugin(): PluginSnapshot;
  actions: PluginActions;
  /** Sends a message to the page's frame. */
  post(message: HostMessage): void;
  /** Previews a confirm action and runs it for real once the user confirms; says how that ended. */
  confirm(action: string, args: readonly string[]): Promise<ConfirmOutcome>;
};

export type PageHost = {
  /** A message from the page's frame; one that does not fit protocol 2 is dropped, a call past MAX_CALLS_IN_FLIGHT waits its turn, and a call past another limit gets an error. */
  receive(data: unknown): void;
  /** Shows this route in the page: now when the page is ready, else once it says it is. */
  open(route: string | null): void;
  /** Files changed in the plugin's state folder; null when more changed than one event lists. */
  filesChanged(files: readonly string[] | null): void;
  /** Shows the page light or dark: now when the page is ready, else once it says it is, and again whenever the page loads again. */
  theme(mode: ThemeMode): void;
  dispose(): void;
};

/**
 * The flags with which Prompting Time previews a confirm action and then runs what the user
 * confirmed. A page never passes them itself, so it cannot run a confirm action unconfirmed. The
 * plugin host refuses them for every caller; this copy of its check refuses before a confirmation
 * opens, which the host's refusal would otherwise leave showing an error.
 */
const CONFIRM_FLAGS = ["--print", "--expect"];

/** A call that failed, with what the page's `error` adds to its message. */
class CallError extends Error {
  constructor(message: string, readonly failure: ActionFailure = {}) {
    super(message);
  }
}

function messageFor(reason: unknown): string {
  return reason instanceof Error ? reason.message : "Prompting Time could not run the action.";
}

/**
 * Prompting Time's side of a page of protocol 2. A call runs only an action the manifest
 * declares, with the page's arguments after the action's own command; an action marked confirm
 * runs only through the confirmation, which previews it with `--print` and runs it with the
 * fingerprint the user confirmed. A start starts only the page's own plugin. The page hears which
 * route the user opened, which files changed, and whether Prompting Time shows light or dark.
 */
export function createPageHost(options: PageHostOptions): PageHost {
  let ready = false;
  let disposed = false;
  let route: string | null = null;
  let mode: ThemeMode | null = null;
  let inFlight = 0;
  /** Counts the page's loads. An answer goes only to the load that asked, since a new load reuses ids. */
  let load = 0;
  /** The calls past MAX_CALLS_IN_FLIGHT that wait to run, oldest first. */
  let queued: { id: number; action: string; args: string[] }[] = [];

  function post(update: HostUpdate) {
    if (!disposed) options.post({ ...update, version: PROTOCOL_VERSION });
  }

  /** Posts an answer to the load that asked for it, and nothing once the page has loaded again. */
  function answer(asked: number, update: HostUpdate) {
    if (asked === load) post(update);
  }

  /**
   * Opens `text` in the user's browser when it is an https URL whose origin the manifest's
   * `page.open_urls` lists exactly; `https://github.com` allows `https://github.com/org/repo/pull/7`
   * and not `https://gist.github.com/…`. Refuses anything else with the reason.
   */
  async function openUrl(text: string): Promise<null> {
    const plugin = options.plugin();
    let url: URL;
    try {
      url = new URL(text);
    } catch {
      throw new Error(`Prompting Time opens only a full https URL, and ${JSON.stringify(text.slice(0, 200))} is not a URL.`);
    }
    if (url.protocol !== "https:") throw new Error(`Prompting Time opens only https URLs, not ${url.protocol} ones.`);
    if (!plugin.openUrls.includes(url.origin)) {
      throw new Error(`${plugin.title}'s manifest does not list ${url.origin} in page.open_urls, so Prompting Time did not open it.`);
    }
    await options.actions.openUrl(url.href);
    return null;
  }

  /**
   * Starts the page's own plugin's start command as the user's Start does, which does nothing while
   * it runs. Answers null once it runs, started here or elsewhere, and refuses with why it did not
   * start, in the words of the plugin's row, such as "Missing gh".
   */
  async function startPlugin(): Promise<null> {
    const plugin = await options.actions.startPlugin({ plugin: options.plugin().name });
    if (plugin.process.kind === "notRunning") throw new Error(`Prompting Time did not start ${plugin.title}: ${describeAgent(plugin, undefined).meta}.`);
    return null;
  }

  async function call(name: string, args: string[]): Promise<unknown> {
    const plugin = options.plugin();
    const action = plugin.actions.find((item) => item.name === name);
    if (!action) throw new Error(`${plugin.title} declares no ${name} action.`);
    let result: PluginActionResult;
    let stage: Exclude<ActionStage, "cancelled"> = "run";
    if (action.confirm) {
      if (args.some((arg) => CONFIRM_FLAGS.some((flag) => arg === flag || arg.startsWith(`${flag}=`)))) {
        throw new Error(`${name} asks to confirm first, so Prompting Time adds ${CONFIRM_FLAGS.join(" and ")} itself.`);
      }
      const outcome = await options.confirm(name, args);
      if (outcome.stage === "cancelled") throw new CallError("Nothing ran: the confirmation was cancelled.", { stage: "cancelled" });
      if ("error" in outcome) throw new CallError(outcome.error, { stage: outcome.stage });
      ({ stage, result } = outcome);
    } else {
      try {
        result = await options.actions.pluginRequest({ plugin: plugin.name, action: name, args, confirmedFingerprint: null });
      } catch (reason) {
        throw new CallError(messageFor(reason), { stage });
      }
    }
    // A preview the confirmation ended on never gives the page a result, even one that exited 0.
    if (result.exitCode !== 0 || stage === "preview") {
      throw new CallError(result.stderr.trim() || result.stdout.trim() || `${name} exited with ${result.exitCode ?? "a signal"}.`, {
        stage,
        exit_code: result.exitCode,
        stderr: result.stderr,
      });
    }
    // Cut-off JSON would reach the page as text it cannot parse, so it gets no part of the output.
    if (result.stdoutTruncated) {
      throw new CallError(`${name}'s output was larger than ${PLUGIN_ACTION_OUTPUT_LIMIT / 1024 / 1024} MiB, the most Prompting Time passes to a page, so none of it was sent.`, {
        stage,
        truncated: true,
      });
    }
    try {
      return JSON.parse(result.stdout);
    } catch {
      return result.stdout;
    }
  }

  /** Runs the call and answers the page; when it ends, the oldest queued call runs in its place. */
  function start(message: { id: number; action: string; args: string[] }) {
    const asked = load;
    inFlight += 1;
    call(message.action, message.args)
      .then(
        (json) => answer(asked, { type: "result", reply_to: message.id, json }),
        (reason) => answer(asked, { type: "error", reply_to: message.id, message: messageFor(reason), ...(reason instanceof CallError ? reason.failure : {}) }),
      )
      .finally(() => {
        inFlight -= 1;
        const next = queued.shift();
        if (next && !disposed) start(next);
      });
  }

  return {
    receive(data) {
      const message = readPageMessage(data);
      if (!message || disposed) return;
      if (message.type === "ready") {
        // A page that loads again starts at its own start, so it hears the open route again. The calls
        // its last load queued never run: nothing waits for them, and their ids are the old load's.
        // The ones still running finish, but their answers go nowhere.
        if (ready) load += 1;
        ready = true;
        queued = [];
        if (mode !== null) post({ type: "theme", mode });
        if (route !== null) post({ type: "open", route });
        return;
      }
      const asked = load;
      if (message.type === "open_url") {
        openUrl(message.url).then(
          (json) => answer(asked, { type: "result", reply_to: message.id, json }),
          (reason) => answer(asked, { type: "error", reply_to: message.id, message: reason instanceof Error ? reason.message : "Prompting Time could not open the URL." }),
        );
        return;
      }
      if (message.type === "open_file") {
        // The command checks the path against the manifest's page.open_files, where it can resolve symlinks.
        options.actions.openPluginFile({ plugin: options.plugin().name, path: message.path }).then(
          () => answer(asked, { type: "result", reply_to: message.id, json: null }),
          (reason) => answer(asked, { type: "error", reply_to: message.id, message: reason instanceof Error ? reason.message : "Prompting Time could not open the file." }),
        );
        return;
      }
      if (message.type === "start") {
        startPlugin().then(
          (json) => answer(asked, { type: "result", reply_to: message.id, json }),
          (reason) => answer(asked, { type: "error", reply_to: message.id, message: reason instanceof Error ? reason.message : "Prompting Time could not start the plugin." }),
        );
        return;
      }
      const refusal = callArgsRefusal(message.args);
      if (refusal) {
        post({ type: "error", reply_to: message.id, message: refusal });
        return;
      }
      if (inFlight < MAX_CALLS_IN_FLIGHT) start(message);
      else if (queued.length < MAX_CALLS_QUEUED) queued.push(message);
      else {
        post({
          type: "error",
          reply_to: message.id,
          message: `Prompting Time runs at most ${MAX_CALLS_IN_FLIGHT} of a page's calls at once and queues at most ${MAX_CALLS_QUEUED} more, and both are full; nothing ran. Call again when one ends.`,
        });
      }
    },
    open(next) {
      route = next;
      if (ready && next !== null) post({ type: "open", route: next });
    },
    filesChanged(files) {
      if (ready) post({ type: "changed", files: files === null ? null : [...files] });
    },
    theme(next) {
      mode = next;
      if (ready) post({ type: "theme", mode: next });
    },
    dispose() {
      // The page is gone, so its queued calls never run, and no answer could reach it.
      disposed = true;
      queued = [];
    },
  };
}
