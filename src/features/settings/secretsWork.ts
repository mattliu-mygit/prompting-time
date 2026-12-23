import { createEffect, createSignal, onCleanup, untrack, type Accessor } from "solid-js";
import type { SecretActions } from "../../app/store";
import type { CloudStatus, SecretRow, SecretSource, SecretsView } from "../../bridge/types";
import type { PluginGroup, StatusV2Work } from "../agents/statusV2";

/** The name Needs you knows the cloud's secrets by, in a plugin's place; no plugin's name has a capital. */
export const SECRETS = "Secrets";

/** Whether a connected Mac makes the source's value: a command's output or a Keychain item. */
export const runsOnMac = (source: SecretSource) => source.kind === "mac_command" || source.kind === "mac_keychain";

/** Why a secret needs Matt, or null: stale, failing, or due with a source only a Mac makes that this Mac hasn't approved. */
export function secretNeed(row: SecretRow): string | null {
  if (row.status === "failing") return `${row.name}'s refresh failed`;
  if (row.status === "stale") return `${row.name} is stale`;
  if (row.status === "due" && row.approvedHere === false) return `Approve to refresh ${row.name}`;
  return null;
}

/**
 * Needs you's group of the cloud's secrets: a row per stale or failing secret, and "Approve to
 * refresh" for a due one only a Mac makes that this Mac hasn't approved. Each opens Settings.
 */
export function withSecrets(work: StatusV2Work, view: SecretsView | null): StatusV2Work {
  const items = (view?.rows ?? []).flatMap((row) => {
    const title = secretNeed(row);
    if (title === null) return [];
    return [{
      id: row.name, group: "secrets", title, detail: row.error, dot: row.status === "failing" ? "error" as const : "attention" as const,
      project: null, updated_at: `${row.status} ${row.savedAt ?? ""} ${row.error ?? ""}`, route: "/", actions: [],
    }];
  });
  if (items.length === 0) return work;
  const group: PluginGroup = { plugin: SECRETS, pluginTitle: "Settings", group: { id: "secrets", title: "Cloud secret", needsYou: true, order: 0 }, label: "Cloud secrets", items };
  return { ...work, needsYou: [group, ...work.needsYou] };
}

/** The cloud's secrets while it's connected, listed again each time they change; null otherwise, or while they can't be listed. */
export function createSecretsView(actions: Pick<SecretActions, "listSecrets" | "onSecretsChange">, cloud: Accessor<CloudStatus>): Accessor<SecretsView | null> {
  const [view, setView] = createSignal<SecretsView | null>(null);
  const load = (status: CloudStatus) => {
    if (status !== "connected") setView(null);
    else actions.listSecrets().then(setView, () => setView(null));
  };
  createEffect(cloud, load);
  onCleanup(actions.onSecretsChange(() => load(untrack(cloud))));
  return view;
}
