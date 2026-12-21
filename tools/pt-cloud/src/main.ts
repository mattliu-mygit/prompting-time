// The `pt-cloud` program: `cli.ts` over the process's stdio, CoreWeave's SDK, and `security`.

import { format } from "node:util";

import { createSandboxClient } from "@coreweave/cwsandbox/wandb";

import { cli } from "./cli.js";
import { runCommand } from "./key.js";

// stdout carries only the answer; anything the SDK logs goes to stderr.
for (const method of ["log", "info", "debug", "warn"] as const) {
  console[method] = (...args: unknown[]) => void process.stderr.write(`${format(...args)}\n`);
}

cli(
  process.argv.slice(2),
  { stdout: process.stdout, stderr: process.stderr, env: process.env },
  {
    // `env: {}` so the SDK reads nothing else from the environment, such as a W&B entity.
    connect: (key) => createSandboxClient({ apiKey: key, env: {} }),
    run: runCommand,
  },
).then(
  // The SDK's connections would keep Node running; exit once stdout has drained.
  (code) => process.stdout.write("", () => process.exit(code)),
  (error: unknown) => {
    process.stderr.write(`pt-cloud: ${error instanceof Error ? error.message : String(error)}\n`);
    process.exit(1);
  },
);
