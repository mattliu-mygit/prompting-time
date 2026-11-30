import type { ThemeMode } from "@prompting-time/ui";
import { readPreference, savePreference } from "./preferences";

/** Light or dark as the user chose it in Appearance, or "system" to follow macOS. */
export type ThemeChoice = "system" | ThemeMode;

const THEME_PREFERENCE = "prompting-time.theme";

/** What macOS shows when it is dark. */
export const SYSTEM_DARK = "(prefers-color-scheme: dark)";

/** The user's choice, or "system" until they choose. */
export function readThemeChoice(): ThemeChoice {
  const value = readPreference(THEME_PREFERENCE);
  return value === "light" || value === "dark" ? value : "system";
}

export function saveThemeChoice(choice: ThemeChoice): void {
  savePreference(THEME_PREFERENCE, choice);
}
