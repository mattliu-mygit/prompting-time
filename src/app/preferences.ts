import { readStorage, writeStorage } from "solid-ditto";
import type { ProviderId, RoutingProfile } from "../bridge/types";

const RUN_IN_CLOUD_PREFERENCE = "prompting-time.run-in-cloud";

/**
 * The left bar's "Run tasks in the cloud": whether the app is in the cloud instance, which New chat
 * starts on by default. This Mac keeps it; Slack has no switch.
 */
export function readRunInCloud(): boolean {
  return readStorage(RUN_IN_CLOUD_PREFERENCE) === "true";
}

export function saveRunInCloud(on: boolean): void {
  writeStorage(RUN_IN_CLOUD_PREFERENCE, String(on));
}

const COMPOSER_CHOICE_PREFERENCE = "prompting-time.composer-choice";

/**
 * The last choice made in a composer's picker: Auto with the profile it routes by, or a provider
 * and the model chosen for it. A new conversation's composer, and New chat's routing profile,
 * start from it. One for the app, kept on this device.
 */
export type ComposerChoice = { kind: "auto"; profile: RoutingProfile } | { kind: "provider"; provider: ProviderId; model?: string };

const PROFILES: readonly RoutingProfile[] = ["bestFit", "usageBalance"];
const PROVIDERS: readonly ProviderId[] = ["codex", "claude", "devin"];

/** The last composer choice, or null when none was saved or what is saved isn't one. */
export function readComposerChoice(): ComposerChoice | null {
  let saved: unknown;
  try {
    saved = JSON.parse(readStorage(COMPOSER_CHOICE_PREFERENCE) ?? "null");
  } catch {
    return null;
  }
  if (typeof saved !== "object" || saved === null) return null;
  const choice = saved as Record<string, unknown>;
  // An older build's Balanced routed as Best fit does.
  if (choice.kind === "auto" && choice.profile === "balanced") return { kind: "auto", profile: "bestFit" };
  if (choice.kind === "auto" && PROFILES.includes(choice.profile as RoutingProfile)) return { kind: "auto", profile: choice.profile as RoutingProfile };
  if (choice.kind === "provider" && PROVIDERS.includes(choice.provider as ProviderId)) {
    const provider = choice.provider as ProviderId;
    return typeof choice.model === "string" && choice.model ? { kind: "provider", provider, model: choice.model } : { kind: "provider", provider };
  }
  return null;
}

export function saveComposerChoice(choice: ComposerChoice): void {
  writeStorage(COMPOSER_CHOICE_PREFERENCE, JSON.stringify(choice));
}
