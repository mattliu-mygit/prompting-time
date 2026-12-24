import { describe, expect, it, vi } from "vitest";
import type { PluginActionRequest, PluginActionResult, PluginSnapshot } from "../../bridge/types";
import { actionResult, fixtureV2Plugin, fixtureV2Status } from "../../test/plugins";
import type { ConfirmOutcome } from "../agents/ConfirmActionDialog";
import { createPageHost } from "./pageHost";
import { callArgsRefusal, MAX_CALL_ARGS, MAX_CALL_ARGS_LENGTH, MAX_CALLS_IN_FLIGHT, MAX_CALLS_QUEUED, readPageMessage } from "solid-ditto/plugin-page";

const call = (id: number, action: string, args: string[] = []) => ({ version: 2, type: "call", id, action, args });
const openUrl = (id: number, url: string) => ({ version: 2, type: "open_url", id, url });
const openFile = (id: number, path: string) => ({ version: 2, type: "open_file", id, path });
const start = (id: number) => ({ version: 2, type: "start", id });

function setup(
  confirm: (action: string, args: readonly string[]) => Promise<ConfirmOutcome> = async () => ({ stage: "run", result: actionResult({ stdout: "deleted\n" }) }),
  openUrls: string[] = [],
) {
  const posted: Record<string, unknown>[] = [];
  /** What ends each call that hangs, oldest first. */
  const hanging: (() => void)[] = [];
  const pluginRequest = vi.fn(async (request: PluginActionRequest): Promise<PluginActionResult> => {
    switch (request.action) {
      case "status":
        return actionResult({ stdout: `${JSON.stringify(fixtureV2Status())}\n` });
      case "rerun":
        if (request.args.includes("missing")) return actionResult({ exitCode: 2, stderr: "fixture-runs: no run missing\n" });
        if (request.args.includes("killed")) return actionResult({ exitCode: null, stdout: "half done\n" });
        if (request.args.includes("unstartable")) throw new Error("Prompting Time could not start fixture-runs.");
        if (request.args.includes("hang")) return new Promise((resolve) => hanging.push(() => resolve(actionResult({ stdout: "done\n" }))));
        if (request.args.includes("huge")) return actionResult({ stdout: '{"runs": [{"id": "run-1"}, {"id": "ru', stdoutTruncated: true });
        if (request.args.includes("huge-refused")) return actionResult({ exitCode: 3, stdout: "x", stdoutTruncated: true, stderr: "fixture-runs: too much\n" });
        return actionResult({ stdout: "queued again\n" });
      default:
        throw new Error(`unexpected ${request.action}`);
    }
  });
  const confirmSpy = vi.fn(confirm);
  const opened = vi.fn(async (url: string) => {
    if (url.includes("unopenable")) throw new Error("Prompting Time could not complete the request.");
  });
  const openedFile = vi.fn(async (request: { plugin: string; path: string }) => {
    if (request.path.includes("outside")) throw new Error(`${request.path} is outside the folders Fixture runs's manifest lists in page.open_files, so Prompting Time did not open it.`);
    if (request.path.includes("thrown-value")) throw "not an Error";
  });
  const started = vi.fn<(request: { plugin: string }) => Promise<PluginSnapshot>>(async () => fixtureV2Plugin());
  const host = createPageHost({
    plugin: () => fixtureV2Plugin({ openUrls }),
    actions: { pluginRequest, savePluginSettings: vi.fn(), openUrl: opened, openPluginFile: openedFile, startPlugin: started },
    post: (message) => posted.push(message),
    confirm: confirmSpy,
  });
  return {
    host, posted, pluginRequest, confirm: confirmSpy, opened, openedFile, started,
    /** Ends every call that hangs now. */
    release: () => hanging.splice(0).forEach((end) => end()),
    /** Ends the oldest call that hangs. */
    releaseOne: () => hanging.shift()?.(),
    /** Sends a message from the page and waits for what it starts. */
    async send(message: unknown) {
      host.receive(message);
      for (let round = 0; round < 10; round += 1) await Promise.resolve();
    },
  };
}

