// Run on the invented composer fixture with the ring's popover open by Send; this measures real layout, not native settings.
export function checkContextBudgetLayout() {
  const composer = document.querySelector<HTMLElement>(".composer");
  if (!composer) throw new Error("Missing composer");
  const popover = composer.querySelector<HTMLElement>(".sc-context-popover");
  if (!popover || popover.hidden || !popover.getClientRects().length) throw new Error("Open the context ring before checking the context budget layout");
  const line = [...popover.querySelectorAll<HTMLFieldSetElement>("fieldset")]
    .find(group => group.querySelector("legend")?.textContent === "Compacts at");
  if (!line) throw new Error("Missing the ring's Compacts at line");
  const options = [...line.querySelectorAll<HTMLLabelElement>("label")].map(item => item.textContent?.trim());
  for (const expected of ["Default", "200k", "300k", "400k", "500k"]) {
    if (!options.includes(expected)) throw new Error(`Missing Compacts at option: ${expected}`);
  }
  // The picker by Send no longer offers it.
  const picker = [...composer.querySelectorAll<HTMLElement>(".sc-agent-menu .sc-agent-menu-label")].find(label => label.textContent === "Compacts at");
  if (picker) throw new Error("The picker still offers Compacts at");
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
  const box = popover.getBoundingClientRect();
  const popoverOutside = box.left < -1 || box.top < -1 || box.right > innerWidth + 1 || box.bottom > innerHeight + 1;
  // Each size can be clicked where it is drawn: nothing covers its centre.
  const covered = [...line.querySelectorAll<HTMLLabelElement>("label")].filter(label => {
    const rect = label.getBoundingClientRect();
    const top = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
    return !top || !label.contains(top);
  }).map(label => label.textContent?.trim());
  const windowOverflow = document.documentElement.scrollWidth > innerWidth
    || document.documentElement.scrollHeight > innerHeight || bounds.bottom > innerHeight + 1;
  if (outside.length || overlaps.length || popoverOutside || covered.length || windowOverflow) {
    throw new Error(JSON.stringify({ outside: outside.length, overlaps: overlaps.length, popoverOutside, covered, windowOverflow }));
  }
  return { viewport: `${innerWidth}×${innerHeight}`, composerHeight: bounds.height, options };
}
