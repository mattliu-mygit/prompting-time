import { readStorage, writeStorage, type ThemeMode } from "solid-ditto";

/** Light or dark as the user chose it in Appearance, or "system" to follow macOS. */
export type ThemeChoice = "system" | ThemeMode;

const THEME_PREFERENCE = "prompting-time.theme";

/** What macOS shows when it is dark. */
export const SYSTEM_DARK = "(prefers-color-scheme: dark)";

/** The user's choice, or "system" until they choose. */
export function readThemeChoice(): ThemeChoice {
  const value = readStorage(THEME_PREFERENCE);
  return value === "light" || value === "dark" ? value : "system";
}

export function saveThemeChoice(choice: ThemeChoice): void {
  writeStorage(THEME_PREFERENCE, choice);
}
