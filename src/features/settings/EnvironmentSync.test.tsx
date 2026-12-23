import { fireEvent, screen, within } from "@testing-library/dom";
import { describe, expect, it, vi } from "vitest";
import type { EnvironmentActions } from "../../app/store";
import { BridgeError } from "../../bridge/api";
import type { CloudStatus, EnvironmentFileCopy, EnvironmentSyncReport } from "../../bridge/types";
import { axeViolations, render } from "../../test/render";
import { EnvironmentSync } from "./EnvironmentSync";

const CHANGED = '{"image": "registry.example.com/invented-other:2"}';
const GADGETS = '{"image": "registry.example.com/invented:1", "setup_secrets": [{"name": "INVENTED_NPM_TOKEN", "command": ["invented-cli"]}]}';
const NPM_TOKEN = { name: "INVENTED_NPM_TOKEN", fix: "sign in with invented-cli login" };
const images = { defaultImage: "registry.example.com/invented-default:1", imagesByOwner: { "example-org": "registry.example.com/invented-org:2" } };

function report(): EnvironmentSyncReport {
  return {
    files: [
      { repository: "example-org/widgets", outcome: { kind: "synced", replaced: false } },
      { repository: "example-org/gizmos", outcome: { kind: "unchanged" } },
      {
        repository: "example-org/gadgets",
        outcome: {
          kind: "refused",
          reason: "its setup secrets INVENTED_NPM_TOKEN (command invented-cli) come from this Mac.",
          forgeSecrets: ["INVENTED_NPM_TOKEN"],
          without: [NPM_TOKEN],
          text: GADGETS,
        },
      },
      {
        repository: "someone/doohickeys",
        outcome: {
          kind: "differs",
          text: CHANGED,
          replaces: "invented-cloud-hash",
          changes: [{ key: "image", before: '"registry.example.com/invented:1"', after: '"registry.example.com/invented-other:2"' }],
        },
      },
    ],
    images,
  };
}

function renderSync(cloud: CloudStatus = "connected") {
  const actions = {
    syncEnvironmentFiles: vi.fn(async () => report()),
    replaceEnvironmentFiles: vi.fn<(files: EnvironmentFileCopy[]) => Promise<EnvironmentSyncReport>>(async () => ({
      files: [{ repository: "someone/doohickeys", outcome: { kind: "synced", replaced: true } }],
      images,
    })),
    manageEnvironmentSecrets: vi.fn<(file: EnvironmentFileCopy, names: string[]) => Promise<EnvironmentSyncReport>>(async () => ({
      files: [{ repository: "example-org/gadgets", outcome: { kind: "synced", replaced: false } }],
      images,
    })),
  } satisfies EnvironmentActions;
  render(() => <EnvironmentSync actions={actions} cloud={cloud} />);
  return actions;
}

const row = (repository: string) => within(screen.getByRole("listitem", { name: repository }));

