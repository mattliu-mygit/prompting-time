/**
 * The messages between a plugin's page and Prompting Time: page protocol version 2, the only one
 * Prompting Time speaks, which a manifest names as `page.protocol: 2`. The page runs its plugin's
 * declared actions itself, so Prompting Time knows no plugin's requests. Every message is a JSON
 * object with `version: 2`, `type`, and only the fields its type lists; Prompting Time drops a
 * message from the page that does not fit, and runs nothing for it.
 *
 * Page to host: `ready`, once the page listens; `open_url`, which opens `url` in the user's browser
 * when it is https and its origin is one of the manifest's `page.open_urls`, and answers with
 * `result` (json null) or `error`, with the message's `id` as `reply_to`; `open_file`, which opens
 * the image or PDF at the absolute `path` in the Mac's default app for it, such as Preview, when it
 * lies in a folder of the plugin's state folder that the manifest's `page.open_files` names, and
 * answers as `open_url` does; `start`, which starts the page's own plugin's start command as the
 * user's Start does, unless it runs, and answers with `result` (json null) once it runs, here or
 * elsewhere, or `error` with why it did not start; and `call`, which runs one of the manifest's
 * actions with `args` after the action's own command. Prompting Time confirms first when the
 * action is marked `confirm`, and answers with `result` (what the action printed, as JSON when it
 * is JSON, else as text) or `error`, each with the call's `id` as `reply_to`. A `result` holds the
 * whole output: an action that printed more than PLUGIN_ACTION_OUTPUT_LIMIT bytes gets an `error`
 * with `truncated: true` instead. A call past MAX_CALL_ARGS or MAX_CALL_ARGS_LENGTH gets an
 * `error` naming that limit at once, and nothing runs. A call past MAX_CALLS_IN_FLIGHT waits in a
 * queue and runs, oldest first, when a running call ends; one past MAX_CALLS_QUEUED more gets an
 * `error` naming both limits, and queued calls never run once the page goes away or loads again.
 * A page that loads again hears no answer to a call, `open_url`, or `open_file` its last load sent.
 * An `error` always has a `message` to show; one for a call that
 * reached the plugin or the confirmation also says how far it got (`stage`) and, when the
 * plugin's command refused, its `exit_code` and `stderr` (see ActionFailure).
 *
 * Host to page, unasked: `open`, the route of an item or blocker the user opened, sent once the
 * page is ready; `changed`, the files that changed in the plugin's state folder (null when
 * more changed than one event lists), after which the page reads again with `call`; and `theme`,
 * whether Prompting Time shows light or dark (`mode`), sent once the page is ready and again when
 * it changes, which a page using solid-ditto passes to its applyTheme. A page ignores a
 * type it does not know, so a later Prompting Time can send more types within protocol 2.
 */
import type { ThemeMode } from "solid-ditto";

export const PROTOCOL_VERSION = 2;

/** The most arguments one call passes, and the most characters they hold together; a call past either gets an `error` naming it. */
export const MAX_CALL_ARGS = 64;
export const MAX_CALL_ARGS_LENGTH = 64 * 1024;
/**
 * The most calls of one page that run at once, each an action's process and its output in the
 * window; a call past it waits for one to end. A page's reads in parallel stay well below it.
 */
export const MAX_CALLS_IN_FLIGHT = 16;
/** The most calls of one page that wait to run; a call past it gets an error naming both limits. */
export const MAX_CALLS_QUEUED = 64;

export type PageMessage =
  | { version: typeof PROTOCOL_VERSION; type: "ready" }
  | { version: typeof PROTOCOL_VERSION; type: "call"; id: number; action: string; args: string[] }
  | { version: typeof PROTOCOL_VERSION; type: "open_url"; id: number; url: string }
  | { version: typeof PROTOCOL_VERSION; type: "open_file"; id: number; path: string }
  | { version: typeof PROTOCOL_VERSION; type: "start"; id: number };

