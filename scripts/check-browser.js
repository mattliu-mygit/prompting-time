// Serves the browser fixture (tests/browser/layout.html) with Vite, opens each scenario in the
// installed Google Chrome, or in Playwright's WebKit (the engine of Tauri's WKWebView) for the
// checks marked "webkit", does the clicks its check needs, and runs the check from
// tests/browser/check-*.ts. Prints one line per check and exits 1 when any fails. Without
// Playwright's WebKit (`npx playwright-core install webkit`), the WebKit checks print "skip".
// Usage: node scripts/check-browser.js
import { chromium, webkit } from "playwright-core";
import net from "node:net";
import { createServer } from "vite";

/** Checks that fail on main today: the one failure each reports, and why. Any other failure still
 * fails the run, and so does a check here that passes again, so its entry is removed rather than
 * left to hide a later regression. */
const knownFailures = {};

const openChats = (page) => page.getByRole("button", { name: /^Chats · no folder/ }).click();
const showInspector = (page) => page.getByRole("button", { name: "Show inspector" }).click();
const openRing = async (page) => {
  await page.getByRole("button", { name: /^Context: / }).click();
  await page.locator(".sc-context-popover:visible").waitFor();
};
const openPicker = async (page) => {
  await page.getByRole("button", { name: /^Agent: / }).click();
  await page.locator(".sc-agent-menu:not([hidden])").waitFor();
};

/** Focuses `trigger`, opens its menu with Enter, moves down to `item`, and chooses it with Enter. */
async function chooseFromMenu(page, trigger, item) {
  // Menus move the focus in animation frames, which a page behind the others doesn't get.
  await page.bringToFront();
  await trigger.focus();
  await page.keyboard.press("Enter");
  const wanted = page.getByRole("menuitem", { name: item });
  await wanted.waitFor();
  // The menu moves its highlight in a frame of its own, so a key can come before the last one shows: try again until it closes.
  for (let attempt = 0; attempt < 3 && (await wanted.isVisible()); attempt += 1) {
    for (let step = 0; step < 12 && (await wanted.getAttribute("data-highlighted")) === null; step += 1) await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
    await wanted.waitFor({ state: "hidden", timeout: 1000 }).catch(() => {});
  }
}
const pluginActions = (page) => page.getByRole("button", { name: "Fixture runs actions" });
/** Opening a plugin's page, Logs, or Settings from the keyboard, each a setup for checkPluginFocus. */
const keyboardOpens = {
  needsYouRow: async (page) => {
    await page.getByRole("treeitem", { name: /^Codex is signed out/ }).focus();
    await page.keyboard.press("Enter");
  },
  pluginName: async (page) => {
    await page.getByRole("button", { name: "Fixture runs", exact: true }).focus();
    await page.keyboard.press("Enter");
  },
  settings: (page) => chooseFromMenu(page, pluginActions(page), "Settings"),
  logs: (page) => chooseFromMenu(page, pluginActions(page), "Logs"),
  palette: async (page) => {
    await page.keyboard.press("Meta+k");
    await page.keyboard.type("Tighten upload");
    await page.getByRole("option", { name: /Tighten upload retries/ }).first().waitFor();
    await page.keyboard.press("Enter");
  },
};

/** Opens Settings from the sidebar, in light or dark as macOS would be, once its jobs show. */
const openSettings = (scheme) => Object.defineProperty(async (page) => {
  await page.emulateMedia({ colorScheme: scheme });
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("combobox", { name: "Where jobs run by default" }).waitFor();
  await page.getByRole("group", { name: "Cloud instance" }).getByRole("button").waitFor();
}, "name", { value: `openSettings ${scheme}` });

/** Opens Settings and checks its provider, whose Check says it needs sign-in, so its jobs are marked. */
const checkForSignIn = (scheme) => Object.defineProperty(async (page) => {
  await openSettings(scheme)(page);
  await page.getByRole("button", { name: "Check Fake Sandboxes" }).click();
  await page.getByRole("group", { name: /^Needs sign-in/ }).first().waitFor();
}, "name", { value: `checkForSignIn ${scheme}` });

