// Run in a real browser through Playwright: jsdom doesn't lay out text. With `?agents=confirm`, the
// submit confirmation's "exactly this" preview must wrap its long lines, such as a comment body, so
// what the user approves reads without scrolling sideways, and the note under it must keep the
// dialog's gap between paragraphs rather than touch the preview's bottom edge.
export function checkPreviewWrap() {
  const previews = [...document.querySelectorAll<HTMLElement>(".plugin-preview")];
  if (previews.length === 0) throw new Error("Missing .plugin-preview");
  const measurements = previews.map((preview) => {
    const note = preview.nextElementSibling;
    return { client: preview.clientWidth, scroll: preview.scrollWidth, noteGap: note ? note.getBoundingClientRect().top - preview.getBoundingClientRect().bottom : null };
  });
  const failures = [
    ...(measurements.some(({ client, scroll }) => scroll > client + 1) ? ["the preview must wrap rather than scroll sideways"] : []),
    ...(measurements.some(({ noteGap }) => noteGap !== null && noteGap < 4) ? ["the note under the preview must keep a gap from it"] : []),
  ];
  if (failures.length) throw new Error(JSON.stringify({ failures, measurements }));
  return measurements;
}