/**
 * How far a call that failed got: "cancelled" when the user cancelled the confirmation, "preview"
 * when a confirm action's `--print` preview failed, so the user had nothing to confirm, and "run"
 * when the action failed when run for real (with `--expect` for a confirm action).
 */
export type ActionStage = "cancelled" | "preview" | "run";

/**
 * What an `error` adds for a call that reached the plugin or the confirmation. `stage` is absent
 * when Prompting Time refused the call before then, as for an undeclared action. `exit_code` and
 * `stderr` are present only when the plugin's command ran and refused: `exit_code` is null
 * when it ended on a signal, and `stderr` is what it wrote there, untrimmed, at most its last MiB.
 * `truncated` is present, and true, only when the command succeeded but printed more than
 * PLUGIN_ACTION_OUTPUT_LIMIT bytes, so Prompting Time sends none of it rather than a cut-off part.
 */
export type ActionFailure = { stage?: ActionStage; exit_code?: number | null; stderr?: string; truncated?: true };

export type HostUpdate =
  | { type: "result"; reply_to: number; json: unknown }
  | ({ type: "error"; reply_to?: number; message: string } & ActionFailure)
  | { type: "open"; route: string }
  | { type: "changed"; files: string[] | null }
  | { type: "theme"; mode: ThemeMode };

export type HostMessage = HostUpdate & { version: typeof PROTOCOL_VERSION };

const MESSAGE_FIELDS: Record<PageMessage["type"], readonly string[]> = {
  ready: ["version", "type"],
  call: ["version", "type", "id", "action", "args"],
  open_url: ["version", "type", "id", "url"],
  open_file: ["version", "type", "id", "path"],
  start: ["version", "type", "id"],
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isStrings(args: unknown): args is string[] {
  return Array.isArray(args) && args.every((arg) => typeof arg === "string");
}

/**
 * Why Prompting Time runs no call with these arguments, naming the limit it passes, or null when
 * they fit: at most MAX_CALL_ARGS arguments of at most MAX_CALL_ARGS_LENGTH characters together. The
 * page hears the reason as the call's `error`, so it can split the call, rather than waiting forever.
 */
export function callArgsRefusal(args: readonly string[]): string | null {
  if (args.length > MAX_CALL_ARGS) {
    return `Prompting Time passes at most ${MAX_CALL_ARGS} arguments to one call, and this call has ${args.length}; nothing ran. Split it into calls of ${MAX_CALL_ARGS} or fewer.`;
  }
  const length = args.reduce((total, arg) => total + arg.length, 0);
  if (length > MAX_CALL_ARGS_LENGTH) {
    return `Prompting Time passes at most ${MAX_CALL_ARGS_LENGTH} characters of arguments to one call, and this call's arguments hold ${length}; nothing ran.`;
  }
  return null;
}

/** The message in `data` when it fits protocol version 2, or null: the check before anything runs. */
export function readPageMessage(data: unknown): PageMessage | null {
  if (!isRecord(data) || data.version !== PROTOCOL_VERSION || typeof data.type !== "string" || !Object.hasOwn(MESSAGE_FIELDS, data.type)) return null;
  const fields = MESSAGE_FIELDS[data.type as PageMessage["type"]];
  if (Object.keys(data).length !== fields.length || !fields.every((field) => Object.hasOwn(data, field))) return null;
  if (data.type === "call" && !(Number.isSafeInteger(data.id) && typeof data.action === "string" && data.action !== "" && isStrings(data.args))) return null;
  if (data.type === "open_url" && !(Number.isSafeInteger(data.id) && typeof data.url === "string")) return null;
  if (data.type === "open_file" && !(Number.isSafeInteger(data.id) && typeof data.path === "string")) return null;
  if (data.type === "start" && !Number.isSafeInteger(data.id)) return null;
  return data as unknown as PageMessage;
}
