// Run against the invented composer fixture with the composer's picker open.
export function checkThinkingLayout() {
  const composer = document.querySelector<HTMLElement>(".composer");
  if (!composer) throw new Error("Missing composer");
  const picker = composer.querySelector<HTMLElement>('.sc-composer-toolbar-end button[aria-haspopup="menu"]');
  if (!picker) throw new Error("Missing the composer's picker");
  const menu = composer.querySelector<HTMLElement>(".sc-agent-menu");
  if (!menu || menu.hidden) throw new Error("Open the picker before checking the thinking layout");
  const effort = [...menu.querySelectorAll<HTMLElement>('[role="group"]')]
    .find(group => group.querySelector(".sc-agent-menu-label")?.textContent === "Effort");
  if (!effort) throw new Error("Missing the picker's Effort line");
  const efforts = [...effort.querySelectorAll<HTMLElement>('[role="menuitemradio"]')].map(item => item.textContent?.trim());
  for (const expected of ["Auto", "Provider default", "Low", "Medium", "High"]) {
    if (!efforts.includes(expected)) throw new Error(`Missing effort: ${expected}`);
  }
  const targets = [...composer.querySelectorAll<HTMLElement>(".sc-composer-bar button")]
    .filter(element => element.getBoundingClientRect().width > 0);
  const bounds = composer.getBoundingClientRect();
  const outside = targets.filter(element => {
    const rect = element.getBoundingClientRect();
    return rect.left < bounds.left - 1 || rect.right > bounds.right + 1
      || rect.top < bounds.top - 1 || rect.bottom > bounds.bottom + 1;
  });
  const overlaps = targets.flatMap((element, index) => targets.slice(index + 1).filter(other => {
    const first = element.getBoundingClientRect();
    const second = other.getBoundingClientRect();
    return Math.min(first.right, second.right) - Math.max(first.left, second.left) > 1
      && Math.min(first.bottom, second.bottom) - Math.max(first.top, second.top) > 1;
  }));
  const box = menu.getBoundingClientRect();
  const menuOutside = box.left < -1 || box.top < -1 || box.right > innerWidth + 1 || box.bottom > innerHeight + 1;
  const windowOverflow = document.documentElement.scrollWidth > innerWidth
    || document.documentElement.scrollHeight > innerHeight || bounds.bottom > innerHeight + 1;
  if (outside.length || overlaps.length || menuOutside || windowOverflow) {
    throw new Error(JSON.stringify({ outside: outside.length, overlaps: overlaps.length, menuOutside, windowOverflow }));
  }
  return {
    viewport: `${innerWidth}×${innerHeight}`,
    composerHeight: bounds.height,
    controls: targets.length,
    efforts,
  };
}
