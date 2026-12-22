// A stand-in for the SDK's client, answering `create`, `listAll` and `fromId` with sandbox handles
// shaped like the SDK's as far as `cloud.ts` reads them, and `deleteSnapshot`. No test calls CoreWeave.

import type { DeleteSnapshotOptions, GetSandboxResult, Sandbox, SandboxListOptions, SandboxRunOptions } from "@coreweave/cwsandbox";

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
  /** The snapshot ID `snapshot` answers, or the error it throws. */
  snapshotAnswer?: string | Error;
  /** The exit code of each command `exec` runs, in turn; the last one repeats. */
  exitCodes?: number[];
}

export class StubClient implements Client {
  readonly created: SandboxRunOptions[] = [];
  readonly listed: (SandboxListOptions | undefined)[] = [];
  readonly adopted: string[] = [];
  readonly snapshotted: string[] = [];
  readonly executed: { sandboxId: string; command: readonly string[] }[] = [];
  readonly deleted: string[] = [];
  readonly deletedSnapshots: { snapshotId: string; options?: DeleteSnapshotOptions }[] = [];
  /** What `create` answers, or the error it throws. */
  createAnswer: Handle | Error = { sandboxId: "sandbox-1" };
  /** What `listAll` answers, and the sandboxes `fromId` adopts. */
  sandboxes: Handle[] = [];
  /** The error `deleteSnapshot` throws, if any. */
  deleteSnapshotError: Error | undefined;

  async create(options?: SandboxRunOptions): Promise<Sandbox> {
    this.created.push(options ?? {});
    if (this.createAnswer instanceof Error) throw this.createAnswer;
    return this.handle({ status: "running", tags: [...(options?.tags ?? [])], ...this.createAnswer });
  }

  async listAll(options?: SandboxListOptions): Promise<readonly Sandbox[]> {
    this.listed.push(options);
    return this.sandboxes.map((sandbox) => this.handle({ tags: [], ...sandbox }));
  }

  async fromId(sandboxId: string): Promise<Sandbox> {
    this.adopted.push(sandboxId);
    const found = this.sandboxes.find((sandbox) => sandbox.sandboxId === sandboxId);
    if (found === undefined) throw new Error(`sandbox ${sandboxId} not found`);
    return this.handle({ tags: [], ...found });
  }

  async deleteSnapshot(snapshotId: string, options?: DeleteSnapshotOptions): Promise<void> {
    this.deletedSnapshots.push({ snapshotId, options });
    if (this.deleteSnapshotError !== undefined) throw this.deleteSnapshotError;
  }

  private handle(fields: Handle): Sandbox {
    const { inspected, snapshotAnswer, exitCodes, ...rest } = fields;
    let runs = 0;
    return {
      ...rest,
      inspect: async () => ({ sandboxId: fields.sandboxId, status: "running", ...inspected }),
      snapshot: async () => {
        this.snapshotted.push(fields.sandboxId);
        if (snapshotAnswer instanceof Error) throw snapshotAnswer;
        return { snapshotId: snapshotAnswer ?? `snapshot-of-${fields.sandboxId}`, state: "ready", trigger: "manual" };
      },
      exec: async (command: readonly string[]) => {
        this.executed.push({ sandboxId: fields.sandboxId, command });
        const codes = exitCodes ?? [0];
        return { exitCode: codes[Math.min(runs++, codes.length - 1)] };
      },
      delete: async () => {
        this.deleted.push(fields.sandboxId);
      },
    } as unknown as Sandbox;
  }
}

/** An applied open HTTPS endpoint, as CoreWeave echoes it. */
export function endpoint(port: number, url: string) {
  return { kind: "https", auth: "open", name: "https", port, requestTimeoutSeconds: 900, url } as const;
}
