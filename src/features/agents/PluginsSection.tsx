import { createUniqueId, For, Show } from "solid-js";
import { BotIcon, EllipsisIcon, Menu, StatusDot, type MenuItem } from "solid-ditto";
import type { PluginsSnapshot, PluginStatusRead } from "../../app/store";
import type { ExecutionSettings, Instance, PluginSnapshot } from "../../bridge/types";
import { CloudIcon } from "../../app/CloudIcon";
import { runsOnProvider } from "../settings/executionFields";
import { agentMenuItems, type AgentAction } from "./agentMenu";
import { describeAgent } from "./status";

export type InstallKind = "release" | "archive" | "upload" | "folder";

/** Why the cloud instance can't run a folder the Mac's picker chooses. */
const MAC_FILES_ONLY = "The cloud instance can't read files on this Mac.";

/**
 * The ways to add a plugin to `instance`, for the Plugins section's Add plugin menu and the
 * palette's commands: a release URL anywhere; an archive on this Mac, which the cloud instance
 * gets uploaded; and a folder on this Mac only for the Mac's instance.
 */
export function installItems(instance: Instance): readonly (MenuItem & { value: InstallKind })[] {
  if (instance === "local") {
    return [
      { value: "release", label: "Install from a release URL…" },
      { value: "archive", label: "Install from a release archive…" },
      { value: "folder", label: "Run a plugin folder in place…" },
    ];
  }
  return [
    { value: "release", label: "Install from a release URL…" },
    { value: "upload", label: "Upload an archive…" },
    { value: "folder", label: "Run a plugin folder in place…", disabled: true, description: MAC_FILES_ONLY },
  ];
}

type Props = {
  plugins: PluginsSnapshot;
  /** The instance whose plugins these are, which decides how Add plugin installs. */
  instance: Instance;
  /** Where the instance's jobs run, for the cloud mark on a plugin whose jobs run on a provider; null while unknown. */
  execution: ExecutionSettings | null;
  /** The plugin whose screen, or page at its home route, the workspace shows. */
  selected: string | null;
  /** The control that runs now for each plugin, by plugin name. */
  pending: Readonly<Record<string, AgentAction>>;
  onSelect(name: string): void;
  onAction(name: string, action: AgentAction): void;
  onInstall(kind: InstallKind): void;
};

/**
 * The sidebar's Plugins section, at its bottom: one row per installed plugin and Add plugin, which
 * opens the install menu. A plugin's items live in its page; only those that need you show in the
 * sidebar, under Needs you.
 */
export function PluginsSection(props: Props) {
  const headingId = createUniqueId();
  return (
    <Show when={props.plugins.loaded}>
      <section class="sidebar-plugins" aria-labelledby={headingId}>
        <h2 id={headingId} class="work-group-heading sidebar-plugins-heading">Plugins</h2>
        <Show when={props.plugins.error}>{(error) => <p class="work-empty" role="alert">{error()}</p>}</Show>
        <Show when={props.plugins.items.length > 0}>
          <ul class="plugin-rows">
            <For each={props.plugins.items} keyed={(plugin) => plugin.name}>
              {(plugin) => (
                <PluginRow
                  plugin={plugin()}
                  cloud={props.execution !== null && runsOnProvider(props.execution, plugin().title)}
                  status={props.plugins.statuses[plugin().name]}
                  selected={props.selected === plugin().name}
                  pending={props.pending[plugin().name] ?? null}
                  onSelect={() => props.onSelect(plugin().name)}
                  onAction={(action) => props.onAction(plugin().name, action)}
                />
              )}
            </For>
          </ul>
        </Show>
        <div class="plugin-add">
          <Menu label="Add plugin" text="Add plugin…" items={installItems(props.instance)} onSelect={(value) => props.onInstall(value as InstallKind)} />
        </div>
      </section>
    </Show>
  );
}

type RowProps = {
  plugin: PluginSnapshot;
  /** Whether any of its jobs runs on a provider, which a quiet cloud after its name says. */
  cloud: boolean;
  status: PluginStatusRead | undefined;
  selected: boolean;
  pending: AgentAction | null;
  onSelect(): void;
  onAction(action: AgentAction): void;
};

/**
 * One plugin: its name, which opens its page at its home route; its status words under it, red
 * while it fails or can't start; and a ⋯ menu with its controls, Settings, and Logs.
 */
function PluginRow(props: RowProps) {
  const statusId = createUniqueId();
  const words = () => describeAgent(props.plugin, props.status);
  return (
    <li class="plugin-row">
      <button
        type="button"
        class="plugin-row-name"
        aria-current={props.selected ? "true" : undefined}
        aria-describedby={statusId}
        onClick={() => props.onSelect()}
      >
        <BotIcon />
        <span title={props.plugin.title}>{props.plugin.title}</span>
        <Show when={props.cloud}>
          <span class="plugin-row-cloud" role="img" aria-label="Jobs run in the cloud"><CloudIcon /></span>
        </Show>
      </button>
      <Menu
        label={`${props.plugin.title} actions`}
        icon={<EllipsisIcon />}
        items={agentMenuItems(props.plugin, props.status, props.pending)}
        onSelect={(value) => props.onAction(value as AgentAction)}
      />
      <p id={statusId} class="plugin-row-status">
        <StatusDot status={words().status} />
        <span>{words().meta}</span>
      </p>
    </li>
  );
}