/** [scenario query, viewport, module, call, setup, engine ("webkit"; else Chrome)] */
const checks = [
  ["?chat=reading", [1440, 900], "check-compact-layout.ts", "checkCompactLayout()"],
  ["?chat=reading", [960, 600], "check-compact-layout.ts", "checkCompactLayout()"],
  ["?chat=reading", [1440, 900], "check-layout.ts", "checkLayout([\".sc-thread-scroll\"])"],
  ["?chat=reading", [1280, 720], "check-layout.ts", "checkLayout()", showInspector],
  ["?chat=reading", [1440, 900], "check-readability.ts", "checkReadability()", openChats],
  ["?chat=reading", [960, 600], "check-readability.ts", "checkReadability()", openChats],
  ["?chat=reading", [1440, 900], "check-readability.ts", "checkReadability({ inspectorOpen: true })",
    async (page) => { await openChats(page); await showInspector(page); }],
  ["?tree=nested", [1440, 900], "check-conversation-tree.ts", "checkConversationTreeGeometry()", expandTree],
  ["?tree=nested", [960, 600], "check-conversation-tree.ts", "checkConversationTreeGeometry()", expandTree],
  ["?chat=tools", [1440, 900], "check-tool-operations.ts", "checkToolOperations()"],
  ["?chat=tools", [960, 600], "check-tool-operations.ts", "checkToolOperations()"],
  ["?chat=density", [1440, 900], "check-message-density.ts", "checkMessageDensity()"],
  ["?chat=density", [960, 600], "check-message-density.ts", "checkMessageDensity()"],
  ["?agents=reviews&work=1", [1440, 900], "check-sidebar-panes.ts", "checkSidebarPanes()"],
  ["?agents=reviews&work=1", [1440, 640], "check-sidebar-panes.ts", "checkSidebarPanes()"],
  // Four plugins in the narrowest window, and that window at 125% zoom: Needs you keeps room for
  // three rows, and Plugins keeps its heading and Add plugin.
  ["?agents=v2&work=1&plugins=4", [960, 600], "check-sidebar-panes.ts", "checkNeedsYouRoom()"],
  ["?agents=v2&work=1&plugins=4", [768, 480], "check-sidebar-panes.ts", "checkNeedsYouRoom()"],
  // The sidebar narrows to the resize edge's minimum, with a long section heading, in both engines:
  // WebKit's wider built-in field width once held it at 383 px.
  ["?agents=v2&work=1&plugins=4", [960, 600], "check-sidebar-width.ts", "checkSidebarWidth()"],
  ["?agents=v2&work=1&plugins=4", [960, 600], "check-sidebar-width.ts", "checkSidebarWidth()", undefined, "webkit"],
  ["?agents=v2&work=1&plugins=4", [960, 600], "check-sidebar-panes.ts", "checkNeedsYouRoom()", undefined, "webkit"],
  // Opening a plugin's page, Logs, or Settings from the keyboard leaves the focus in what opened.
  ["?agents=v2&work=1", [1440, 900], "check-plugin-focus.ts", "checkPluginFocus('iframe.plugin-frame')", keyboardOpens.needsYouRow],
  ["?agents=v2&work=1", [1440, 900], "check-plugin-focus.ts", "checkPluginFocus('iframe.plugin-frame')", keyboardOpens.pluginName],
  ["?agents=v2&work=1", [1440, 900], "check-plugin-focus.ts", "checkPluginFocus('iframe.plugin-frame')", keyboardOpens.palette],
  ["?agents=v2&work=1", [1440, 900], "check-plugin-focus.ts", "checkPluginFocus('[role=tab][aria-selected=true]')", keyboardOpens.settings],
  ["?agents=v2&work=1", [1440, 900], "check-plugin-focus.ts", "checkPluginFocus('[role=tab][aria-selected=true]')", keyboardOpens.logs],
  ["?agents=v2&work=1", [1440, 900], "check-plugin-focus.ts", "checkPluginFocus('iframe.plugin-frame')", keyboardOpens.pluginName, "webkit"],
  // The submit confirmation's preview wraps, in the narrowest window and wide.
  ["?agents=confirm", [960, 600], "check-preview-wrap.ts", "checkPreviewWrap()", showPreview],
  ["?agents=confirm", [1440, 900], "check-preview-wrap.ts", "checkPreviewWrap()", showPreview],
  ["?composer=send&thinking=controls&context=controls", [1440, 900], "check-context-budget-layout.ts", "checkContextBudgetLayout()", openRing],
  ["?composer=send&thinking=controls&context=controls", [768, 480], "check-context-budget-layout.ts", "checkContextBudgetLayout()", openRing],
  ["?thinking=controls", [1440, 900], "check-thinking-layout.ts", "checkThinkingLayout()", openPicker],
  ["?thinking=controls", [768, 480], "check-thinking-layout.ts", "checkThinkingLayout()", openPicker],
  // Auto naming the longest last turn, the longest mode chip, an unavailable provider's long
  // diagnostic, and the context ring, at 1024 × 768 and the narrowest window (960 × 600, and
  // 768 × 480, its content at 125% zoom), where the provider select once grew to its longest option
  // and covered Send: Send, the ring, and the picker each stay visible.
  ["?composer=send&labels=long&profile=usageBalance", [1024, 768], "check-composer-layout.ts", "checkComposerLayout()"],
  ["?composer=send&labels=long&profile=usageBalance", [960, 600], "check-composer-layout.ts", "checkComposerLayout()"],
  ["?composer=send&labels=long&profile=usageBalance", [768, 480], "check-composer-layout.ts", "checkComposerLayout()"],
  // The same with no context reported yet: the ring is empty, and still visible.
  ["?composer=send&labels=long&profile=usageBalance&ring=empty", [1024, 768], "check-composer-layout.ts", "checkComposerLayout({ emptyRing: true })"],
  ["?composer=send&labels=long&profile=usageBalance&ring=empty", [960, 600], "check-composer-layout.ts", "checkComposerLayout({ emptyRing: true })"],
  ["?composer=send&labels=long&profile=usageBalance&ring=empty", [768, 480], "check-composer-layout.ts", "checkComposerLayout({ emptyRing: true })"],
  // With long titles, a long repo heading, and Archived open in the narrowest window, each text
  // an ellipsis cuts shows the whole of it when pointed at.
  ["?labels=long&work=1&agents=v2&plugins=4&archived=1", [960, 600], "check-truncation.ts", "checkTruncation()", openArchived],
  // One h1, and no heading more than one level below the one before it: in a chat with the
  // inspector open, in Settings, and in a plugin's Settings.
  ["?chat=approval", [1440, 900], "check-headings.ts", "checkHeadings()", showInspector],
  ["?keys=missing&cloud=connected", [1440, 900], "check-headings.ts", "checkHeadings()", openSettings("light")],
  ["?agents=v2&work=1", [1440, 900], "check-headings.ts", "checkHeadings()", keyboardOpens.settings],
  // Settings: General first, the cloud instance's one row, and the marks of jobs whose provider has
  // no key or needs sign-in, in light and dark, wide and in the narrowest window, with the cloud set
  // up and not.
  ...["light", "dark"].flatMap((scheme) => [
    ["?keys=missing", [1440, 900], "check-settings-layout.ts", "checkSettingsLayout({ marks: true })", openSettings(scheme)],
    ["?keys=missing&cloud=connected", [960, 600], "check-settings-layout.ts", "checkSettingsLayout({ marks: true })", openSettings(scheme)],
    ["?signin=needed", [960, 600], "check-settings-layout.ts", "checkSettingsLayout({ marks: true })", checkForSignIn(scheme)],
  ]),
];

