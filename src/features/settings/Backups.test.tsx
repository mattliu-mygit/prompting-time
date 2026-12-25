import { fireEvent, screen, waitFor, within } from "@testing-library/dom";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { BackupActions } from "../../app/store";
import { BridgeError } from "../../bridge/api";
import type { BackupContents, BackupSummary, CloudStatus, LoadBackupRequest, RestoreBackupRequest, RestoreOutcome } from "../../bridge/types";
import { axeViolations, render } from "../../test/render";
import { Backups, backupDate, restoredLabel } from "./Backups";

const MADE = String(Date.UTC(2026, 11, 20, 18, 50));
const backup: BackupSummary = { id: "backup-1", createdAt: MADE, taskCount: 3 };

function contents(): BackupContents {
  return {
    id: "backup-1",
    createdAt: MADE,
    tasks: [
      { conversationId: "task-new", title: "Invented new task", updatedAt: MADE, copy: "none" },
      { conversationId: "task-same", title: "Invented restored task", updatedAt: MADE, copy: "same" },
      { conversationId: "task-changed", title: "Invented changed task", updatedAt: MADE, copy: "changed" },
    ],
  };
}

function renderBackups(cloud: CloudStatus = "connected", listed: BackupSummary[] = [backup]) {
  const actions = {
    syncWithCloud: vi.fn(async (): Promise<BackupSummary | null> => backup),
    listBackups: vi.fn(async () => listed),
    loadBackup: vi.fn<(request: LoadBackupRequest) => Promise<BackupContents>>(async () => contents()),
    restoreBackup: vi.fn<(request: RestoreBackupRequest) => Promise<RestoreOutcome>>(async () => ({
      tasks: [
        { conversationId: "task-new", title: "Invented new task", result: "restored", localId: "local-1" },
        { conversationId: "task-same", title: "Invented restored task", result: "skipped", localId: null },
      ],
    })),
  } satisfies BackupActions;
  render(() => <Backups actions={actions} cloud={cloud} />);
  return { actions };
}

describe("Backups", () => {
  it("syncs with the cloud and lists the backups by date", async () => {
    const { actions } = renderBackups("connected", []);
    expect(await screen.findByText("No backups on this Mac yet.")).toBeInTheDocument();
    actions.listBackups.mockResolvedValue([backup]);
    fireEvent.click(screen.getByRole("button", { name: "Sync with cloud" }));
    expect(await screen.findByText("Downloaded a backup of 3 tasks.")).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: `Open the backup of ${backupDate(MADE)}` })).toBeInTheDocument();
    expect(actions.syncWithCloud).toHaveBeenCalledOnce();
    expect(await axeViolations()).toEqual([]);
  });

  it("says when no cloud task finished since the last sync, and why a sync failed", async () => {
    const { actions } = renderBackups();
    actions.syncWithCloud.mockResolvedValueOnce(null);
    fireEvent.click(await screen.findByRole("button", { name: "Sync with cloud" }));
    expect(await screen.findByText("No cloud task finished since the last sync.")).toBeInTheDocument();
    actions.syncWithCloud.mockRejectedValueOnce(new BridgeError("damaged", "Part 1 of “Invented task” arrived damaged, so Prompting Time didn't keep it.", "Press Sync with cloud again to fetch it again."));
    fireEvent.click(await screen.findByRole("button", { name: "Sync with cloud" }));
    expect(await screen.findByText(/arrived damaged, so Prompting Time didn't keep it. Press Sync with cloud again/)).toBeInTheDocument();
  });

  it("says it waits for a cloud instance, without Sync with cloud, but still lists this Mac's backups", async () => {
    renderBackups("off");
    expect(await screen.findByRole("button", { name: `Open the backup of ${backupDate(MADE)}` })).toBeInTheDocument();
    expect(screen.getByText("Available once a cloud instance is set up.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Sync with cloud" })).toBeNull();
  });

  it("opens a backup, restores the ticked tasks, and asks keep both or replace only for a changed one", async () => {
    const { actions } = renderBackups();
    fireEvent.click(await screen.findByRole("button", { name: `Open the backup of ${backupDate(MADE)}` }));
    const form = await screen.findByRole("form", { name: `Backup of ${backupDate(MADE)}` });
    expect(within(form).getByText("Already on this Mac")).toBeInTheDocument();
    expect(within(form).getByText("Changed since it was restored here")).toBeInTheDocument();
    const restore = within(form).getByRole("button", { name: "Restore" });
    expect(restore).toBeDisabled();
    fireEvent.click(within(form).getByRole("checkbox", { name: "Invented new task" }));
    fireEvent.click(within(form).getByRole("checkbox", { name: "Invented restored task" }));
    flush();
    expect(within(form).queryByRole("combobox")).not.toBeInTheDocument();
    fireEvent.click(within(form).getByRole("checkbox", { name: "Invented changed task" }));
    flush();
    fireEvent.change(within(form).getByRole("combobox", { name: "A ticked task changed since it was restored" }), { target: { value: "replace" } });
    flush();
    fireEvent.click(restore);
    expect(await screen.findByText("Restored 1 task. Skipped 1, already on this Mac.")).toBeInTheDocument();
    expect(actions.restoreBackup).toHaveBeenCalledWith({ backupId: "backup-1", conversationIds: ["task-new", "task-same", "task-changed"], onChanged: "replace" });
    await waitFor(() => expect(actions.loadBackup).toHaveBeenCalledTimes(2));
  });

  it("says to update Prompting Time for a backup in a newer format", async () => {
    const { actions } = renderBackups();
    actions.loadBackup.mockRejectedValueOnce(new BridgeError("update-required", "This backup was made by a newer Prompting Time (backup format 2).", "Update Prompting Time to restore it."));
    fireEvent.click(await screen.findByRole("button", { name: `Open the backup of ${backupDate(MADE)}` }));
    expect(await screen.findByText("This backup was made by a newer Prompting Time (backup format 2). Update Prompting Time to restore it.")).toBeInTheDocument();
  });

  it("names where a restored chat came from", () => {
    expect(restoredLabel(MADE)).toMatch(/^Restored from cloud, .*2026/);
  });
});
