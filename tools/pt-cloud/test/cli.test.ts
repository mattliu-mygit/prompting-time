import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PassThrough } from "node:stream";

import { describe, expect, it } from "vitest";

import { NONE_RUNNING, cli } from "../src/cli.js";
import { StubClient, endpoint } from "./stub.js";

/** Runs `pt-cloud <args>` over `client`, with the Forge key from the environment. */
async function run(args: string[], client = new StubClient()) {
  const stdout = new PassThrough();
  const stderr = new PassThrough();
  let out = "";
  let err = "";
  stdout.on("data", (chunk: Buffer) => (out += chunk.toString()));
  stderr.on("data", (chunk: Buffer) => (err += chunk.toString()));
  const keys: string[] = [];
  const code = await cli(
    args,
    { stdout, stderr, env: { WANDB_API_KEY: "test-key" } },
    {
      connect: (key) => {
        keys.push(key);
        return client;
      },
      run: () => ({ status: 44, stdout: "" }),
      health: { waitMs: 50, everyMs: 1 },
    },
  );
  return { code, out, err, keys, client };
}

const DEPLOY = [
  "deploy",
  "--image", "ghcr.io/example/server:1",
  "--tag", "example-service",
  "--port", "8443",
  "--data", "/data",
  "--secret", "SERVICE_TOKEN",
  "--secret", "OTHER_SECRET",
  "--egress", "api.example.com",
  "--egress", "*.example.org",
];

describe("deploy", () => {
  it("prints the new sandbox's id and URL as JSON", async () => {
    const client = new StubClient();
    client.createAnswer = { sandboxId: "sandbox-1", serviceEndpoints: [endpoint(8443, "https://abc.test")] };
    const ran = await run(DEPLOY, client);
    expect(ran).toMatchObject({ code: 0, err: "", keys: ["test-key"] });
    expect(JSON.parse(ran.out)).toEqual({ sandbox_id: "sandbox-1", url: "https://abc.test" });
    const created = client.created[0]!;
    expect(created.containers![0]!.secrets!.map((secret) => secret.name)).toEqual(["SERVICE_TOKEN", "OTHER_SECRET"]);
    expect(created.network!.egress).toEqual([{ dnsName: "api.example.com" }, { dnsName: "*.example.org" }]);
  });

  it("needs no secret or egress", async () => {
    const client = new StubClient();
    client.createAnswer = { sandboxId: "sandbox-1", serviceEndpoints: [endpoint(8443, "https://abc.test")] };
    const ran = await run(DEPLOY.slice(0, 9), client);
    expect(ran.code).toBe(0);
    expect(client.created[0]!.network).toEqual({ egress: [] });
  });

  it("refuses bad arguments before reading the key or calling CoreWeave", async () => {
    for (const [args, message] of [
      [DEPLOY.filter((_, i) => i !== 5 && i !== 6), "missing --port"],
      [[...DEPLOY, "--port", "1"], "--port is given twice"],
      [DEPLOY.map((arg) => (arg === "8443" ? "84x" : arg)), "--port 84x isn't a port number"],
      [DEPLOY.map((arg) => (arg === "/data" ? "data" : arg)), "--data data isn't an absolute folder"],
      [DEPLOY.map((arg) => (arg === "/data" ? "/" : arg)), "--data / isn't an absolute folder"],
      [DEPLOY.map((arg) => (arg === "/data" ? "//" : arg)), "--data // isn't an absolute folder"],
      [DEPLOY.map((arg) => (arg === "OTHER_SECRET" ? "OTHER-SECRET" : arg)), "--secret OTHER-SECRET isn't an environment variable name"],
      [DEPLOY.map((arg) => (arg === "api.example.com" ? "https://api.example.com" : arg)), "isn't a hostname"],
      [[...DEPLOY, "--team", "x"], "unknown flag --team"],
      [[...DEPLOY, "extra"], "unexpected argument extra"],
      [[...DEPLOY, "--secret"], "--secret needs a value"],
      [[...DEPLOY, "--secret", "--egress", "api.example.com"], "--secret needs a value"],
    ] as const) {
      const ran = await run([...args]);
      expect(ran.code, message).toBe(2);
      expect(ran.err).toContain(message);
      expect(ran.err).toContain("usage: pt-cloud deploy");
      expect(ran.out).toBe("");
      expect(ran.keys).toEqual([]);
    }
  });

  it("exits 1 with the SDK's message when CoreWeave refuses", async () => {
    const client = new StubClient();
    client.createAnswer = new Error("quota exceeded");
    const ran = await run(DEPLOY, client);
    expect(ran).toMatchObject({ code: 1, out: "", err: "pt-cloud: quota exceeded\n" });
  });
});

describe("find", () => {
  it("prints the running sandbox's id and URL as JSON", async () => {
    const client = new StubClient();
    client.sandboxes = [
      { sandboxId: "sandbox-9", status: "running", tags: ["example-service"], serviceEndpoints: [endpoint(8443, "https://found.test")] },
    ];
    const ran = await run(["find", "--tag", "example-service"], client);
    expect(ran).toMatchObject({ code: 0, err: "" });
    expect(JSON.parse(ran.out)).toEqual({ sandbox_id: "sandbox-9", url: "https://found.test" });
  });

  it("exits 3, printing nothing on stdout, when none runs", async () => {
    const ran = await run(["find", "--tag", "example-service"]);
    expect(ran).toMatchObject({ code: NONE_RUNNING, out: "", err: "pt-cloud: no sandbox tagged example-service is running\n" });
    expect(NONE_RUNNING).toBe(3);
  });

  it("needs a tag", async () => {
    expect(await run(["find"])).toMatchObject({ code: 2, keys: [] });
    expect(await run(["find", "--tag", "has space"])).toMatchObject({ code: 2, keys: [] });
  });
});

