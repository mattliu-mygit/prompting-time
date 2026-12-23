import type { PluginNeed } from "../../bridge/types";

/**
 * What allowing `need` lets the plugin `title` do, as a risk, and what keeps it in bounds: the
 * install dialog lists each, and the plugin's Access list names each grant by its risk.
 */
export function needRisk(need: PluginNeed, title: string): { risk: string; detail: string } {
  switch (need) {
    case "machine_storage":
      return {
        risk: `${title} can see and remove files anywhere on this cloud machine, except Prompting Time's secrets and database.`,
        detail: "If it picks the wrong items it could delete your work there. It removes only what you confirm in Prompting Time, and never Prompting Time's secrets, database, or sockets.",
      };
    case "forge_key":
      return {
        risk: `${title} can use your Forge key.`,
        detail: "It runs jobs on your W&B account and spends your usage.",
      };
  }
}
