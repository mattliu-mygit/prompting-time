// Takes the README's screenshots, docs/images/prompting-time-*-{light,dark}.png, in the installed
// Google Chrome: the browser fixture (tests/browser/layout.html) at 1600 × 1000 and twice the
// pixels, with `?agents=readme`, whose Wooper is answered by the fake host of a Wooper checkout
// and shows that checkout's built page. Everything shown is invented.
// Usage: WOOPER=<Wooper checkout, its page built with `npm ci && npm run build` in page/> node scripts/readme-screenshots.js
import { resolve } from "node:path";
import { chromium } from "playwright-core";
import { createServer } from "vite";

if (!process.env.WOOPER) {
  console.error("Set WOOPER to a Wooper checkout whose page is built (page/dist) and has its node_modules.");
  process.exit(2);
}
const wooper = resolve(process.env.WOOPER);
process.env.PROMPTING_TIME_FIXTURE_PAGE = `${wooper}/page/dist`;

const root = new URL("..", import.meta.url).pathname;
const sidebar = (page) => page.getByRole("complementary", { name: "All work" });
const plugins = (page) => page.getByRole("region", { name: "Plugins" });
/** Opening a plugin folds the sidebar to its rail; this unfolds it, as the README's images show it. */
const unfold = (page) => page.getByRole("button", { name: /^All work/ }).click();

/** [image name, scenario query, what to do before the capture] */
const scenes = [
  ["chat-tools", "?work=1&chat=tools"],
  ["chat-reading", "?work=1&chat=reading"],
  ["wooper-page", "?work=1", async (page) => {
    await sidebar(page).getByText("refactor(cache): separate the cache configuration", { exact: true }).click();
    await unfold(page);
    await page.getByLabel("Wooper's page").contentFrame().getByText("Wooper's draft comment").first().waitFor();
  }],
  ["plugin-settings", "?work=1", async (page) => {
    await plugins(page).getByRole("button", { name: "Wooper actions" }).click();
    await page.getByRole("menuitem", { name: "Settings" }).click();
    await unfold(page);
    await page.getByRole("spinbutton", { name: "Poll every" }).waitFor();
  }],
];

const server = await createServer({
  root,
  logLevel: "error",
  server: { port: 0, strictPort: false, fs: { allow: [root, wooper] } },
});
await server.listen();
const base = new URL("tests/browser/layout.html", server.resolvedUrls.local[0]).href;
// Chrome puts a sandboxed frame in a process of its own, where Playwright's twice-the-pixels
// emulation halves the frame's size; in the page's process the plugin page lays out at its full size.
const browser = await chromium.launch({ channel: "chrome", args: ["--disable-features=IsolateSandboxedIframes"] });
let failed = false;

for (const colorScheme of ["light", "dark"]) {
  for (const [name, query, setup] of scenes) {
    const page = await browser.newPage({ viewport: { width: 1600, height: 1000 }, deviceScaleFactor: 2, colorScheme });
    page.setDefaultTimeout(20_000);
    const errors = [];
    page.on("pageerror", (error) => errors.push(error.message));
    const file = `docs/images/prompting-time-${name}-${colorScheme}.png`;
    try {
      await page.goto(`${base}${query}&agents=readme&wooper=/@fs${wooper}`);
      await page.locator(".app-shell").waitFor();
      await plugins(page).getByText("Can't review · Docker isn't running").waitFor();
      await setup?.(page);
      // Moves the pointer off the rows, so none shows as pointed at, and lets the page's fonts,
      // highlighting, and scrolling settle.
      await page.mouse.move(800, 20);
      await page.waitForTimeout(3000);
      if (errors.length) throw new Error(`page errors: ${errors.join(" | ")}`);
      await page.screenshot({ path: resolve(root, file) });
      console.log(`wrote ${file}`);
    } catch (error) {
      failed = true;
      console.log(`FAIL ${file}: ${String(error.message).split("\n")[0]}`);
    }
    await page.close();
  }
}
await browser.close();
await server.close();
process.exit(failed ? 1 : 0);
