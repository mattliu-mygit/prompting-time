// Run in a real browser through Playwright: jsdom doesn't lay out text. With `?agents=confirm`, the
// submit confirmation's "exactly this" preview must wrap its long lines, such as a comment body, so
// what the user approves reads without scrolling sideways.
export function checkPreviewWrap() {
  const previews = [...document.querySelectorAll<HTMLElement>(".plugin-preview")];
  if (previews.length === 0) throw new Error("Missing .plugin-preview");
  const measurements = previews.map((preview) => ({ client: preview.clientWidth, scroll: preview.scrollWidth }));
  const failures = measurements.some(({ client, scroll }) => scroll > client + 1) ? ["the preview must wrap rather than scroll sideways"] : [];
  if (failures.length) throw new Error(JSON.stringify({ failures, measurements }));
  return measurements;
}