describe("snapshot", () => {
  it("prints the snapshot's id as JSON", async () => {
    const client = new StubClient();
    client.sandboxes = [{ sandboxId: "sandbox-9", snapshotAnswer: "snapshot-3" }];
    const ran = await run(["snapshot", "--sandbox", "sandbox-9"], client);
    expect(ran).toMatchObject({ code: 0, err: "" });
    expect(JSON.parse(ran.out)).toEqual({ snapshot_id: "snapshot-3" });
  });

  it("needs a sandbox", async () => {
    expect(await run(["snapshot"])).toMatchObject({ code: 2, keys: [] });
  });
});

describe("replace", () => {
  const REPLACE = ["replace", "--from", "old", ...DEPLOY.slice(1)];

  it("prints the successor's id and URL as JSON", async () => {
    const client = new StubClient();
    client.sandboxes = [{ sandboxId: "old" }];
    client.createAnswer = { sandboxId: "new", serviceEndpoints: [endpoint(8443, "https://new.test")] };
    const ran = await run(REPLACE, client);
    expect(ran).toMatchObject({ code: 0, err: "" });
    expect(JSON.parse(ran.out)).toEqual({ sandbox_id: "new", url: "https://new.test" });
    expect(client.created[0]!.fileSystemSnapshot).toEqual({ mountPath: "/data", restoreFromSnapshotId: "snapshot-of-old" });
    expect(client.created[0]!.containers![0]!.secrets!.map((secret) => secret.name)).toEqual(["SERVICE_TOKEN", "OTHER_SECRET"]);
  });

  it("refuses bad arguments before reading the key", async () => {
    expect(await run(REPLACE.slice(2))).toMatchObject({ code: 2, keys: [] });
    expect(await run(REPLACE.filter((arg) => arg !== "--image" && arg !== "ghcr.io/example/server:1"))).toMatchObject({ code: 2, keys: [] });
  });

  it("writes the successor's id to --successor-file once it's created", async () => {
    const file = join(mkdtempSync(join(tmpdir(), "pt-cloud-")), "successor");
    const client = new StubClient();
    client.sandboxes = [{ sandboxId: "old" }];
    client.createAnswer = { sandboxId: "new", serviceEndpoints: [endpoint(8443, "https://new.test")], exitCodes: [22] };
    const ran = await run([...REPLACE, "--successor-file", file], client);
    expect(ran.code).toBe(1);
    expect(readFileSync(file, "utf8")).toBe("new\n");
  });

  it("writes the snapshot's id to --snapshot-file once it's taken, even when the replacement then fails", async () => {
    const file = join(mkdtempSync(join(tmpdir(), "pt-cloud-")), "snapshot");
    const client = new StubClient();
    client.sandboxes = [{ sandboxId: "old", snapshotAnswer: "snapshot-5" }];
    client.createAnswer = new Error("quota exceeded");
    const ran = await run([...REPLACE, "--snapshot-file", file], client);
    expect(ran).toMatchObject({ code: 1, err: "pt-cloud: quota exceeded\n" });
    expect(readFileSync(file, "utf8")).toBe("snapshot-5\n");
  });

  it("exits 1 when the successor never passes its health check", async () => {
    const client = new StubClient();
    client.sandboxes = [{ sandboxId: "old" }];
    client.createAnswer = { sandboxId: "new", serviceEndpoints: [endpoint(8443, "https://new.test")], exitCodes: [22] };
    const ran = await run(REPLACE, client);
    expect(ran).toMatchObject({ code: 1, out: "" });
    expect(ran.err).toContain("health check didn't pass");
  });
});

describe("delete", () => {
  it("deletes the sandbox and prints its id as JSON", async () => {
    const client = new StubClient();
    client.sandboxes = [{ sandboxId: "orphan" }];
    const ran = await run(["delete", "--sandbox", "orphan"], client);
    expect(ran).toMatchObject({ code: 0, err: "" });
    expect(JSON.parse(ran.out)).toEqual({ deleted: "orphan" });
    expect(client.deleted).toEqual(["orphan"]);
  });

  it("needs a sandbox", async () => {
    expect(await run(["delete"])).toMatchObject({ code: 2, keys: [] });
  });
});

describe("snapshot-delete", () => {
  it("deletes the snapshot and prints its id as JSON", async () => {
    const client = new StubClient();
    const ran = await run(["snapshot-delete", "--snapshot", "snapshot-3"], client);
    expect(ran).toMatchObject({ code: 0, err: "" });
    expect(JSON.parse(ran.out)).toEqual({ deleted: "snapshot-3" });
    expect(client.deletedSnapshots).toEqual([{ snapshotId: "snapshot-3", options: { missingOk: true } }]);
  });

  it("exits 1 with the SDK's message when CoreWeave refuses", async () => {
    const client = new StubClient();
    client.deleteSnapshotError = new Error("permission denied");
    const ran = await run(["snapshot-delete", "--snapshot", "snapshot-3"], client);
    expect(ran).toMatchObject({ code: 1, out: "", err: "pt-cloud: permission denied\n" });
  });

  it("needs a snapshot", async () => {
    expect(await run(["snapshot-delete"])).toMatchObject({ code: 2, keys: [] });
    expect(await run(["snapshot-delete", "--sandbox", "x"])).toMatchObject({ code: 2, keys: [] });
  });
});

describe("usage", () => {
  it("help prints the usage; anything else is a usage error", async () => {
    expect(await run(["--help"])).toMatchObject({ code: 0 });
    expect((await run(["--help"])).out).toContain("pt-cloud find --tag TAG");
    expect(await run([])).toMatchObject({ code: 2 });
    expect(await run(["snapshot"])).toMatchObject({ code: 2 });
  });
});
