// Serves the browser fixture (tests/browser/layout.html) with Vite, opens each scenario in the
// installed Google Chrome, does the clicks its check needs, and runs the check from
// tests/browser/check-*.ts. Prints one line per check and exits 1 when any fails.
// Usage: node scripts/check-browser.js
import { chromium } from "playwright-core";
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

/** [scenario query, viewport, module, call, setup] */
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
];

/** Opens Chats · no folder and expands the selected root's child, so three generations show. */
async function expandTree(page) {
  await openChats(page);
  await page.getByRole("button", { name: "Expand Synthetic child 0" }).click();
  await page.locator('[role="treeitem"][aria-level="3"]').first().waitFor();
}

const started = Date.now();
const server = await createServer({ logLevel: "error", server: { port: 0, strictPort: false } });
await server.listen();
const base = new URL("tests/browser/layout.html", server.resolvedUrls.local[0]).href;
const browser = await chromium.launch({ channel: "chrome" });
let failed = false;

async function run([query, [width, height], module, call, setup]) {
  const page = await browser.newPage({ viewport: { width, height } });
  page.setDefaultTimeout(15_000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  const label = `${module} ${call} ${query} ${width}x${height}`;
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
await server.close();
console.log(`${checks.length} checks in ${((Date.now() - started) / 1000).toFixed(1)} s`);
process.exit(failed ? 1 : 0);
