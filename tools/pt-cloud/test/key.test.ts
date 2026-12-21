import { describe, expect, it } from "vitest";

import { type Run, forgeKey } from "../src/key.js";

/** A `run` that records each call and answers with `answer`, so no test touches the Keychain. */
function recorder(answer: { status: number | null; stdout: string }) {
  const calls: { command: string; args: string[] }[] = [];
  const run: Run = (command, args) => {
    calls.push({ command, args });
    return answer;
  };
  return { calls, run };
}

describe("forgeKey", () => {
  it("takes WANDB_API_KEY first, else the Keychain item eevee's CoreWeave provider stores", () => {
    const keychain = recorder({ status: 0, stdout: "from-keychain\n" });
    expect(forgeKey({ WANDB_API_KEY: "from-env" }, keychain.run)).toBe("from-env");
    expect(keychain.calls).toEqual([]);

    expect(forgeKey({ WANDB_API_KEY: "" }, keychain.run)).toBe("from-keychain");
    expect(keychain.calls).toEqual([
      { command: "security", args: ["find-generic-password", "-s", "eevee.coreweave", "-a", "forge-api-key", "-w"] },
    ]);
  });

  it("says where to put a key when neither has one", () => {
    // `security` answers 44 when there is no such item, and `null` when it couldn't start.
    for (const status of [44, null]) {
      expect(() => forgeKey({}, recorder({ status, stdout: "" }).run)).toThrow(
        "no Forge API key: set WANDB_API_KEY, or store one in the Keychain with `coreweave-provider set-key`",
      );
    }
  });
});