/** Opens "Archived · N" at the bottom of All work. */
async function openArchived(page) {
  await page.getByRole("button", { name: /^Archived · / }).click();
  await page.getByRole("list", { name: "Archived" }).waitFor();
}

/** Waits for the submit confirmation's preview. */
async function showPreview(page) {
  await page.locator(".plugin-preview").first().waitFor();
}

/** Opens Chats · no folder and expands the selected root's child, so three generations show. */
async function expandTree(page) {
  await openChats(page);
  await page.getByRole("button", { name: "Expand Synthetic child 0" }).click();
  await page.locator('[role="treeitem"][aria-level="3"]').first().waitFor();
}

const started = Date.now();
// A free port, named up front: Vite's client would open its WebSocket on port 0, which WebKit refuses.
const port = await new Promise((resolve) => {
  const probe = net.createServer().listen(0, "localhost", () => {
    const { port: free } = probe.address();
    probe.close(() => resolve(free));
  });
});
const server = await createServer({ logLevel: "error", server: { port, strictPort: false } });
await server.listen();
const base = new URL("tests/browser/layout.html", server.resolvedUrls.local[0]).href;
const browser = await chromium.launch({ channel: "chrome" });
const webkitBrowser = checks.some((check) => check[5] === "webkit") ? await webkit.launch().catch(() => null) : null;
let failed = false;

async function run([query, [width, height], module, call, setup, engine]) {
  const label = `${module} ${call} ${query} ${width}x${height}${setup?.name ? ` after ${setup.name}` : ""}${engine ? ` ${engine}` : ""}`;
  const engineBrowser = engine === "webkit" ? webkitBrowser : browser;
  if (!engineBrowser) return `skip ${label}: Playwright's WebKit isn't installed`;
  const page = await engineBrowser.newPage({ viewport: { width, height } });
  page.setDefaultTimeout(15_000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  let outcome;
  let reported;
  try {
    await page.goto(base + query);
    await page.locator(".app-shell").waitFor();
    await setup?.(page);
    await page.evaluate(`import("/tests/browser/${module}").then((check) => check.${call})`);
    if (errors.length) throw new Error(`page errors: ${errors.join(" | ")}`);
    outcome = null;
  } catch (error) {
    outcome = String(error.message).split("\n")[0].slice(0, 400);
    reported = /"failures":(\[[^\]]*\])/.exec(error.message)?.[1];
  }
  await page.close();
  const known = knownFailures[call];
  if (outcome === null && known) {
    failed = true;
    return `FAIL ${label}: passes now; remove it from knownFailures`;
  }
  if (outcome === null) return `ok   ${label}`;
  if (known && reported === JSON.stringify(known.failures)) return `KNOWN ${label}: ${known.reason}`;
  failed = true;
  return `FAIL ${label}: ${outcome}`;
}

// A few pages at a time: each check spends most of its time waiting on the page.
const lines = new Array(checks.length);
let next = 0;
await Promise.all(Array.from({ length: 4 }, async () => {
  while (next < checks.length) {
    const index = next++;
    lines[index] = await run(checks[index]);
  }
}));
for (const line of lines) console.log(line);
await browser.close();
await webkitBrowser?.close();
await server.close();
console.log(`${checks.length} checks in ${((Date.now() - started) / 1000).toFixed(1)} s`);
process.exit(failed ? 1 : 0);
