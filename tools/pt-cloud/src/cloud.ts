// What `deploy`, `find`, `snapshot`, `replace`, `delete` and `snapshot-delete` ask CoreWeave, over
// the few `SandboxClient` calls they use, which tests replace with a stand-in.

import { setTimeout as sleep } from "node:timers/promises";

import type { HttpsEndpointStatus, Sandbox, SandboxClient, SandboxRunOptions, ServiceUrl } from "@coreweave/cwsandbox";

/** The calls `deploy`, `find`, `snapshot`, `replace`, `delete` and `snapshot-delete` make. */
export type Client = Pick<SandboxClient, "create" | "listAll" | "fromId" | "deleteSnapshot">;

/** A sandbox to start: everything about the service comes from the caller. */
export interface DeployOptions {
  /** The image, whose own entrypoint and command start the service. */
  image: string;
  tag: string;
  /** The port the service listens on, published as an open HTTPS endpoint. */
  port: number;
  /** The folder CoreWeave's file-system snapshots capture. */
  data: string;
  /** Forge secrets, by name, set as environment variables of the same names. */
  secrets: string[];
  /** The hostnames the sandbox may reach over HTTPS. */
  egress: string[];
}

/** A running sandbox and its HTTPS endpoint. */
export interface Found {
  sandbox_id: string;
  url: string;
}

/** The Forge secret store, which resolves a personal secret before a team secret of its name. */
export const SECRET_STORE = "wandb";
/** CoreWeave's longest lifetime, 30 days. Left out, a sandbox would end after 10 minutes. */
export const MAX_LIFETIME_SECONDS = 30 * 24 * 60 * 60;
/**
 * How long the endpoint lets one request run, CoreWeave's most: 900 s rather than the default
 * 15 s. A WebSocket that exchanged messages every 10 s outlived both.
 */
export const REQUEST_TIMEOUT_SECONDS = 900;
/** How long `deploy` waits for the sandbox to run: pulling a large image takes minutes. */
export const START_WAIT_MS = 10 * 60 * 1000;

/** How long `replace` waits for its successor's health check to pass, and how often it checks. */
export interface HealthWait {
  waitMs: number;
  everyMs: number;
}
export const HEALTH_WAIT: HealthWait = { waitMs: 5 * 60 * 1000, everyMs: 5 * 1000 };
/** The environment variable naming the snapshot a successor's data folder was restored from. */
export const RESTORED_FROM_VARIABLE = "RESTORED_FROM_SNAPSHOT";

/** What `replace` reports as soon as it exists, before it ends. */
export interface Reports {
  snapshot?: (snapshotId: string) => void;
  successor?: (sandboxId: string) => void;
}

/**
 * The options `deploy` creates the sandbox with, its data folder restored from a snapshot when
 * given one, which `RESTORED_FROM_VARIABLE` then names.
 */
export function runOptions(options: DeployOptions, restoreFromSnapshotId?: string): SandboxRunOptions {
  return {
    // One container with no command runs the image's own entrypoint; `containerImage` would run
    // CoreWeave's keep-alive command instead.
    containers: [
      {
        image: options.image,
        secrets: options.secrets.map((name) => ({ store: SECRET_STORE, name })),
        ...(restoreFromSnapshotId === undefined
          ? {}
          : { environmentVariables: { [RESTORED_FROM_VARIABLE]: restoreFromSnapshotId } }),
      },
    ],
    fileSystemSnapshot: { mountPath: options.data, ...(restoreFromSnapshotId === undefined ? {} : { restoreFromSnapshotId }) },
    services: [
      {
        name: "https",
        port: options.port,
        visibility: "public",
        // Open: the service checks its own credential on every request.
        endpoint: { kind: "https", auth: "open", requestTimeoutSeconds: REQUEST_TIMEOUT_SECONDS },
      },
    ],
    network: { egress: options.egress.map((host) => ({ dnsName: host })) },
    tags: [options.tag],
    maxLifetimeSeconds: MAX_LIFETIME_SECONDS,
  };
}

/**
 * Starts the sandbox and waits until it runs. The SDK stops one that doesn't run within
 * `START_WAIT_MS`, so a failed deploy leaves nothing behind.
 */
export async function deploy(client: Client, options: DeployOptions): Promise<Found> {
  const sandbox = await client.create({ ...runOptions(options), timeoutMs: START_WAIT_MS });
  return { sandbox_id: sandbox.sandboxId, url: await assignedUrl(sandbox, options.port) };
}

/** Snapshots the sandbox's data folder, its file-system snapshot mount, and answers the snapshot's ID. */
export async function snapshot(client: Client, sandboxId: string): Promise<string> {
  return (await (await client.fromId(sandboxId)).snapshot()).snapshotId;
}

