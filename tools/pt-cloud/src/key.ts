// The Forge API key: from `WANDB_API_KEY`, else from the macOS Keychain item eevee's CoreWeave
// provider stores (service `eevee.coreweave`, account `forge-api-key`).

import { type SpawnSyncOptionsWithStringEncoding, spawnSync } from "node:child_process";

/** Runs `command` with `args`; `status` is `null` if it didn't run. */
export type Run = (command: string, args: string[]) => { status: number | null; stdout: string };

const ITEM = ["-s", "eevee.coreweave", "-a", "forge-api-key"];

/**
 * Runs a program to completion in a session of its own. `security` reads a password from the
 * terminal when it has one, so without its own session it could wait there. Node's types leave
 * `detached` out of `spawnSync`'s options, but `spawnSync` honors it.
 */
export const runCommand: Run = (command, args) => {
  const options: SpawnSyncOptionsWithStringEncoding & { detached: boolean } = {
    input: "",
    detached: true,
    encoding: "utf8",
    // A Keychain that asks the user something waits for them; this only stops a hang.
    timeout: 120_000,
  };
  const ran = spawnSync(command, args, options);
  return { status: ran.status, stdout: ran.stdout ?? "" };
};

/** The Forge API key: `WANDB_API_KEY` when set, else the Keychain's. Throws when neither has one. */
export function forgeKey(env: Record<string, string | undefined>, run: Run): string {
  const fromEnv = env.WANDB_API_KEY;
  if (fromEnv !== undefined && fromEnv !== "") return fromEnv;
  const found = run("security", ["find-generic-password", ...ITEM, "-w"]);
  const key = found.stdout.trim();
  if (found.status === 0 && key !== "") return key;
  throw new Error(
    "no Forge API key: set WANDB_API_KEY, or store one in the Keychain with `coreweave-provider set-key`",
  );
}
