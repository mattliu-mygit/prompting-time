import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { PluginFilesChange } from "../../app/store";
import type { PluginSnapshot } from "../../bridge/types";
import { fixturePlugin } from "../../test/plugins";
import { render, settle } from "../../test/render";
import { nextKeptPages, PAGES_KEPT, PluginPages, type KeptPages } from "./PluginPages";

const plugin = (name: string, overrides: Partial<PluginSnapshot> = {}) =>
  fixturePlugin({ name, title: name, pageUrl: `pt-plugin://${name}/index.html`, ...overrides });
const build = (snapshot: PluginSnapshot) => `${snapshot.name} ${snapshot.version}`;
const none: KeptPages = { pages: [], recent: [] };

/** Shows each plugin's page in turn, from `start`, and says which pages stay loaded, in their document order. */
function showInTurn(plugins: PluginSnapshot[], shown: (string | null)[], start = none) {
  return shown.reduce((kept, name) => nextKeptPages(kept, plugins, build, name), start);
}

describe("the plugin pages kept loaded", () => {
  it("keeps the last 3 shown, closing the one shown longest ago, and never moves one", () => {
    const plugins = ["a", "b", "c", "d"].map((name) => plugin(name));
    expect(PAGES_KEPT).toBe(3);
    const three = showInTurn(plugins, ["a", "b", "c", "a"]);
    expect(three.pages.map(({ plugin }) => plugin)).toEqual(["a", "b", "c"]);
    expect(three.recent).toEqual(["a", "c", "b"]);
    // d loads at the end; b, shown longest ago, closes, and a and c keep their places.
    const four = nextKeptPages(three, plugins, build, "d");
    expect(four.pages.map(({ plugin }) => plugin)).toEqual(["a", "c", "d"]);
    expect(four.pages[0]).toBe(three.pages[0]);
    expect(four.pages[1]).toBe(three.pages[2]);
  });

  it("keeps the pages while none shows, and changes nothing when the same page shows again", () => {
    const plugins = ["a", "b"].map((name) => plugin(name));
    const kept = showInTurn(plugins, ["a", "b"]);
    expect(nextKeptPages(kept, plugins, build, null)).toBe(kept);
    expect(nextKeptPages(kept, plugins, build, "b")).toBe(kept);
    expect(nextKeptPages(kept, plugins, build, "unknown")).toBe(kept);
  });

  it("closes the page of a plugin that went or whose build changed, and loads the new build when it shows", () => {
    const kept = showInTurn([plugin("a"), plugin("b")], ["a", "b"]);
    const updated = [plugin("a", { version: "0.2.0" })];
    const after = nextKeptPages(kept, updated, build, null);
    expect(after.pages).toEqual([]);
    expect(after.recent).toEqual([]);
    expect(nextKeptPages(after, updated, build, "a").pages).toEqual([{ plugin: "a", build: "a 0.2.0" }]);
  });
});

describe("PluginPages", () => {
  function setup() {
    const [plugins, setPlugins] = createSignal(["a", "b", "c", "d"].map((name) => plugin(name)));
    const [shown, setShown] = createSignal<{ plugin: string; target: { route: string } } | null>(null);
    const [installs, setInstalls] = createSignal<Record<string, number>>({});
    const listeners = new Set<(change: PluginFilesChange) => void>();
    render(() => (
      <PluginPages
        plugins={plugins()}
        shown={shown()}
        installs={installs()}
        theme="light"
        actions={{ pluginRequest: vi.fn(), savePluginSettings: vi.fn(), openUrl: vi.fn(), openPluginFile: vi.fn(), startPlugin: vi.fn() }}
        onPluginFilesChange={(listener) => {
          listeners.add(listener);
          return () => listeners.delete(listener);
        }}
        onNotice={() => {}}
        onProgress={() => {}}
      />
    ));
    const frame = (name: string) => document.querySelector<HTMLIFrameElement>(`iframe[aria-label="${name}'s page"]`);
    // Each plugin's one target, as when Settings closes over a page: a new target would open its route again.
    const targets = new Map<string, { route: string }>();
    const show = (name: string | null) => {
      if (name !== null && !targets.has(name)) targets.set(name, { route: "/" });
      setShown(name === null ? null : { plugin: name, target: targets.get(name)! });
      flush();
    };
    /** Says the page in `name`'s frame loaded, and spies on what Prompting Time posts it. */
    const ready = async (name: string) => {
      const element = frame(name)!;
      const posted = vi.spyOn(element.contentWindow!, "postMessage");
      window.dispatchEvent(new MessageEvent("message", { data: { version: 2, type: "ready" }, source: element.contentWindow }));
      await settle();
      posted.mockClear();
      return posted;
    };
    const change = (files: string[] | null) => {
      for (const listener of listeners) listener({ plugin: "a", files });
    };
    return { frame, show, ready, change, setPlugins, setInstalls, setShown };
  }

  it("hides a page the user switches away from, and shows the same frame when they come back", () => {
    const { frame, show } = setup();
    show("a");
    const a = frame("a")!;
    expect(a).toBeVisible();
    show("b");
    expect(frame("a")).toBe(a);
    expect(a).not.toBeVisible();
    expect(frame("b")).toBeVisible();
    show(null);
    expect(frame("b")).not.toBeVisible();
    show("a");
    expect(frame("a")).toBe(a);
    expect(a).toBeVisible();
  });

  it("closes the page shown longest ago once a fourth loads", () => {
    const { frame, show } = setup();
    for (const name of ["a", "b", "c", "a", "d"]) show(name);
    expect(frame("b")).toBeNull();
    expect([...document.querySelectorAll("iframe")].map((element) => element.getAttribute("aria-label"))).toEqual(["a's page", "c's page", "d's page"]);
  });

  it("loads a page anew when its plugin is updated or installed again", () => {
    const { frame, show, setPlugins, setInstalls } = setup();
    show("a");
    const first = frame("a")!;
    setInstalls({ a: 1 });
    flush();
    const installed = frame("a")!;
    expect(installed).not.toBe(first);
    expect(installed).toBeVisible();
    setPlugins([plugin("a", { version: "0.2.0" })]);
    flush();
    expect(frame("a")).not.toBe(installed);
    expect(frame("a")).toBeVisible();
  });

  it("tells a hidden page the files that changed while it hid, in one changed, once it shows", async () => {
    const { show, ready, change } = setup();
    show("a");
    const posted = await ready("a");
    change(["runs/1.json"]);
    expect(posted.mock.calls).toEqual([[{ version: 2, type: "changed", files: ["runs/1.json"] }, "*"]]);
    posted.mockClear();

    show("b");
    change(["runs/1.json"]);
    change(["runs/2.json", "runs/1.json"]);
    expect(posted).not.toHaveBeenCalled();
    show("a");
    // The same route as when it hid, so the page stays where it was.
    expect(posted.mock.calls).toEqual([[{ version: 2, type: "changed", files: ["runs/1.json", "runs/2.json"] }, "*"]]);
  });
});