describe("page protocol 2 messages", () => {
  it("reads ready and call", () => {
    expect(readPageMessage({ version: 2, type: "ready" })).toEqual({ version: 2, type: "ready" });
    expect(readPageMessage(call(1, "rerun", ["--item", "run-1"]))).toEqual(call(1, "rerun", ["--item", "run-1"]));
    expect(readPageMessage(call(2, "status"))).toEqual(call(2, "status"));
    expect(readPageMessage(openUrl(3, "https://github.com/"))).toEqual(openUrl(3, "https://github.com/"));
    expect(readPageMessage(openFile(4, "/state/runs/1.png"))).toEqual(openFile(4, "/state/runs/1.png"));
    expect(readPageMessage(start(5))).toEqual(start(5));
  });

  it("refuses a message that does not fit", () => {
    for (const message of [
      "ready",
      null,
      [],
      { type: "ready" },
      { version: 1, type: "ready" },
      { version: 1, type: "ready", id: 1 },
      { version: "2", type: "ready" },
      { version: 3, type: "ready" },
      { version: 2, type: "ready", id: 1 },
      { version: 2, type: "open", route: "/runs" },
      { version: 2, type: "result", reply_to: 1, json: {} },
      { version: 2, type: "toString" },
      { version: 2, type: "call", id: 1, action: "rerun" },
      { ...call(1, "rerun"), extra: true },
      call(1.5, "rerun"),
      { ...call(1, "rerun"), id: "1" },
      call(1, ""),
      { ...call(1, "rerun"), action: ["rerun"] },
      { ...call(1, "rerun"), args: "--item run-1" },
      { ...call(1, "rerun"), args: ["--item", 1] },
      { version: 2, type: "open_url", id: 1 },
      { version: 2, type: "open_url", url: "https://github.com/" },
      { ...openUrl(1, "https://github.com/"), extra: true },
      { ...openUrl(1, "https://github.com/"), id: "1" },
      { ...openUrl(1, "https://github.com/"), url: ["https://github.com/"] },
      { version: 2, type: "open_file", id: 1 },
      { version: 2, type: "open_file", path: "/state/runs/1.png" },
      { ...openFile(1, "/state/runs/1.png"), extra: true },
      { ...openFile(1, "/state/runs/1.png"), id: "1" },
      { ...openFile(1, "/state/runs/1.png"), path: ["/state/runs/1.png"] },
      { version: 2, type: "open_file", id: 1, url: "/state/runs/1.png" },
      { version: 2, type: "start" },
      { ...start(1), id: "1" },
      // A page starts only its own plugin's start command, so start takes no plugin or command.
      { ...start(1), plugin: "other" },
      { ...start(1), command: ["bin/run"] },
    ]) {
      expect(readPageMessage(message), JSON.stringify(message)?.slice(0, 80)).toBeNull();
    }
  });

  it("reads a call past the argument limits, which the host then refuses with an error", () => {
    const many = call(1, "rerun", Array.from({ length: MAX_CALL_ARGS + 1 }, () => "x"));
    expect(readPageMessage(many)).toEqual(many);
    expect(callArgsRefusal(many.args)).toBe(`Prompting Time passes at most ${MAX_CALL_ARGS} arguments to one call, and this call has ${MAX_CALL_ARGS + 1}; nothing ran. Split it into calls of ${MAX_CALL_ARGS} or fewer.`);
    expect(callArgsRefusal(["x".repeat(MAX_CALL_ARGS_LENGTH), "y"])).toBe(
      `Prompting Time passes at most ${MAX_CALL_ARGS_LENGTH} characters of arguments to one call, and this call's arguments hold ${MAX_CALL_ARGS_LENGTH + 1}; nothing ran.`,
    );
    expect(callArgsRefusal(Array.from({ length: MAX_CALL_ARGS }, () => "x"))).toBeNull();
    expect(callArgsRefusal(["x".repeat(MAX_CALL_ARGS_LENGTH)])).toBeNull();
  });
});

