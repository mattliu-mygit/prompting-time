// A stand-in for the SDK's client, answering `create` and `listAll` with sandbox handles shaped
// like the SDK's as far as `cloud.ts` reads them. No test calls CoreWeave.

import type { GetSandboxResult, Sandbox, SandboxListOptions, SandboxRunOptions } from "@coreweave/cwsandbox";

import type { Client } from "../src/cloud.js";

/** The fields of a sandbox handle `cloud.ts` reads. */
export interface Handle {
  sandboxId: string;
  status?: Sandbox["status"];
  tags?: string[];
  createdAt?: Date;
  serviceEndpoints?: Sandbox["serviceEndpoints"];
  serviceUrls?: Sandbox["serviceUrls"];
  /** What `inspect` answers. */
  inspected?: Partial<GetSandboxResult>;
}

export class StubClient implements Client {
  readonly created: SandboxRunOptions[] = [];
  readonly listed: (SandboxListOptions | undefined)[] = [];
  /** What `create` answers, or the error it throws. */
  createAnswer: Handle | Error = { sandboxId: "sandbox-1" };
  /** What `listAll` answers. */
  sandboxes: Handle[] = [];

  async create(options?: SandboxRunOptions): Promise<Sandbox> {
    this.created.push(options ?? {});
    if (this.createAnswer instanceof Error) throw this.createAnswer;
    return handle({ status: "running", tags: [...(options?.tags ?? [])], ...this.createAnswer });
  }

  async listAll(options?: SandboxListOptions): Promise<readonly Sandbox[]> {
    this.listed.push(options);
    return this.sandboxes.map((sandbox) => handle({ tags: [], ...sandbox }));
  }
}

function handle(fields: Handle): Sandbox {
  const { inspected, ...rest } = fields;
  return {
    ...rest,
    inspect: async () => ({ sandboxId: fields.sandboxId, status: "running", ...inspected }),
  } as unknown as Sandbox;
}

/** An applied open HTTPS endpoint, as CoreWeave echoes it. */
export function endpoint(port: number, url: string) {
  return { kind: "https", auth: "open", name: "https", port, requestTimeoutSeconds: 900, url } as const;
}
