// Run on the invented composer fixture with the composer's picker open; this measures real layout, not native settings.
export function checkContextBudgetLayout() {
  const composer = document.querySelector<HTMLElement>(".composer");
  if (!composer) throw new Error("Missing composer");
  const menu = composer.querySelector<HTMLElement>(".sc-agent-menu");
  if (!menu || menu.hidden) throw new Error("Open the picker before checking the context budget layout");
  const line = [...menu.querySelectorAll<HTMLElement>('[role="group"]')]
    .find(group => group.querySelector(".sc-agent-menu-label")?.textContent === "Compacts at");
  if (!line) throw new Error("Missing the picker's Compacts at line");
  const options = [...line.querySelectorAll<HTMLElement>('[role="menuitemradio"]')].map(item => item.textContent?.trim());
  for (const expected of ["Default", "200k", "300k", "400k", "500k"]) {
    if (!options.includes(expected)) throw new Error(`Missing Compacts at option: ${expected}`);
  }
  const controls = [...composer.querySelectorAll<HTMLElement>(".sc-composer-bar button")]
    .filter(element => element.getBoundingClientRect().width > 0);
  const bounds = composer.getBoundingClientRect();
  const outside = controls.filter(element => {
    const rect = element.getBoundingClientRect();
    return rect.left < bounds.left - 1 || rect.right > bounds.right + 1
      || rect.top < bounds.top - 1 || rect.bottom > bounds.bottom + 1;
  });
  const overlaps = controls.flatMap((element, index) => controls.slice(index + 1).filter(other => {
    const a = element.getBoundingClientRect();
    const b = other.getBoundingClientRect();
    return Math.min(a.right, b.right) - Math.max(a.left, b.left) > 1
      && Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top) > 1;
  }));
  const box = menu.getBoundingClientRect();
  const menuOutside = box.left < -1 || box.top < -1 || box.right > innerWidth + 1 || box.bottom > innerHeight + 1;
  const windowOverflow = document.documentElement.scrollWidth > innerWidth
    || document.documentElement.scrollHeight > innerHeight || bounds.bottom > innerHeight + 1;
  if (outside.length || overlaps.length || menuOutside || windowOverflow) {
    throw new Error(JSON.stringify({ outside: outside.length, overlaps: overlaps.length, menuOutside, windowOverflow }));
  }
  return { viewport: `${innerWidth}×${innerHeight}`, composerHeight: bounds.height, options };
}
