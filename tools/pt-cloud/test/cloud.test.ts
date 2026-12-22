import { describe, expect, it } from "vitest";

import {
  type DeployOptions,
  MAX_LIFETIME_SECONDS,
  RESTORED_FROM_VARIABLE,
  START_WAIT_MS,
  deploy,
  find,
  remove,
  removeSnapshot,
  replace,
  snapshot,
} from "../src/cloud.js";
import { StubClient, endpoint } from "./stub.js";

const OPTIONS: DeployOptions = {
  image: "ghcr.io/example/server:1",
  tag: "example-service",
  port: 8443,
  data: "/data",
  secrets: ["SERVICE_TOKEN", "OTHER_SECRET"],
  egress: ["api.example.com", "*.example.org"],
};

describe("deploy", () => {
  it("creates the sandbox with the endpoint, snapshot mount, secrets and egress it's given", async () => {
    const client = new StubClient();
    client.createAnswer = {
      sandboxId: "sandbox-1",
      serviceEndpoints: [endpoint(8443, "https://abc.example-sandbox.test")],
    };

    const found = await deploy(client, OPTIONS);

    expect(found).toEqual({ sandbox_id: "sandbox-1", url: "https://abc.example-sandbox.test" });
    expect(client.created).toEqual([
      {
        containers: [
          {
            image: "ghcr.io/example/server:1",
            secrets: [
              { store: "wandb", name: "SERVICE_TOKEN" },
              { store: "wandb", name: "OTHER_SECRET" },
            ],
          },
        ],
        fileSystemSnapshot: { mountPath: "/data" },
        services: [
          {
            name: "https",
            port: 8443,
            visibility: "public",
            endpoint: { kind: "https", auth: "open", requestTimeoutSeconds: 900 },
          },
        ],
        network: { egress: [{ dnsName: "api.example.com" }, { dnsName: "*.example.org" }] },
        tags: ["example-service"],
        maxLifetimeSeconds: MAX_LIFETIME_SECONDS,
        timeoutMs: START_WAIT_MS,
      },
    ]);
    // The image's own command runs: no keep-alive command, and no `containerImage`.
    expect(client.created[0]).not.toHaveProperty("containerImage");
    expect(client.created[0]!.containers![0]).not.toHaveProperty("command");
  });

  it("reads the endpoint from inspect when the handle doesn't have it yet", async () => {
    const client = new StubClient();
    client.createAnswer = {
      sandboxId: "sandbox-2",
      inspected: { serviceUrls: [{ name: "https", port: 8443, url: "https://late.example-sandbox.test" }] },
    };
    expect(await deploy(client, OPTIONS)).toEqual({ sandbox_id: "sandbox-2", url: "https://late.example-sandbox.test" });
  });

  it("fails, naming the sandbox, when CoreWeave assigned no endpoint on the port", async () => {
    const client = new StubClient();
    client.createAnswer = { sandboxId: "sandbox-3", serviceEndpoints: [endpoint(9000, "https://other.test")] };
    await expect(deploy(client, OPTIONS)).rejects.toThrow("sandbox sandbox-3 runs, but CoreWeave gave it no HTTPS endpoint on port 8443");
  });

  it("passes on the SDK's failure", async () => {
    const client = new StubClient();
    client.createAnswer = new Error("secret OTHER_SECRET not found");
    await expect(deploy(client, OPTIONS)).rejects.toThrow("secret OTHER_SECRET not found");
  });
});

describe("find", () => {
  it("picks the running sandbox with the tag, the newest when two run", async () => {
    const client = new StubClient();
    client.sandboxes = [
      {
        sandboxId: "old",
        status: "running",
        tags: ["example-service"],
        createdAt: new Date("2026-12-01T00:00:00Z"),
        serviceEndpoints: [endpoint(8443, "https://old.test")],
      },
      {
        sandboxId: "stopping",
        status: "terminating",
        tags: ["example-service"],
        createdAt: new Date("2026-12-20T00:00:00Z"),
        serviceEndpoints: [endpoint(8443, "https://stopping.test")],
      },
      {
        sandboxId: "untagged",
        status: "running",
        tags: ["something-else"],
        createdAt: new Date("2026-12-21T00:00:00Z"),
        serviceEndpoints: [endpoint(8443, "https://untagged.test")],
      },
      {
        sandboxId: "new",
        status: "running",
        tags: ["example-service", "more"],
        createdAt: new Date("2026-12-10T00:00:00Z"),
        serviceUrls: [{ name: "https", port: 8443, url: "https://new.test" }],
      },
    ];

    expect(await find(client, "example-service")).toEqual({ sandbox_id: "new", url: "https://new.test" });
    expect(client.listed).toEqual([{ tags: ["example-service"] }]);
  });

  it("finds nothing when no sandbox with the tag runs", async () => {
    const client = new StubClient();
    client.sandboxes = [{ sandboxId: "done", status: "completed", tags: ["example-service"] }];
    expect(await find(client, "example-service")).toBeUndefined();
  });

  it("fails when the running sandbox has no endpoint", async () => {
    const client = new StubClient();
    client.sandboxes = [{ sandboxId: "bare", status: "running", tags: ["example-service"], serviceEndpoints: [endpoint(8443, "")] }];
    await expect(find(client, "example-service")).rejects.toThrow("sandbox bare runs, but has no HTTPS endpoint");
  });
});

