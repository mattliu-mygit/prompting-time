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
    const onOpenLogs = vi.fn();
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
        onOpenLogs={onOpenLogs}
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
    return { frame, show, ready, change, setPlugins, setInstalls, setShown, onOpenLogs };
  }

  /** The line over a page that hasn't said it is ready, in the shown page. */
  const pageStatus = () => document.querySelector<HTMLElement>(".plugin-page:not([hidden]) .plugin-page-status");

  it("covers a page until it says it is ready, saying it loads once that takes a moment", async () => {
    vi.useFakeTimers();
    try {
      const { show, ready } = setup();
      show("a");
      expect(pageStatus()).not.toBeNull();
      expect(pageStatus()).toHaveTextContent("");
      await vi.advanceTimersByTimeAsync(600);
      expect(pageStatus()).toHaveTextContent("Loading the page…");
      await ready("a");
      expect(pageStatus()).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("says a page that loads and never says it is ready didn't start, with Reload and Open Logs", async () => {
    vi.useFakeTimers();
    try {
      const { frame, show, ready, onOpenLogs } = setup();
      show("a");
      const element = frame("a")!;
      element.dispatchEvent(new Event("load"));
      await vi.advanceTimersByTimeAsync(5000);
      expect(pageStatus()).toHaveTextContent("The page didn't start: it never said it was ready, so its page file may be missing or its script failed. Its Logs may say why.");
      const buttons = [...pageStatus()!.querySelectorAll("button")];
      expect(buttons.map((button) => button.textContent)).toEqual(["Reload page", "Open Logs"]);
      buttons[1]!.click();
      expect(onOpenLogs).toHaveBeenCalledExactlyOnceWith("a");
      buttons[0]!.click();
      flush();
      expect(pageStatus()).toHaveTextContent("");
      await ready("a");
      expect(pageStatus()).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("covers a page again that reloads itself after it was ready, until the new page says it is ready", async () => {
    vi.useFakeTimers();
    try {
      const { frame, show, ready } = setup();
      show("a");
      const element = frame("a")!;
      // WebKit's order: the frame's load, then the page's ready.
      element.dispatchEvent(new Event("load"));
      await ready("a");
      expect(pageStatus()).toBeNull();
      element.dispatchEvent(new Event("load"));
      flush();
      expect(pageStatus()).toHaveTextContent("");
      await vi.advanceTimersByTimeAsync(600);
      expect(pageStatus()).toHaveTextContent("Loading the page…");
      await ready("a");
      expect(pageStatus()).toBeNull();
      // A reload whose page never says it is ready reads as not started.
      element.dispatchEvent(new Event("load"));
      await vi.advanceTimersByTimeAsync(3500);
      expect(pageStatus()).toHaveTextContent("The page didn't start");
    } finally {
      vi.useRealTimers();
    }
  });

  it("covers a reload that never says it is ready after a page said ready twice", async () => {
    vi.useFakeTimers();
    try {
      const { frame, show, ready } = setup();
      show("a");
      const element = frame("a")!;
      // WebKit's order, with one document saying ready twice: its second ready is not the next document's.
      element.dispatchEvent(new Event("load"));
      await ready("a");
      await ready("a");
      expect(pageStatus()).toBeNull();
      element.dispatchEvent(new Event("load"));
      flush();
      expect(pageStatus()).not.toBeNull();
      await vi.advanceTimersByTimeAsync(3500);
      expect(pageStatus()).toHaveTextContent("The page didn't start");
    } finally {
      vi.useRealTimers();
    }
  });

  it("covers a reload that never says it is ready after a page said ready twice before its load, as in Chrome", async () => {
    vi.useFakeTimers();
    try {
      const { frame, show, ready } = setup();
      show("a");
      const element = frame("a")!;
      await ready("a");
      await ready("a");
      element.dispatchEvent(new Event("load"));
      flush();
      expect(pageStatus()).toBeNull();
      element.dispatchEvent(new Event("load"));
      await vi.advanceTimersByTimeAsync(3500);
      expect(pageStatus()).toHaveTextContent("The page didn't start");
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps a page uncovered whose ready comes before its frame's load, as in Chrome, across its own reloads", async () => {
    vi.useFakeTimers();
    try {
      const { frame, show, ready } = setup();
      show("a");
      const element = frame("a")!;
      for (let load = 0; load < 2; load += 1) {
        await ready("a");
        element.dispatchEvent(new Event("load"));
        await vi.advanceTimersByTimeAsync(4000);
        expect(pageStatus()).toBeNull();
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("covers a later reload that never says it is ready after a page said ready again after its load, as in Chrome", async () => {
    vi.useFakeTimers();
    try {
      const { frame, show, ready } = setup();
      show("a");
      const element = frame("a")!;
      // Chrome's order, then the same document says ready again after its load: that ready is no
      // document's early one, so it stops counting for a load once the early-ready window passes.
      await ready("a");
      element.dispatchEvent(new Event("load"));
      await ready("a");
      await vi.advanceTimersByTimeAsync(5000);
      expect(pageStatus()).toBeNull();
      element.dispatchEvent(new Event("load"));
      flush();
      expect(pageStatus()).not.toBeNull();
      await vi.advanceTimersByTimeAsync(3500);
      expect(pageStatus()).toHaveTextContent("The page didn't start");
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps a page uncovered that reloads itself in Chrome's order after it said ready again after its load", async () => {
    vi.useFakeTimers();
    try {
      const { frame, show, ready } = setup();
      show("a");
      const element = frame("a")!;
      await ready("a");
      element.dispatchEvent(new Event("load"));
      await ready("a");
      await vi.advanceTimersByTimeAsync(6000);
      // The next document's ready, then its load: the stale ready must not swallow the new one.
      await ready("a");
      element.dispatchEvent(new Event("load"));
      flush();
      expect(pageStatus()).toBeNull();
      await vi.advanceTimersByTimeAsync(3500);
      expect(pageStatus()).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps a page uncovered whose frame's load comes a while after its ready, within the early-ready window", async () => {
    vi.useFakeTimers();
    try {
      const { frame, show, ready } = setup();
      show("a");
      const element = frame("a")!;
      await ready("a");
      await vi.advanceTimersByTimeAsync(4900);
      element.dispatchEvent(new Event("load"));
      flush();
      expect(pageStatus()).toBeNull();
      await vi.advanceTimersByTimeAsync(4000);
      expect(pageStatus()).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("covers each reload in WebKit's order however long a page was ready before it", async () => {
    vi.useFakeTimers();
    try {
      const { frame, show, ready } = setup();
      show("a");
      const element = frame("a")!;
      for (let load = 0; load < 2; load += 1) {
        element.dispatchEvent(new Event("load"));
        flush();
        expect(pageStatus()).not.toBeNull();
        await ready("a");
        expect(pageStatus()).toBeNull();
        await vi.advanceTimersByTimeAsync(10_000);
        expect(pageStatus()).toBeNull();
      }
      element.dispatchEvent(new Event("load"));
      await vi.advanceTimersByTimeAsync(3500);
      expect(pageStatus()).toHaveTextContent("The page didn't start");
    } finally {
      vi.useRealTimers();
    }
  });

  it("gives each load of a page that hasn't said it is ready its own time, not the first load's", async () => {
    vi.useFakeTimers();
    try {
      const { frame, show, ready } = setup();
      show("a");
      const element = frame("a")!;
      element.dispatchEvent(new Event("load"));
      await vi.advanceTimersByTimeAsync(2500);
      element.dispatchEvent(new Event("load"));
      await vi.advanceTimersByTimeAsync(1000);
      expect(pageStatus()).toHaveTextContent("Loading the page…");
      await vi.advanceTimersByTimeAsync(2500);
      expect(pageStatus()).toHaveTextContent("The page didn't start");
      await ready("a");
      expect(pageStatus()).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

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
