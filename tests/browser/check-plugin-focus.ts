// Run in a real browser through Playwright: jsdom keeps the focus on an element that hides. After a
// plugin's page, Logs, or Settings opens from the keyboard, as check-browser.js's setups do (Enter
// on a Needs you row or a plugin's name, ⋯ → Settings or Logs, the palette), the focus must be in
// what opened, not left on the page's body when the sidebar folded under it.
export async function checkPluginFocus(selector: string) {
  // The focus moves once the view shows, after the frame Solid draws it in.
  await new Promise((resolve) => setTimeout(resolve, 300));
  const active = document.activeElement;
  const measurements = {
    active: active ? `${active.tagName.toLowerCase()}.${active.className}`.slice(0, 80) : null, selector,
    found: document.querySelector(selector) !== null,
    openMenus: document.querySelectorAll(".pt-menu:not([hidden])").length,
  };
  if (!active || active === document.body || !active.matches(selector)) throw new Error(JSON.stringify({ failures: [`the focus must be on ${selector}`], measurements }));
  return measurements;
}