describe("snapshot", () => {
  it("snapshots the sandbox's data folder and answers the snapshot's ID", async () => {
    const client = new StubClient();
    client.sandboxes = [{ sandboxId: "running-1", snapshotAnswer: "snapshot-9" }];
    expect(await snapshot(client, "running-1")).toBe("snapshot-9");
    expect(client.snapshotted).toEqual(["running-1"]);
  });

  it("passes on the SDK's failure", async () => {
    const client = new StubClient();
    client.sandboxes = [{ sandboxId: "running-1", snapshotAnswer: new Error("snapshot failed") }];
    await expect(snapshot(client, "running-1")).rejects.toThrow("snapshot failed");
  });
});

describe("replace", () => {
  const FAST = { waitMs: 50, everyMs: 1 };

  function replacing(exitCodes: number[]) {
    const client = new StubClient();
    client.sandboxes = [{ sandboxId: "old", snapshotAnswer: "snapshot-1" }];
    client.createAnswer = { sandboxId: "new", serviceEndpoints: [endpoint(8443, "https://new.test")], exitCodes };
    return client;
  }

  it("starts a successor restored from a fresh snapshot of the old one, once its health check passes", async () => {
    const client = replacing([7, 22, 0]);

    expect(await replace(client, "old", OPTIONS, FAST)).toEqual({ sandbox_id: "new", url: "https://new.test" });
    expect(client.snapshotted).toEqual(["old"]);
    expect(client.created).toHaveLength(1);
    expect(client.created[0]!.fileSystemSnapshot).toEqual({ mountPath: "/data", restoreFromSnapshotId: "snapshot-1" });
    expect(client.created[0]!.containers![0]!.image).toBe("ghcr.io/example/server:1");
    // The successor learns which snapshot it was restored from, which it keeps until its own replacement.
    expect(client.created[0]!.containers![0]!.environmentVariables).toEqual({ [RESTORED_FROM_VARIABLE]: "snapshot-1" });
    expect(RESTORED_FROM_VARIABLE).toBe("RESTORED_FROM_SNAPSHOT");
    expect(client.executed).toHaveLength(3);
    expect(client.executed[0]).toEqual({
      sandboxId: "new",
      command: ["curl", "--silent", "--fail", "--max-time", "5", "--output", "/dev/null", "http://127.0.0.1:8443/health"],
    });
    // The old sandbox keeps running: the caller ends it.
    expect(client.deleted).toEqual([]);
  });

  it("deletes a successor whose health check never passes, so find can't pick it", async () => {
    const client = replacing([22]);
    await expect(replace(client, "old", OPTIONS, FAST)).rejects.toThrow(
      "successor new from snapshot snapshot-1: its health check didn't pass within 0.05 s; it was deleted",
    );
    expect(client.deleted).toEqual(["new"]);
  });

  it("reports the snapshot before creating the successor, and the successor before its health check", async () => {
    const client = replacing([0]);
    const reported: { id: string; created: number; checks: number }[] = [];
    const report = (id: string) => reported.push({ id, created: client.created.length, checks: client.executed.length });
    await replace(client, "old", OPTIONS, FAST, { snapshot: report, successor: report });
    expect(reported).toEqual([
      { id: "snapshot-1", created: 0, checks: 0 },
      { id: "new", created: 1, checks: 0 },
    ]);
  });

  it("starts nothing when the snapshot fails", async () => {
    const client = replacing([0]);
    client.sandboxes = [{ sandboxId: "old", snapshotAnswer: new Error("snapshot failed") }];
    await expect(replace(client, "old", OPTIONS, FAST)).rejects.toThrow("snapshot failed");
    expect(client.created).toEqual([]);
  });
});

describe("remove", () => {
  it("deletes the sandbox", async () => {
    const client = new StubClient();
    client.sandboxes = [{ sandboxId: "orphan" }];
    await remove(client, "orphan");
    expect(client.deleted).toEqual(["orphan"]);
  });
});

describe("removeSnapshot", () => {
  it("deletes the snapshot, one CoreWeave says is gone included", async () => {
    const client = new StubClient();
    await removeSnapshot(client, "snapshot-7");
    expect(client.deletedSnapshots).toEqual([{ snapshotId: "snapshot-7", options: { missingOk: true } }]);
  });

  it("passes on the SDK's failure", async () => {
    const client = new StubClient();
    client.deleteSnapshotError = new Error("snapshot is still creating");
    await expect(removeSnapshot(client, "snapshot-7")).rejects.toThrow("snapshot is still creating");
  });
});
