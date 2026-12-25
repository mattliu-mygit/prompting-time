import { Match, Show, Switch } from "solid-js";
import { ChevronsLeftIcon, Tabs } from "solid-ditto";
import type { AgentControls, PluginActions, PluginFilesChange, PluginStatusRead } from "../../app/store";
import type { PluginSnapshot } from "../../bridge/types";
import { AgentLog } from "./AgentLog";
import type { AgentTab } from "./agentMenu";
import { PluginSettings } from "./PluginSettings";

const TABS: Array<{ value: AgentTab; label: string }> = [
  { value: "logs", label: "Logs" },
  { value: "settings", label: "Settings" },
];

type Props = {
  plugin: PluginSnapshot;
  status: PluginStatusRead | undefined;
  tab: AgentTab;
  onTab(tab: AgentTab): void;
  /** Why the last control run from the header or the row failed, in the plugin's words. */
  error: string | null;
  actions: PluginActions;
  controls: Pick<AgentControls, "readPluginLog" | "removePluginAccess" | "allowPluginAccess">;
  onPluginFilesChange(listener: (change: PluginFilesChange) => void): () => void;
  /** Back to the plugin's page, which the tabs replaced; the header's ⋯ menu has it too, as Open page. */
  onOpenPage(): void;
};

/**
 * A plugin's Logs and Settings, in tabs, under "Back to the page". The window's header above it
 * holds the plugin's name, its status words, and its ⋯ menu with its controls; what the plugin
 * does, such as its history of jobs, its page shows.
 */
export function AgentScreen(props: Props) {
  return (
    <section class="agent-screen" aria-label={props.plugin.title}>
      <button type="button" class="agent-back" onClick={() => props.onOpenPage()}>
        <ChevronsLeftIcon />
        Back to the page
      </button>
      <Show when={props.error}>{(error) => <p role="alert" class="inline-error plugin-refusal agent-error">{error()}</p>}</Show>
      <Tabs class="agent-tabs" label={props.plugin.title} tabs={TABS} value={props.tab} onChange={(value) => props.onTab(value as AgentTab)}>
        <Switch>
          <Match when={props.tab === "logs"}>
            <AgentLog plugin={props.plugin} readLog={props.controls.readPluginLog} onPluginFilesChange={props.onPluginFilesChange} />
          </Match>
          <Match when={props.tab === "settings"}>
            <PluginSettings plugin={props.plugin} status={props.status} actions={props.actions} onRemoveAccess={(need) => props.controls.removePluginAccess(props.plugin.name, need)} onAllowAccess={(need) => props.controls.allowPluginAccess(props.plugin.name, need)} />
          </Match>
        </Switch>
      </Tabs>
    </section>
  );
}
