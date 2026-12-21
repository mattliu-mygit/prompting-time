import { describe, expect, it } from "vitest";

import { type DeployOptions, MAX_LIFETIME_SECONDS, START_WAIT_MS, deploy, find } from "../src/cloud.js";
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
