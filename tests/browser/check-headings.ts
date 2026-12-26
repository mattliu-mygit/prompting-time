// Run in a real browser through Playwright, after check-browser.js's setup opens a screen. A screen
// reader lists the headings in document order and jumps between their levels, so the window has one
// h1, the screen's title, and no heading is more than one level below the heading before it: a
// Settings section under the h1 is an h2, and an inspector section under "Inspector" an h3.
export function checkHeadings() {
  const headings = [...document.querySelectorAll<HTMLElement>("h1, h2, h3, h4, h5, h6, [role=heading]")]
    .filter((heading) => heading.getClientRects().length > 0)
    .map((heading) => ({ level: Number(heading.getAttribute("aria-level") ?? heading.tagName.slice(1)), text: heading.textContent?.trim().slice(0, 40) ?? "" }));
  const failures: string[] = [];
  const titles = headings.filter(({ level }) => level === 1);
  if (titles.length !== 1) failures.push(`one h1, not ${titles.length}`);
  headings.forEach((heading, index) => {
    const previous = headings[index - 1];
    if (previous && heading.level > previous.level + 1) failures.push(`"${heading.text}" (h${heading.level}) after "${previous.text}" (h${previous.level})`);
  });
  const measurements = { headings: headings.map(({ level, text }) => `h${level} ${text}`) };
  if (failures.length > 0) throw new Error(JSON.stringify({ failures, measurements }));
  return measurements;
}
