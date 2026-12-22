// `pt-cloud`'s commands. Each prints one JSON object on stdout and answers its exit code: 0, 1
// when it fails, 2 for a usage error, and 3 when `find` finds nothing running.

import { writeFileSync } from "node:fs";
import type { Writable } from "node:stream";

import { type Client, type DeployOptions, type HealthWait, deploy, find, remove, removeSnapshot, replace, snapshot } from "./cloud.js";
import { type Run, forgeKey } from "./key.js";

export interface Io {
  stdout: Writable;
  stderr: Writable;
  env: Record<string, string | undefined>;
}

export interface Deps {
  /** The SDK client for a Forge API key. */
  connect: (key: string) => Client;
  run: Run;
  /** `replace`'s wait for the successor's health check; CoreWeave's when left out. */
  health?: HealthWait;
}

export const NONE_RUNNING = 3;

const USAGE = `usage: pt-cloud deploy --image REF --tag TAG --port PORT --data DIR [--secret NAME]... [--egress HOST]...
       pt-cloud find --tag TAG
       pt-cloud snapshot --sandbox ID
       pt-cloud replace --from ID --image REF --tag TAG --port PORT --data DIR [--secret NAME]... [--egress HOST]...
                        [--snapshot-file PATH] [--successor-file PATH]
       pt-cloud delete --sandbox ID
       pt-cloud snapshot-delete --snapshot ID
`;

class Usage extends Error {}

export async function cli(args: string[], io: Io, deps: Deps): Promise<number> {
  const client = () => deps.connect(forgeKey(io.env, deps.run));
  try {
    const [command, ...rest] = args;
    switch (command) {
      case "deploy": {
        const options = deployOptions(flags(rest, ["image", "tag", "port", "data"], ["secret", "egress"]));
        answer(io, await deploy(client(), options));
        return 0;
      }
      case "find": {
        const tag = checkTag(flags(rest, ["tag"], []).single.tag!);
        const found = await find(client(), tag);
        if (found === undefined) {
          io.stderr.write(`pt-cloud: no sandbox tagged ${tag} is running\n`);
          return NONE_RUNNING;
        }
        answer(io, found);
        return 0;
      }
      case "snapshot": {
        const sandbox = flags(rest, ["sandbox"], []).single.sandbox!;
        answer(io, { snapshot_id: await snapshot(client(), sandbox) });
        return 0;
      }
      case "replace": {
        const parsed = flags(rest, ["from", "image", "tag", "port", "data"], ["secret", "egress"], ["snapshot-file", "successor-file"]);
        // Each written at once, so it's there even when this process is killed before `replace` ends.
        const report = (flag: string) => (id: string) => {
          const file = parsed.single[flag];
          if (file !== undefined) writeFileSync(file, `${id}\n`);
        };
        const reports = { snapshot: report("snapshot-file"), successor: report("successor-file") };
        answer(io, await replace(client(), parsed.single.from!, deployOptions(parsed), deps.health, reports));
        return 0;
      }
      case "delete": {
        const sandbox = flags(rest, ["sandbox"], []).single.sandbox!;
        await remove(client(), sandbox);
        answer(io, { deleted: sandbox });
        return 0;
      }
      case "snapshot-delete": {
        const id = flags(rest, ["snapshot"], []).single.snapshot!;
        await removeSnapshot(client(), id);
        answer(io, { deleted: id });
        return 0;
      }
      case "help":
      case "--help":
      case "-h":
        io.stdout.write(USAGE);
        return 0;
      default:
        throw new Usage(command === undefined ? "no command" : `unknown command ${command}`);
    }
  } catch (error) {
    if (error instanceof Usage) {
      io.stderr.write(`pt-cloud: ${error.message}\n${USAGE}`);
      return 2;
    }
    // Only the error's own message: what an SDK error carries beside it may echo the request.
    io.stderr.write(`pt-cloud: ${error instanceof Error ? error.message : String(error)}\n`);
    return 1;
  }
}

function answer(io: Io, value: object): void {
  io.stdout.write(`${JSON.stringify(value)}\n`);
}

interface Flags {
  single: Record<string, string>;
  repeated: Record<string, string[]>;
}

/**
 * `--NAME VALUE` pairs: each of `single` exactly once, each of `optional` at most once, each of
 * `repeated` any number of times.
 */
function flags(args: string[], single: string[], repeated: string[], optional: string[] = []): Flags {
  const parsed: Flags = { single: {}, repeated: Object.fromEntries(repeated.map((name) => [name, []])) };
  for (let i = 0; i < args.length; i++) {
    const arg = args[i]!;
    const name = arg.startsWith("--") ? arg.slice(2) : undefined;
    if (name === undefined || (!single.includes(name) && !optional.includes(name) && !repeated.includes(name))) {
      throw new Usage(name === undefined ? `unexpected argument ${arg}` : `unknown flag ${arg}`);
    }
    const value = args[++i];
    // A flag where its value should be is a value forgotten, not one starting "--".
    if (value === undefined || value === "" || value.startsWith("--")) throw new Usage(`${arg} needs a value`);
    if (repeated.includes(name)) {
      parsed.repeated[name]!.push(value);
    } else if (parsed.single[name] !== undefined) {
      throw new Usage(`${arg} is given twice`);
    } else {
      parsed.single[name] = value;
    }
  }
  const missing = single.filter((name) => parsed.single[name] === undefined);
  if (missing.length > 0) throw new Usage(`missing ${missing.map((name) => `--${name}`).join(", ")}`);
  return parsed;
}

function deployOptions({ single, repeated }: Flags): DeployOptions {
  const port = Number(single.port);
  if (!/^\d+$/.test(single.port!) || port < 1 || port > 65535) {
    throw new Usage(`--port ${single.port} isn't a port number`);
  }
  const data = single.data!;
  const parts = data.split("/");
  // "//" is the root too.
  if (!data.startsWith("/") || parts.every((part) => part === "") || parts.some((part) => part === "." || part === "..")) {
    throw new Usage(`--data ${data} isn't an absolute folder other than /`);
  }
  for (const name of repeated.secret!) {
    if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) throw new Usage(`--secret ${name} isn't an environment variable name`);
  }
  for (const host of repeated.egress!) {
    if (!/^(\*\.)?([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+[a-z0-9]([a-z0-9-]*[a-z0-9])?$/i.test(host)) {
      throw new Usage(`--egress ${host} isn't a hostname`);
    }
  }
  return {
    image: single.image!,
    tag: checkTag(single.tag!),
    port,
    data,
    secrets: repeated.secret!,
    egress: repeated.egress!,
  };
}

function checkTag(tag: string): string {
  if (!/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(tag)) throw new Usage(`--tag ${tag} isn't a tag`);
  return tag;
}
