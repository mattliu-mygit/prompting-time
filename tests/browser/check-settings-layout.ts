// Run in a real browser through Playwright: jsdom doesn't lay out or compute colours. Settings, in
// light and dark, with the app's theme following the emulated scheme: General's Appearance comes
// first, the cloud instance is one row whose one button stays inside the column, the column doesn't
// scroll sideways, and, with `?keys=missing` or `?signin=needed` once Check has run, the marks of
// jobs whose provider has no key or needs sign-in show their icon and words with enough contrast.
export function checkSettingsLayout({ marks = false } = {}) {
  const required = (selector: string) => {
    const element = document.querySelector<HTMLElement>(selector);
    if (!element) throw new Error(`Missing ${selector}`);
    return element;
  };
  const column = required(".settings-screen .plugin-column");
  const columnBox = column.getBoundingClientRect();
  const headings = [...column.querySelectorAll("h2")].map((heading) => heading.textContent);
  const cloudRow = required('[role="group"][aria-label="Cloud instance"]');
  const cloudButton = cloudRow.querySelector<HTMLElement>("button");
  const buttonBox = cloudButton?.getBoundingClientRect();
  const needs = [...column.querySelectorAll<HTMLElement>(".settings-job-needs")];
  const markMeasurements = needs.map((mark) => {
    const icon = mark.querySelector("svg")?.getBoundingClientRect();
    const words = mark.querySelector("span")!;
    // A sign-in mark's message goes on its own line under the mark.
    const reason = mark.querySelector<HTMLElement>(".settings-job-needs-reason");
    const reasonHeight = reason ? reason.getBoundingClientRect().height + parseFloat(getComputedStyle(mark).rowGap) : 0;
    return {
      iconSize: icon ? [icon.width, icon.height] : null,
      contrast: Math.min(...[words, ...(reason ? [reason] : [])].map((text) => contrast(getComputedStyle(text).color, background(text)))),
      height: mark.getBoundingClientRect().height - reasonHeight,
    };
  });
  const measurements = {
    theme: document.documentElement.getAttribute("data-theme"),
    scheme: matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light",
    headings,
    columnOverflow: column.scrollWidth > column.clientWidth + 1,
    cloudRowHeight: cloudRow.getBoundingClientRect().height,
    cloudButton: buttonBox ? { left: buttonBox.left, right: buttonBox.right, columnRight: columnBox.right } : null,
    cloudMetaContrast: contrast(getComputedStyle(required('[aria-label="Cloud instance"] .plugin-meta')).color, background(cloudRow)),
    marks: markMeasurements,
  };
  const failures = [];
  if (headings[0] !== "General" || headings[1] !== "Where agent work runs") failures.push("Settings must open on General, then where agent work runs");
  if (measurements.theme !== measurements.scheme) failures.push(`the app must follow macOS's ${measurements.scheme} appearance until the user chooses`);
  if (measurements.columnOverflow) failures.push("the Settings column scrolls sideways");
  if (!buttonBox || buttonBox.right > columnBox.right + 1 || buttonBox.left < columnBox.left) failures.push("the cloud row's button must stay inside the column");
  if (measurements.cloudRowHeight > 120) failures.push("the cloud row must stay compact");
  if (measurements.cloudMetaContrast < 4.5) failures.push("the cloud row's status needs 4.5:1 contrast");
  if (marks && needs.length === 0) failures.push("missing the marks of jobs whose provider has no key or needs sign-in");
  if (markMeasurements.some((mark) => !mark.iconSize || mark.iconSize[0] < 12)) failures.push("each mark pairs an icon with its words");
  if (markMeasurements.some((mark) => mark.iconSize && mark.iconSize[0] > 20)) failures.push("a mark's icon must be text-sized");
  if (markMeasurements.some((mark) => mark.height > 48)) failures.push("a mark must stay one line high");
  if (markMeasurements.some((mark) => mark.contrast < 4.5)) failures.push("a mark's words need 4.5:1 contrast");
  if (failures.length) throw new Error(JSON.stringify({ failures, measurements }));
  return measurements;
}

/** The first opaque background behind `element`. */
function background(element: Element): string {
  for (let current: Element | null = element; current; current = current.parentElement) {
    const color = getComputedStyle(current).backgroundColor;
    if (!/rgba\(.*,\s*0\)$/.test(color) && color !== "transparent") return color;
  }
  return "rgb(255, 255, 255)";
}

/** WCAG's contrast ratio of two CSS colours, as getComputedStyle gives them (rgb or color(srgb)). */
function contrast(foreground: string, back: string): number {
  const luminance = (color: string) => {
    const canvas = document.createElement("canvas").getContext("2d")!;
    canvas.fillStyle = color;
    canvas.fillRect(0, 0, 1, 1);
    const [r, g, b] = [...canvas.getImageData(0, 0, 1, 1).data].slice(0, 3).map((value) => {
      const channel = value / 255;
      return channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
  };
  const [light, dark] = [luminance(foreground), luminance(back)].sort((a, b) => b - a);
  return (light! + 0.05) / (dark! + 0.05);
}
