import { createMemo, For, Show } from "solid-js";
import type { ThemeMode } from "solid-ditto";
import type { PluginActions, PluginFilesChange } from "../../app/store";
import type { PluginSnapshot } from "../../bridge/types";
import { PluginPage } from "./PluginPage";

/**
 * How many plugin pages stay loaded, the one that shows included. A page that stays loaded keeps
 * its state and its calls, and shows again at once, but holds its frame's memory while hidden,
 * which is why VS Code warns against keeping webviews alive; past this many, the page shown longest
 * ago closes.
 */
export const PAGES_KEPT = 3;

/** A loaded page: its plugin, and what its frame loaded, which a new build or install changes. */
export type KeptPage = Readonly<{ plugin: string; build: string }>;

/**
 * The loaded pages, in the order they first loaded, since moving a frame in the document loads its
 * page again, and their plugins from the one shown most recently.
 */
export type KeptPages = Readonly<{ pages: readonly KeptPage[]; recent: readonly string[] }>;

/** What a plugin's frame loads: its page's address and the build behind it. A change loads the page anew. */
export function pageBuild(plugin: PluginSnapshot, installs: number): string {
  return JSON.stringify([plugin.pageUrl, plugin.version, plugin.source, plugin.folder, installs]);
}

/**
 * The pages to keep once `shown` shows, of `plugins`: a page whose plugin went or whose build
 * changed closes, the shown page loads if it isn't loaded, and past PAGES_KEPT the page shown
 * longest ago closes. Returns `previous` when nothing changed.
 */
export function nextKeptPages(previous: KeptPages, plugins: readonly PluginSnapshot[], builds: (plugin: PluginSnapshot) => string, shown: string | null): KeptPages {
  const builtNow = new Map(plugins.map((plugin) => [plugin.name, builds(plugin)]));
  let pages = previous.pages.filter(({ plugin, build }) => builtNow.get(plugin) === build);
  let recent = previous.recent.filter((plugin) => pages.some((page) => page.plugin === plugin));
  const build = shown === null ? undefined : builtNow.get(shown);
  if (shown !== null && build !== undefined) {
    if (!pages.some((page) => page.plugin === shown)) pages = [...pages, { plugin: shown, build }];
    recent = [shown, ...recent.filter((plugin) => plugin !== shown)];
    const closed = new Set(recent.slice(PAGES_KEPT));
    recent = recent.slice(0, PAGES_KEPT);
    pages = pages.filter(({ plugin }) => !closed.has(plugin));
  }
  const same = pages.length === previous.pages.length && pages.every((page, index) => page === previous.pages[index])
    && recent.length === previous.recent.length && recent.every((plugin, index) => plugin === previous.recent[index]);
  return same ? previous : { pages, recent };
}

type Props = {
  plugins: readonly PluginSnapshot[];
  /** The plugin whose page shows, and the route the user opened in it; null while no page shows. */
  shown: { plugin: string; target: { route: string } } | null;
  /** How many times the user installed each plugin in this window: installing a folder again loads its page anew. */
  installs: Readonly<Record<string, number>>;
  theme: ThemeMode;
  actions: PluginActions;
  onPluginFilesChange(listener: (change: PluginFilesChange) => void): () => void;
  onNotice(text: string): void;
  onProgress(run: string, text: string | null): void;
  /** Open Logs for a plugin whose page didn't start. */
  onOpenLogs(plugin: string): void;
};

/**
 * The plugin pages the user opened most recently, at most PAGES_KEPT: the shown one, and the others
 * hidden but loaded, so switching back shows a page as it was, without loading its files and
 * reading its data again. A hidden page still gets its calls' answers and the theme; the files that
 * change while it hides reach it as one `changed` when it shows again (`PageHost.show`).
 */
export function PluginPages(props: Props) {
  const builds = (plugin: PluginSnapshot) => pageBuild(plugin, props.installs[plugin.name] ?? 0);
  const kept = createMemo<KeptPages>((previous) => nextKeptPages(previous ?? { pages: [], recent: [] }, props.plugins, builds, props.shown?.plugin ?? null));
  return (
    <For each={kept().pages}>
      {(page) => {
        const plugin = createMemo(() => props.plugins.find(({ name }) => name === page.plugin));
        const shown = () => props.shown?.plugin === page.plugin;
        // The route the user last opened here: a page shown again with the same one, as after Settings closes, stays where it was.
        const target = createMemo<{ route: string } | null>((last) => (shown() ? props.shown!.target : last ?? null));
        return (
          <Show when={plugin()}>
            {(current) => (
              <PluginPage
                plugin={current()}
                shown={shown()}
                target={target()}
                theme={props.theme}
                actions={props.actions}
                onPluginFilesChange={props.onPluginFilesChange}
                onNotice={props.onNotice}
                onProgress={props.onProgress}
                onOpenLogs={() => props.onOpenLogs(page.plugin)}
              />
            )}
          </Show>
        );
      }}
    </For>
  );
}
