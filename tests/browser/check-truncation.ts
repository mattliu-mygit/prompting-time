// Run in a real browser through Playwright: jsdom lays nothing out, so it can't tell which text an
// ellipsis cuts. Each piece of text the window cuts with an ellipsis must show the whole of it when
// pointed at, through a title on it or around it, or be named in full by an aria-label.
export function checkTruncation() {
  const cut = [...document.querySelectorAll<HTMLElement>("body *")].filter((element) =>
    element.getClientRects().length > 0 && getComputedStyle(element).textOverflow === "ellipsis" && element.scrollWidth > element.clientWidth + 1);
  const failures = cut.filter((element) => !element.closest("[title]") && !element.hasAttribute("aria-label"))
    .map((element) => `${element.tagName.toLowerCase()}.${[...element.classList].join(".")}: "${element.textContent?.trim().slice(0, 50)}" has no title`);
  const measurements = { cut: cut.length };
  if (failures.length > 0) throw new Error(JSON.stringify({ failures, measurements }));
  return measurements;
}