describe("the page host", () => {
  it("drops messages that do not fit and runs nothing for them", async () => {
    const page = setup();
    await page.send({ version: 1, type: "submit", id: 1, run_id: "run-1" });
    await page.send({ ...call(1, "delete"), extra: true });
    expect(page.posted).toEqual([]);
    expect(page.pluginRequest).not.toHaveBeenCalled();
    expect(page.confirm).not.toHaveBeenCalled();
  });

  it("runs a declared action with the page's arguments and answers with what it printed, as JSON or text", async () => {
    const page = setup();
    await page.send(call(1, "status"));
    expect(page.pluginRequest).toHaveBeenCalledWith({ plugin: "fixture-runs", action: "status", args: [], confirmedFingerprint: null });
    expect(page.posted).toEqual([{ version: 2, type: "result", reply_to: 1, json: fixtureV2Status() }]);

    await page.send(call(2, "rerun", ["--item", "run-74c91b1d"]));
    expect(page.pluginRequest).toHaveBeenLastCalledWith({ plugin: "fixture-runs", action: "rerun", args: ["--item", "run-74c91b1d"], confirmedFingerprint: null });
    expect(page.posted.at(-1)).toEqual({ version: 2, type: "result", reply_to: 2, json: "queued again\n" });

  });

  it("tells the page the exit code and stderr of an action that failed, and that it failed when run", async () => {
    const page = setup();
    await page.send(call(1, "rerun", ["--item", "missing"]));
    expect(page.posted.at(-1)).toEqual({
      version: 2, type: "error", reply_to: 1, message: "fixture-runs: no run missing", stage: "run", exit_code: 2, stderr: "fixture-runs: no run missing\n",
    });

    await page.send(call(2, "rerun", ["--item", "killed"]));
    expect(page.posted.at(-1)).toEqual({ version: 2, type: "error", reply_to: 2, message: "half done", stage: "run", exit_code: null, stderr: "" });

    await page.send(call(3, "rerun", ["--item", "unstartable"]));
    expect(page.posted.at(-1)).toEqual({ version: 2, type: "error", reply_to: 3, message: "Prompting Time could not start fixture-runs.", stage: "run" });
  });

  it("answers an action that printed more than Prompting Time keeps with an error, not the cut-off part", async () => {
    const page = setup(async () => ({ stage: "run", result: actionResult({ stdout: "[1, 2", stdoutTruncated: true }) }));
    await page.send(call(1, "rerun", ["--item", "huge"]));
    expect(page.posted.at(-1)).toEqual({
      version: 2, type: "error", reply_to: 1, stage: "run", truncated: true,
      message: "rerun's output was larger than 8 MiB, the most Prompting Time passes to a page, so none of it was sent.",
    });

    // A confirm action run for real is cut off the same way.
    await page.send(call(2, "delete", ["run-1"]));
    expect(page.posted.at(-1)).toMatchObject({ type: "error", reply_to: 2, stage: "run", truncated: true });

    // A refusal still says how the plugin refused.
    await page.send(call(3, "rerun", ["--item", "huge-refused"]));
    expect(page.posted.at(-1)).toEqual({ version: 2, type: "error", reply_to: 3, message: "fixture-runs: too much", stage: "run", exit_code: 3, stderr: "fixture-runs: too much\n" });
  });

  it("answers a call with too many or too long arguments with an error naming the limit, and runs nothing", async () => {
    const page = setup();
    await page.send(call(1, "rerun", Array.from({ length: MAX_CALL_ARGS + 1 }, (_, i) => `run-${i}`)));
    await page.send(call(2, "delete", ["x".repeat(MAX_CALL_ARGS_LENGTH), "y"]));
    expect(page.posted).toEqual([
      { version: 2, type: "error", reply_to: 1, message: `Prompting Time passes at most ${MAX_CALL_ARGS} arguments to one call, and this call has ${MAX_CALL_ARGS + 1}; nothing ran. Split it into calls of ${MAX_CALL_ARGS} or fewer.` },
      { version: 2, type: "error", reply_to: 2, message: `Prompting Time passes at most ${MAX_CALL_ARGS_LENGTH} characters of arguments to one call, and this call's arguments hold ${MAX_CALL_ARGS_LENGTH + 1}; nothing ran.` },
    ]);
    expect(page.pluginRequest).not.toHaveBeenCalled();
    expect(page.confirm).not.toHaveBeenCalled();
    // A call at the limits runs.
    await page.send(call(3, "rerun", Array.from({ length: MAX_CALL_ARGS }, (_, i) => `run-${i}`)));
    expect(page.posted.at(-1)).toEqual({ version: 2, type: "result", reply_to: 3, json: "queued again\n" });
  });

  it("runs at most MAX_CALLS_IN_FLIGHT of a page's calls at once and the rest in turn, oldest first", async () => {
    const page = setup();
    for (let id = 1; id <= MAX_CALLS_IN_FLIGHT; id += 1) await page.send(call(id, "rerun", ["hang"]));
    await page.send(call(100, "rerun", ["hang", "first queued"]));
    await page.send(call(101, "rerun", ["second queued"]));
    expect(page.posted).toEqual([]);
    expect(page.pluginRequest).toHaveBeenCalledTimes(MAX_CALLS_IN_FLIGHT);

    // One call ends, and the oldest queued call takes its place; the next waits for another.
    page.releaseOne();
    for (let round = 0; round < 10; round += 1) await Promise.resolve();
    expect(page.posted).toEqual([{ version: 2, type: "result", reply_to: 1, json: "done\n" }]);
    expect(page.pluginRequest).toHaveBeenCalledTimes(MAX_CALLS_IN_FLIGHT + 1);
    expect(page.pluginRequest.mock.calls.at(-1)?.[0].args).toEqual(["hang", "first queued"]);

    page.releaseOne();
    for (let round = 0; round < 10; round += 1) await Promise.resolve();
    expect(page.pluginRequest.mock.calls.at(-1)?.[0].args).toEqual(["second queued"]);
    expect(page.posted.at(-1)).toEqual({ version: 2, type: "result", reply_to: 101, json: "queued again\n" });

    page.release();
    for (let round = 0; round < 10; round += 1) await Promise.resolve();
    expect(page.posted).toHaveLength(MAX_CALLS_IN_FLIGHT + 2);
    expect(page.posted.filter((message) => message.type === "error")).toEqual([]);
  });

  it("refuses a call past MAX_CALLS_QUEUED queued calls, naming both limits, and queues one again once a call ends", async () => {
    const page = setup();
    for (let id = 1; id <= MAX_CALLS_IN_FLIGHT + MAX_CALLS_QUEUED; id += 1) await page.send(call(id, "rerun", ["hang"]));
    expect(page.posted).toEqual([]);
    await page.send(call(500, "rerun"));
    expect(page.posted).toEqual([
      {
        version: 2,
        type: "error",
        reply_to: 500,
        message: `Prompting Time runs at most ${MAX_CALLS_IN_FLIGHT} of a page's calls at once and queues at most ${MAX_CALLS_QUEUED} more, and both are full; nothing ran. Call again when one ends.`,
      },
    ]);
    page.releaseOne();
    for (let round = 0; round < 10; round += 1) await Promise.resolve();
    await page.send(call(501, "rerun"));
    expect(page.pluginRequest).toHaveBeenCalledTimes(MAX_CALLS_IN_FLIGHT + 1);
    expect(page.posted.filter((message) => message.reply_to === 501)).toEqual([]);
  });

  it("drops the queued calls of a page that goes away or loads again, running none of them", async () => {
    for (const goAway of [(page: ReturnType<typeof setup>) => page.host.dispose(), (page: ReturnType<typeof setup>) => page.send({ version: 2, type: "ready" })]) {
      const page = setup();
      for (let id = 1; id <= MAX_CALLS_IN_FLIGHT; id += 1) await page.send(call(id, "rerun", ["hang"]));
      await page.send(call(100, "rerun", ["queued"]));
      await goAway(page);
      page.release();
      for (let round = 0; round < 10; round += 1) await Promise.resolve();
      expect(page.pluginRequest).toHaveBeenCalledTimes(MAX_CALLS_IN_FLIGHT);
      expect(page.posted.some((message) => message.reply_to === 100)).toBe(false);
    }
  });

  it("sends a page that loads again no answer to a call, link, or file its last load asked for", async () => {
    let endFile: () => void = () => {};
    const page = setup();
    page.openedFile.mockImplementationOnce(() => new Promise<void>((resolve) => (endFile = resolve)));
    await page.send({ version: 2, type: "ready" });
    await page.send(call(1, "rerun", ["hang"]));
    await page.send(openFile(2, "/state/runs/1.png"));
    await page.send({ version: 2, type: "ready" });
    page.release();
    endFile();
    for (let round = 0; round < 10; round += 1) await Promise.resolve();
    expect(page.posted.filter((message) => "reply_to" in message)).toEqual([]);
    // The new load's own call with a reused id gets its own answer.
    await page.send(call(1, "rerun"));
    expect(page.posted).toEqual([{ version: 2, type: "result", reply_to: 1, json: "queued again\n" }]);
  });

  it("refuses an action the manifest does not declare, with an error and nothing run", async () => {
    const page = setup();
    for (const [id, name] of [[1, "rm-everything"], [2, "Status"], [3, "constructor"]] as const) await page.send(call(id, name));
    expect(page.posted).toEqual([
      { version: 2, type: "error", reply_to: 1, message: "Fixture runs declares no rm-everything action." },
      { version: 2, type: "error", reply_to: 2, message: "Fixture runs declares no Status action." },
      { version: 2, type: "error", reply_to: 3, message: "Fixture runs declares no constructor action." },
    ]);
    expect(page.pluginRequest).not.toHaveBeenCalled();
    expect(page.confirm).not.toHaveBeenCalled();
  });

  it("runs an action marked confirm only through the confirmation, and never with the page's own confirm flags", async () => {
    let answer: ConfirmOutcome = { stage: "run", result: actionResult({ stdout: "deleted run-74c91b1d\n" }) };
    const page = setup(async () => answer);
    await page.send(call(1, "delete", ["--item", "run-74c91b1d"]));
    expect(page.confirm).toHaveBeenCalledExactlyOnceWith("delete", ["--item", "run-74c91b1d"]);
    expect(page.pluginRequest).not.toHaveBeenCalled();
    expect(page.posted).toEqual([{ version: 2, type: "result", reply_to: 1, json: "deleted run-74c91b1d\n" }]);

    answer = { stage: "cancelled" };
    await page.send(call(2, "delete", ["--item", "run-74c91b1d"]));
    expect(page.posted.at(-1)).toEqual({ version: 2, type: "error", reply_to: 2, message: "Nothing ran: the confirmation was cancelled.", stage: "cancelled" });

    for (const [id, args] of [[3, ["--item", "run-1", "--expect", "d".repeat(64)]], [4, ["--print"]], [5, [`--expect=${"d".repeat(64)}`]]] as const) {
      await page.send(call(id, "delete", [...args]));
      expect(page.posted.at(-1)).toEqual({ version: 2, type: "error", reply_to: id, message: "delete asks to confirm first, so Prompting Time adds --print and --expect itself." });
    }
    expect(page.confirm).toHaveBeenCalledTimes(2);
    expect(page.pluginRequest).not.toHaveBeenCalled();
  });

  it("tells the page whether a confirm action was refused at its preview or when run, with the plugin's exit code and stderr", async () => {
    let answer: ConfirmOutcome = { stage: "preview", result: actionResult({ exitCode: 10, stderr: "fixture-runs: run-1 is still running\n" }) };
    const page = setup(async () => answer);
    await page.send(call(1, "delete", ["--item", "run-1"]));
    expect(page.posted.at(-1)).toEqual({
      version: 2, type: "error", reply_to: 1, message: "fixture-runs: run-1 is still running", stage: "preview", exit_code: 10, stderr: "fixture-runs: run-1 is still running\n",
    });

    answer = { stage: "run", result: actionResult({ exitCode: 12, stdout: "nothing deleted\n" }) };
    await page.send(call(2, "delete", ["--item", "run-1"]));
    expect(page.posted.at(-1)).toEqual({ version: 2, type: "error", reply_to: 2, message: "nothing deleted", stage: "run", exit_code: 12, stderr: "" });

    // A preview that exited 0 but ended the confirmation is no result.
    answer = { stage: "preview", result: actionResult({ stdout: "printed nothing to confirm\n" }) };
    await page.send(call(3, "delete", ["--item", "run-1"]));
    expect(page.posted.at(-1)).toEqual({ version: 2, type: "error", reply_to: 3, message: "printed nothing to confirm", stage: "preview", exit_code: 0, stderr: "" });

    answer = { stage: "preview", error: "Prompting Time could not start fixture-runs." };
    await page.send(call(4, "delete", ["--item", "run-1"]));
    expect(page.posted.at(-1)).toEqual({ version: 2, type: "error", reply_to: 4, message: "Prompting Time could not start fixture-runs.", stage: "preview" });
  });

  it("opens a URL whose origin the manifest lists, and answers with null", async () => {
    const page = setup(undefined, ["https://github.com", "https://git.example.test:8443"]);
    await page.send(openUrl(1, "https://github.com/synthetic-org/repo/pull/74"));
    await page.send(openUrl(2, "https://git.example.test:8443/a?b=c#d"));
    // A browser leaves out the default port, so it names the same origin.
    await page.send(openUrl(3, "https://github.com:443/synthetic-org"));
    expect(page.opened.mock.calls).toEqual([
      ["https://github.com/synthetic-org/repo/pull/74"],
      ["https://git.example.test:8443/a?b=c#d"],
      ["https://github.com/synthetic-org"],
    ]);
    expect(page.posted).toEqual([
      { version: 2, type: "result", reply_to: 1, json: null },
      { version: 2, type: "result", reply_to: 2, json: null },
      { version: 2, type: "result", reply_to: 3, json: null },
    ]);
    expect(page.pluginRequest).not.toHaveBeenCalled();
  });

  it("refuses a URL that is not https, not a URL, or of an origin the manifest does not list, and opens nothing", async () => {
    const page = setup(undefined, ["https://github.com"]);
    const refusals: [string, string][] = [
      ["https://gist.github.com/x", "Fixture runs's manifest does not list https://gist.github.com in page.open_urls, so Prompting Time did not open it."],
      ["https://github.com.evil.test/x", "Fixture runs's manifest does not list https://github.com.evil.test in page.open_urls, so Prompting Time did not open it."],
      ["https://github.com@evil.test/x", "Fixture runs's manifest does not list https://evil.test in page.open_urls, so Prompting Time did not open it."],
      ["https://github.com:8443/x", "Fixture runs's manifest does not list https://github.com:8443 in page.open_urls, so Prompting Time did not open it."],
      ["http://github.com/x", "Prompting Time opens only https URLs, not http: ones."],
      ["javascript:alert(1)", "Prompting Time opens only https URLs, not javascript: ones."],
      ["file:///etc/hosts", "Prompting Time opens only https URLs, not file: ones."],
      ["github.com/x", "Prompting Time opens only a full https URL, and \"github.com/x\" is not a URL."],
      ["", "Prompting Time opens only a full https URL, and \"\" is not a URL."],
    ];
    for (const [index, [url]] of refusals.entries()) await page.send(openUrl(index + 1, url));
    expect(page.posted).toEqual(refusals.map(([, message], index) => ({ version: 2, type: "error", reply_to: index + 1, message })));
    expect(page.opened).not.toHaveBeenCalled();
  });

  it("opens no URL for a plugin whose manifest lists no origin, and says when opening failed", async () => {
    const undeclared = setup();
    await undeclared.send(openUrl(1, "https://github.com/x"));
    expect(undeclared.posted).toEqual([
      { version: 2, type: "error", reply_to: 1, message: "Fixture runs's manifest does not list https://github.com in page.open_urls, so Prompting Time did not open it." },
    ]);
    expect(undeclared.opened).not.toHaveBeenCalled();

    const failing = setup(undefined, ["https://github.com"]);
    await failing.send(openUrl(2, "https://github.com/unopenable"));
    expect(failing.posted).toEqual([{ version: 2, type: "error", reply_to: 2, message: "Prompting Time could not complete the request." }]);
  });

  it("asks the app to open a file for the page's plugin, answers with null, and passes on the app's refusal", async () => {
    const page = setup();
    await page.send(openFile(1, "/state/runs/r1/description/1.png"));
    await page.send(openFile(2, "/state/outside.png"));
    await page.send(openFile(3, "/state/runs/thrown-value.png"));
    expect(page.openedFile.mock.calls).toEqual([
      [{ plugin: "fixture-runs", path: "/state/runs/r1/description/1.png" }],
      [{ plugin: "fixture-runs", path: "/state/outside.png" }],
      [{ plugin: "fixture-runs", path: "/state/runs/thrown-value.png" }],
    ]);
    expect(page.posted).toEqual([
      { version: 2, type: "result", reply_to: 1, json: null },
      { version: 2, type: "error", reply_to: 2, message: "/state/outside.png is outside the folders Fixture runs's manifest lists in page.open_files, so Prompting Time did not open it." },
      { version: 2, type: "error", reply_to: 3, message: "Prompting Time could not open the file." },
    ]);
    expect(page.pluginRequest).not.toHaveBeenCalled();
    expect(page.opened).not.toHaveBeenCalled();
  });

  it("starts the page's own plugin and answers null while its start command runs, or why it did not start", async () => {
    const page = setup();
    page.started
      .mockResolvedValueOnce(fixtureV2Plugin({ process: { kind: "started", pid: 77 } }))
      .mockResolvedValueOnce(fixtureV2Plugin({ process: { kind: "runningElsewhere", pid: 9 } }))
      .mockResolvedValueOnce(fixtureV2Plugin({ process: { kind: "notRunning", exit: null }, prerequisites: [{ command: "gh", purpose: "Reads pull requests.", needed: true, path: null }] }))
      .mockResolvedValueOnce(fixtureV2Plugin({ process: { kind: "notRunning", exit: { code: 127, output: "bin/run: not found\n" } } }))
      .mockRejectedValueOnce(new Error("Prompting Time is quitting."));
    for (const id of [1, 2, 3, 4, 5]) await page.send(start(id));
    expect(page.started.mock.calls).toEqual(Array.from({ length: 5 }, () => [{ plugin: "fixture-runs" }]));
    expect(page.posted).toEqual([
      { version: 2, type: "result", reply_to: 1, json: null },
      { version: 2, type: "result", reply_to: 2, json: null },
      { version: 2, type: "error", reply_to: 3, message: "Prompting Time did not start Fixture runs: Missing gh." },
      { version: 2, type: "error", reply_to: 4, message: "Prompting Time did not start Fixture runs: Exited with code 127." },
      { version: 2, type: "error", reply_to: 5, message: "Prompting Time is quitting." },
    ]);
    expect(page.pluginRequest).not.toHaveBeenCalled();
  });

  it("sends a page that loads again no answer to a start its last load asked for", async () => {
    let end: () => void = () => {};
    const page = setup();
    page.started.mockImplementationOnce(() => new Promise((resolve) => (end = () => resolve(fixtureV2Plugin()))));
    await page.send({ version: 2, type: "ready" });
    await page.send(start(1));
    await page.send({ version: 2, type: "ready" });
    end();
    for (let round = 0; round < 10; round += 1) await Promise.resolve();
    expect(page.posted.filter((message) => "reply_to" in message)).toEqual([]);
  });

  it("sends the opened route once the page is ready, and again when it loads again", async () => {
    const page = setup();
    page.host.open("/runs/run-74c91b1d");
    expect(page.posted).toEqual([]);
    await page.send({ version: 2, type: "ready" });
    expect(page.posted).toEqual([{ version: 2, type: "open", route: "/runs/run-74c91b1d" }]);

    page.host.open("/providers");
    expect(page.posted.at(-1)).toEqual({ version: 2, type: "open", route: "/providers" });
    await page.send({ version: 2, type: "ready" });
    expect(page.posted.at(-1)).toEqual({ version: 2, type: "open", route: "/providers" });
    expect(page.posted).toHaveLength(3);
  });

  it("sends the theme once the page is ready, before the route, again when it changes, and again when the page loads again", async () => {
    const page = setup();
    page.host.theme("dark");
    page.host.open("/runs/run-74c91b1d");
    expect(page.posted).toEqual([]);
    await page.send({ version: 2, type: "ready" });
    expect(page.posted).toEqual([
      { version: 2, type: "theme", mode: "dark" },
      { version: 2, type: "open", route: "/runs/run-74c91b1d" },
    ]);

    page.host.theme("light");
    expect(page.posted.at(-1)).toEqual({ version: 2, type: "theme", mode: "light" });
    await page.send({ version: 2, type: "ready" });
    expect(page.posted.slice(-2)).toEqual([
      { version: 2, type: "theme", mode: "light" },
      { version: 2, type: "open", route: "/runs/run-74c91b1d" },
    ]);

    page.host.dispose();
    page.host.theme("dark");
    expect(page.posted).toHaveLength(5);
  });

  it("forwards the plugin's changed files once the page is ready, and nothing after it goes", async () => {
    const page = setup();
    page.host.filesChanged(["runs/run-1/run.json"]);
    expect(page.posted).toEqual([]);
    await page.send({ version: 2, type: "ready" });
    page.host.filesChanged(["runs/run-1/run.json", "status.json"]);
    page.host.filesChanged(null);
    page.host.filesChanged([]);
    expect(page.posted).toEqual([
      { version: 2, type: "changed", files: ["runs/run-1/run.json", "status.json"] },
      { version: 2, type: "changed", files: null },
      { version: 2, type: "changed", files: [] },
    ]);

    page.host.dispose();
    page.host.filesChanged(null);
    page.host.open("/runs/run-1");
    await page.send(call(9, "status"));
    expect(page.posted).toHaveLength(3);
    expect(page.pluginRequest).not.toHaveBeenCalled();
  });
  it("holds the changed files while the page hides and sends them merged, once, when it shows", async () => {
    const page = setup();
    await page.send({ version: 2, type: "ready" });
    page.host.show(false);
    page.host.filesChanged(["runs/run-1/run.json"]);
    page.host.filesChanged(["status.json", "runs/run-1/run.json"]);
    page.host.theme("dark");
    expect(page.posted).toEqual([{ version: 2, type: "theme", mode: "dark" }]);
    page.host.show(true);
    page.host.show(true);
    expect(page.posted.slice(1)).toEqual([{ version: 2, type: "changed", files: ["runs/run-1/run.json", "status.json"] }]);

    // Anything, or more files than one change lists, merges to anything.
    page.host.show(false);
    page.host.filesChanged(["a.json"]);
    page.host.filesChanged(null);
    page.host.filesChanged(["b.json"]);
    page.host.show(true);
    page.host.show(false);
    page.host.filesChanged(Array.from({ length: 101 }, (_, index) => `${index}.json`));
    page.host.show(true);
    expect(page.posted.slice(2)).toEqual([{ version: 2, type: "changed", files: null }, { version: 2, type: "changed", files: null }]);

    // A page that loads again while hidden reads its files then, so it hears nothing it missed before.
    page.host.show(false);
    page.host.filesChanged(["a.json"]);
    await page.send({ version: 2, type: "ready" });
    page.posted.length = 0;
    page.host.show(true);
    expect(page.posted).toEqual([]);
  });
});
