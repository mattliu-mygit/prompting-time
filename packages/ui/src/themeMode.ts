/** Light or dark, as Prompting Time sends it to a plugin's page in its `theme` message. */
export type ThemeMode = "light" | "dark";

/**
 * Shows the page in `mode`: sets `data-theme` on the root element, which src/theme/sigil.css and
 * src/base.css read. Before the first call, the page follows the system's light or dark setting.
 * A plugin page calls it with the `mode` of each `theme` message Prompting Time sends.
 *
 * The colors change at once: transitions, such as a button's background, are off while they change.
 */
export function applyTheme(mode: ThemeMode): void {
  const root = document.documentElement;
  if (root.dataset.theme === mode) return;
  root.toggleAttribute("data-theme-changing", true);
  root.dataset.theme = mode;
  // Reading layout makes the browser apply the new colors now, while transitions are still off.
  void root.offsetHeight;
  root.toggleAttribute("data-theme-changing", false);
}