/**
 * Snapshots `from`'s data folder, starts a successor as `deploy` does with its data folder restored
 * from that snapshot, and waits until the successor's health check passes. `from` keeps running.
 *
 * The check runs `curl` inside the successor against `http://127.0.0.1:PORT/health`, not its HTTPS
 * endpoint: the caller may be `from` itself, whose egress reaches only the hosts it names, and
 * CoreWeave doesn't promise the endpoints' domain. A successor that never passes is deleted, so
 * `find` never picks it. `reports` hears the snapshot's and the successor's IDs as soon as each
 * exists, so a caller that stops this before it ends can delete the successor itself, and one whose
 * replacement fails can record the snapshot.
 */
export async function replace(
  client: Client,
  from: string,
  options: DeployOptions,
  health: HealthWait = HEALTH_WAIT,
  reports: Reports = {},
): Promise<Found> {
  const snapshotId = await snapshot(client, from);
  reports.snapshot?.(snapshotId);
  const successor = await client.create({ ...runOptions(options, snapshotId), timeoutMs: START_WAIT_MS });
  try {
    reports.successor?.(successor.sandboxId);
    const url = await assignedUrl(successor, options.port);
    await healthy(successor, options.port, health);
    return { sandbox_id: successor.sandboxId, url };
  } catch (error) {
    const deleted = await successor.delete({ missingOk: true }).then(
      () => "it was deleted",
      (failure: unknown) => `deleting it failed too: ${message(failure)}`,
    );
    throw new Error(`successor ${successor.sandboxId} from snapshot ${snapshotId}: ${message(error)}; ${deleted}`);
  }
}

/** Deletes the sandbox, which may have stopped already. */
export async function remove(client: Client, sandboxId: string): Promise<void> {
  await (await client.fromId(sandboxId)).delete({ missingOk: true });
}

/** Deletes the snapshot, which may be gone already. */
export async function removeSnapshot(client: Client, snapshotId: string): Promise<void> {
  await client.deleteSnapshot(snapshotId, { missingOk: true });
}

/** The HTTPS URL CoreWeave assigned the sandbox on `port`, from its handle or else from `inspect`. */
async function assignedUrl(sandbox: Sandbox, port: number): Promise<string> {
  const url = endpointUrl(sandbox, port) ?? endpointUrl(await sandbox.inspect(), port);
  if (url === undefined) {
    throw new Error(`sandbox ${sandbox.sandboxId} runs, but CoreWeave gave it no HTTPS endpoint on port ${port}`);
  }
  return url;
}

/** Runs the health check in `sandbox` every `health.everyMs` until it passes, or throws after `health.waitMs`. */
async function healthy(sandbox: Sandbox, port: number, health: HealthWait): Promise<void> {
  const check = ["curl", "--silent", "--fail", "--max-time", "5", "--output", "/dev/null", `http://127.0.0.1:${port}/health`];
  const deadline = Date.now() + health.waitMs;
  for (;;) {
    const ran = await sandbox.exec(check, { timeoutMs: 15_000 }).catch(() => undefined);
    if (ran?.exitCode === 0) return;
    if (Date.now() >= deadline) throw new Error(`its health check didn't pass within ${health.waitMs / 1000} s`);
    await sleep(health.everyMs);
  }
}

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * The running sandbox tagged `tag`, newest first when more than one runs (a successor starting
 * while its predecessor stops), or undefined when none runs. Throws when the one found has no
 * HTTPS endpoint.
 */
export async function find(client: Client, tag: string): Promise<Found | undefined> {
  const running = (await client.listAll({ tags: [tag] }))
    .filter((sandbox) => sandbox.status === "running" && sandbox.tags.includes(tag))
    .sort((a, b) => (b.createdAt?.getTime() ?? 0) - (a.createdAt?.getTime() ?? 0));
  const newest = running[0];
  if (newest === undefined) return undefined;
  const url = endpointUrl(newest);
  if (url === undefined) throw new Error(`sandbox ${newest.sandboxId} runs, but has no HTTPS endpoint`);
  return { sandbox_id: newest.sandboxId, url };
}

interface Endpoints {
  readonly serviceEndpoints?: readonly HttpsEndpointStatus[] | undefined;
  readonly serviceUrls?: readonly ServiceUrl[] | undefined;
}

/** The HTTPS URL CoreWeave assigned, on `port` when given; undefined before it assigns one. */
function endpointUrl(sandbox: Endpoints, port?: number): string | undefined {
  const onPort = (entry: { port: number; url: string }) => entry.url !== "" && (port === undefined || entry.port === port);
  return (
    sandbox.serviceEndpoints?.find((entry) => entry.kind === "https" && onPort(entry))?.url ??
    sandbox.serviceUrls?.find(onPort)?.url
  );
}
