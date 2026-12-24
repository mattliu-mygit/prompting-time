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
        risk: "Your W&B API key: this plugin can create sandboxes billed to you, and read and change your Forge secrets and anything else your W&B account can.",
        detail: `On the cloud instance, ${title}'s commands get the key set in Settings → Execution as WANDB_API_KEY. Allowing it or removing access restarts ${title}.`,
      };
  }
}
