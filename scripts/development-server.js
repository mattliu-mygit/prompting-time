import { readFileSync, statSync } from "node:fs";
import { extname, join, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

/**
 * Tauri sends the window's Content Security Policy, from tauri.conf.json, only with the built app.
 * This plugin has the Vite server send it too, so `pnpm tauri dev` and the browser fixture run under
 * it, with what development adds: Vite's reload socket, and the fixture's plugin page, which this
 * server serves.
 *
 * The fixture's plugin pages: /plugin-page/<path> answers with the file at <path> in the folder
 * PROMPTING_TIME_FIXTURE_PAGE names, such as a built Whooper page/dist, and /plugin-page-v2/<path>
 * with the file in tests/browser/plugin-page-v2, the ?agents=v2 fixture's page of page protocol 2;
 * each with the headers the app's pt-plugin:// scheme sends (src-tauri/src/plugin_pages.rs) but its
 * caching, this server standing in for pt-plugin:.
 *
 * @returns {import("vite").Plugin}
 */
export function developmentServer() {
  const config = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8"));
  const pagePolicy = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; worker-src blob:; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; connect-src 'none'; form-action 'none'; base-uri 'none'";
  const pageFolders = {
    "/plugin-page/": process.env.PROMPTING_TIME_FIXTURE_PAGE ? resolve(process.env.PROMPTING_TIME_FIXTURE_PAGE) : null,
    "/plugin-page-v2/": fileURLToPath(new URL("../tests/browser/plugin-page-v2", import.meta.url)),
  };
  const types = {
    ".html": "text/html; charset=utf-8", ".js": "text/javascript; charset=utf-8", ".css": "text/css; charset=utf-8",
    ".json": "application/json", ".svg": "image/svg+xml", ".png": "image/png", ".woff2": "font/woff2", ".wasm": "application/wasm",
  };
  /** Answers one request for a file of the fixture's plugin page served at `prefix`. */
  function servePage(prefix, pathname, response) {
    // Every answer allows the sandboxed frame's origin, "null".
    response.setHeader("Access-Control-Allow-Origin", "null");
    const pageFolder = pageFolders[prefix];
    const file = pageFolder && resolve(join(pageFolder, decodeURIComponent(pathname.slice(prefix.length))));
    if (!file || !file.startsWith(pageFolder + sep) || !statSync(file, { throwIfNoEntry: false })?.isFile()) {
      response.statusCode = 404;
      response.end(pageFolder ? "No such plugin page file." : "Set PROMPTING_TIME_FIXTURE_PAGE to a built plugin page folder.");
      return;
    }
    response.setHeader("Content-Type", types[extname(file)] ?? "application/octet-stream");
    response.setHeader("Content-Security-Policy", pagePolicy);
    response.setHeader("X-Content-Type-Options", "nosniff");
    response.end(readFileSync(file));
  }
  return {
    name: "prompting-time-development-server",
    apply: "serve",
    configureServer(server) {
      // Vite's reload socket listens on the server's own port: 1420 for `pnpm tauri dev`, or the
      // port a browser fixture session starts the server on.
      const directives = { ...config.app.security.csp };
      directives["connect-src"] += ` ws://localhost:${server.config.server.port}`;
      directives["frame-src"] += " 'self'";
      const policy = Object.entries(directives).map(([name, sources]) => `${name} ${sources}`).join("; ");
      server.middlewares.use((request, response, next) => {
        const { pathname } = new URL(request.url ?? "/", "http://localhost");
        const prefix = Object.keys(pageFolders).find((folder) => pathname.startsWith(folder));
        if (prefix) {
          servePage(prefix, pathname, response);
          return;
        }
        response.setHeader("Content-Security-Policy", policy);
        next();
      });
    },
  };
}
