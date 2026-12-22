import type { PluginsSnapshot } from "../../app/store";
import { readPreference, savePreference } from "../../app/preferences";
import type { CloudStatus, ConversationSummary, MenuBarAction, MenuBarChat, MenuBarControl, MenuBarSection, UpdateMenuBarRequest } from "../../bridge/types";
import { conversationState } from "../work/AllWork";
import { menuBarButtons, type AgentAction } from "./agentMenu";
import { describeAgent } from "./status";
import { readStatusV2 } from "./statusV2";

/** Whether the user keeps the menu bar extra in the macOS menu bar, which this device remembers. */
const MENU_BAR_PREFERENCE = "prompting-time.menu-bar";

/** On unless the user turned it off. */
export function readMenuBarEnabled(): boolean {
  return readPreference(MENU_BAR_PREFERENCE) !== "off";
}

export function saveMenuBarEnabled(enabled: boolean): void {
  savePreference(MENU_BAR_PREFERENCE, enabled ? "on" : "off");
}

/** How many of the other chats Recent lists. */
const RECENT_CHATS = 5;

const isMenuBarAction = (action: AgentAction): action is MenuBarAction => action === "pause" || action === "resume" || action === "start" || action === "poll";

/**
 * The chats the menu bar extra lists, from the root chats in list order (most recent first): those
 * under the sidebar's Needs you (`waiting`, by ID), those whose row has the dot of a chat that runs
 * (working, queued, or preparing its repo), then the most recent others. Each has its row's status
 * words, says whether it is a cloud task, and whether the sidebar grays it because `cloud` is unreachable.
 */
export function menuBarChats(roots: readonly ConversationSummary[], waiting: readonly string[], cloud: CloudStatus): MenuBarChat[] {
  const chats = roots.filter(({ archived }) => !archived).map((chat): MenuBarChat => {
    const { words, status } = conversationState(chat);
    const section = waiting.includes(chat.id) ? "needsYou" : status === "running" ? "running" : "recent";
    const inCloud = chat.instance === "cloud";
    return { id: chat.id, title: chat.title, state: words, section, cloud: inCloud, offline: inCloud && cloud === "unreachable" };
  });
  const listed = (section: MenuBarSection) => chats.filter((chat) => chat.section === section);
  return [...listed("needsYou"), ...listed("running"), ...listed("recent").slice(0, RECENT_CHATS)];
}

/**
 * What the menu bar extra shows: the chats `menuBarChats` lists; each plugin's status words, as its
 * row in the sidebar's Plugins section shows them, Pause or Resume (Start while stopped) and Poll
 * now with what runs now (`pending`); and how many items need you.
 * An agent whose row is red, because it fails or can't start, puts a dot on the icon, as does an
 * agent whose status format 2 lists a blocker. The extra shows while the user keeps it on and it has
 * a chat or a background agent to list.
 */
export function menuBarRequest(plugins: PluginsSnapshot, pending: Readonly<Record<string, AgentAction>>, needsYou: number, chats: MenuBarChat[], enabled: boolean): UpdateMenuBarRequest {
  const agents = plugins.items.map((plugin) => {
    const status = plugins.statuses[plugin.name];
    const words = describeAgent(plugin, status);
    const blocked = (readStatusV2(plugin, status)?.blockers.length ?? 0) > 0;
    return {
      plugin: plugin.name,
      title: plugin.title,
      status: words.meta,
      alert: words.status === "error" || blocked,
      controls: menuBarButtons(plugin, status, pending[plugin.name] ?? null).flatMap((control): MenuBarControl[] => (
        control && isMenuBarAction(control.action) ? [{ action: control.action, label: control.label, enabled: !control.disabled }] : []
      )),
    };
  });
  return { visible: enabled && (agents.length > 0 || chats.length > 0), chats, agents, needsYou };
}