describe("EnvironmentSync", () => {
  it("reports each file synced, unchanged, refused with the secrets to save in Forge, or differing, and the images proposals use", async () => {
    const actions = renderSync();
    fireEvent.click(screen.getByRole("button", { name: "Sync environment files" }));
    expect(await screen.findByText("Synced 1 file. 1 unchanged. 1 refused. 1 differs from the cloud's.")).toBeInTheDocument();
    expect(row("example-org/widgets").getByText("Synced")).toBeInTheDocument();
    expect(row("example-org/gizmos").getByText("Unchanged")).toBeInTheDocument();
    expect(row("example-org/gadgets").getByText(/^Refused: its setup secrets INVENTED_NPM_TOKEN/)).toBeInTheDocument();
    expect(row("example-org/gadgets").getByText("Save as Forge secrets: INVENTED_NPM_TOKEN.")).toBeInTheDocument();
    const changes = within(screen.getByRole("list", { name: "What changes in someone/doohickeys" }));
    expect(changes.getByRole("listitem")).toHaveTextContent('image: "registry.example.com/invented:1" → "registry.example.com/invented-other:2"');
    expect(screen.getByText(
      "Files the cloud proposes start from registry.example.com/invented-default:1. example-org's repos: registry.example.com/invented-org:2. Each image must contain claude, codex and git.",
    )).toBeInTheDocument();
    expect(actions.replaceEnvironmentFiles).not.toHaveBeenCalled();
    expect(await axeViolations()).toEqual([]);
  });

  it("replaces the cloud's differing file with this Mac's copy only once confirmed, naming the cloud's file", async () => {
    const actions = renderSync();
    fireEvent.click(screen.getByRole("button", { name: "Sync environment files" }));
    fireEvent.click(await screen.findByRole("button", { name: "Replace 1 file" }));
    expect(await screen.findByText("Replaced the cloud's")).toBeInTheDocument();
    expect(actions.replaceEnvironmentFiles).toHaveBeenCalledWith([{ repository: "someone/doohickeys", text: CHANGED, replaces: "invented-cloud-hash", without: [] }]);
    expect(screen.getByText("Synced 2 files. 1 unchanged. 1 refused.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Replace 1 file" })).toBeNull();
  });

  it("syncs a refused file without the setup secrets the cloud can't have only once chosen, and says what its setup then skips", async () => {
    const actions = renderSync();
    fireEvent.click(screen.getByRole("button", { name: "Sync environment files" }));
    const gadgets = () => row("example-org/gadgets");
    const skips = "the cloud's setup runs without INVENTED_NPM_TOKEN, so whatever in it needs it is skipped or fails.";
    await screen.findByRole("listitem", { name: "example-org/gadgets" });
    expect(gadgets().getByText(`Or sync it without them: ${skips}`)).toBeInTheDocument();
    expect(gadgets().getByRole("listitem")).toHaveTextContent("INVENTED_NPM_TOKEN: sign in with invented-cli login");
    expect(row("example-org/widgets").queryByRole("button", { name: "Sync without these secrets" })).toBeNull();
    expect(actions.replaceEnvironmentFiles).not.toHaveBeenCalled();
    actions.replaceEnvironmentFiles.mockResolvedValueOnce({
      files: [{ repository: "example-org/gadgets", outcome: { kind: "synced", replaced: false, without: [NPM_TOKEN] } }],
      images,
    });
    fireEvent.click(gadgets().getByRole("button", { name: "Sync without these secrets" }));
    expect(await gadgets().findByText(`The cloud's copy goes without them: ${skips}`)).toBeInTheDocument();
    expect(actions.replaceEnvironmentFiles).toHaveBeenCalledWith([{ repository: "example-org/gadgets", text: GADGETS, without: ["INVENTED_NPM_TOKEN"] }]);
    expect(gadgets().getByText("Synced")).toBeInTheDocument();
    expect(gadgets().getByRole("listitem")).toHaveTextContent("INVENTED_NPM_TOKEN: sign in with invented-cli login");
    expect(gadgets().queryByRole("button", { name: "Sync without these secrets" })).toBeNull();
    expect(screen.getByText("Synced 2 files. 1 unchanged. 1 differs from the cloud's.")).toBeInTheDocument();
    expect(await axeViolations()).toEqual([]);
  });

  it("manages a refused file's Mac-only secrets here once chosen, and syncs the file naming them", async () => {
    const actions = renderSync();
    fireEvent.click(screen.getByRole("button", { name: "Sync environment files" }));
    await screen.findByRole("listitem", { name: "example-org/gadgets" });
    expect(actions.manageEnvironmentSecrets).not.toHaveBeenCalled();
    fireEvent.click(row("example-org/gadgets").getByRole("button", { name: "Manage it here" }));
    expect(await row("example-org/gadgets").findByText("Synced")).toBeInTheDocument();
    expect(actions.manageEnvironmentSecrets).toHaveBeenCalledWith({ repository: "example-org/gadgets", text: GADGETS, without: [] }, ["INVENTED_NPM_TOKEN"]);
    expect(row("example-org/gadgets").queryByRole("button", { name: "Manage it here" })).toBeNull();
    expect(actions.replaceEnvironmentFiles).not.toHaveBeenCalled();
  });

  it("says an unchanged file's cloud copy goes without the secrets it dropped", async () => {
    const actions = renderSync();
    actions.syncEnvironmentFiles.mockResolvedValueOnce({
      files: [{ repository: "example-org/gadgets", outcome: { kind: "unchanged", without: [{ name: "INVENTED_NPM_TOKEN", fix: null }] } }],
      images,
    });
    fireEvent.click(screen.getByRole("button", { name: "Sync environment files" }));
    await screen.findByRole("listitem", { name: "example-org/gadgets" });
    expect(row("example-org/gadgets").getByText("Unchanged")).toBeInTheDocument();
    expect(row("example-org/gadgets").getByText("The cloud's copy goes without them: the cloud's setup runs without INVENTED_NPM_TOKEN, so whatever in it needs it is skipped or fails.")).toBeInTheDocument();
    expect(row("example-org/gadgets").queryByRole("listitem")).toBeNull();
  });

  it("keeps the cloud's differing file, and says why a sync failed", async () => {
    const actions = renderSync();
    fireEvent.click(screen.getByRole("button", { name: "Sync environment files" }));
    fireEvent.click(await screen.findByRole("button", { name: "Keep the cloud's" }));
    expect(await screen.findByText("Kept the cloud's 1 file.")).toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "someone/doohickeys" })).toBeNull();
    expect(actions.replaceEnvironmentFiles).not.toHaveBeenCalled();
    actions.syncEnvironmentFiles.mockRejectedValueOnce(new BridgeError("cloud-unreachable", "The cloud instance didn't answer.", "Try again once it's back."));
    fireEvent.click(screen.getByRole("button", { name: "Sync environment files" }));
    expect(await screen.findByText("The cloud instance didn't answer. Try again once it's back.")).toBeInTheDocument();
  });

  it("can't sync without a cloud instance", () => {
    renderSync("off");
    expect(screen.getByRole("button", { name: "Sync environment files" })).toBeDisabled();
  });
});
