import type { RoutingProfile } from "./types";

/** Each way Auto routes, by its name as the interface shows it. */
export const profileNames: Record<RoutingProfile, string> = { bestFit: "Best fit", usageBalance: "Usage balance" };

/** The ways Auto routes, as router.rs chooses, each described by what it does; the composer and New chat offer them. */
export const ROUTING_PROFILES: { value: RoutingProfile; label: string; description: string }[] = [
  { value: "bestFit", label: profileNames.bestFit, description: "Keeps the conversation's AI, else the least used" },
  { value: "usageBalance", label: profileNames.usageBalance, description: "The least used AI each turn" },
];
