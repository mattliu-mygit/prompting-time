// What `deploy` and `find` ask CoreWeave, over the few `SandboxClient` calls they use, which tests
// replace with a stand-in.

import type { HttpsEndpointStatus, SandboxClient, SandboxRunOptions, ServiceUrl } from "@coreweave/cwsandbox";

/** The calls `deploy` and `find` make. */
export type Client = Pick<SandboxClient, "create" | "listAll">;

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

/** The options `deploy` creates the sandbox with. */
export function runOptions(options: DeployOptions): SandboxRunOptions {
  return {
    // One container with no command runs the image's own entrypoint; `containerImage` would run
    // CoreWeave's keep-alive command instead.
    containers: [
      {
        image: options.image,
        secrets: options.secrets.map((name) => ({ store: SECRET_STORE, name })),
      },
    ],
    fileSystemSnapshot: { mountPath: options.data },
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
  const url = endpointUrl(sandbox, options.port) ?? endpointUrl(await sandbox.inspect(), options.port);
  if (url === undefined) {
    throw new Error(
      `sandbox ${sandbox.sandboxId} runs, but CoreWeave gave it no HTTPS endpoint on port ${options.port}`,
    );
  }
  return { sandbox_id: sandbox.sandboxId, url };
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
