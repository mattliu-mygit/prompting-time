// Run on the invented composer fixture with Auto naming the longest last turn, the longest mode chip,
// an unavailable provider's long diagnostic, and the context ring
// (`?composer=send&labels=long&profile=usageBalance`, and `&ring=empty` for the ring before any
// turn has reported the context, `checkComposerLayout({ emptyRing: true })`): Send, the ring, and
// the picker each stay in the window with nothing over them, and nothing in the composer reaches
// past its box's right edge. This measures real layout only.
export function checkComposerLayout({ emptyRing = false } = {}) {
  const composer = document.querySelector<HTMLElement>(".composer");
  if (!composer) throw new Error("Missing composer");
  const buttons = [...composer.querySelectorAll<HTMLElement>("button")];
  const named = (pattern: RegExp) => buttons.find(button => pattern.test(button.getAttribute("aria-label") ?? button.textContent?.trim() ?? ""));
  const picker = named(/^Agent: /);
  if (!picker?.textContent?.startsWith("Auto · Codex Synthetic")) throw new Error("Open a conversation Auto ran on Codex before checking the composer layout");
  if (!composer.textContent?.includes("Workspace sandbox")) throw new Error("Missing the mode chip");
  const ring = named(emptyRing ? /^Context: no turn has reported yet$/ : /^Context: \d/);
  const failures: string[] = [];
  const shown = { Send: named(/^Send$/), ring, picker };
  const boxes: Record<string, string> = {};
  for (const [label, control] of Object.entries(shown)) {
    if (!control) {
      failures.push(`Missing ${label}`);
      continue;
    }
    const box = control.getBoundingClientRect();
    boxes[label] = describe(box);
    if (box.width === 0 || box.left < 0 || box.top < 0 || box.right > innerWidth || box.bottom > innerHeight) {
      failures.push(`${label} outside the window: ${describe(box)}`);
      continue;
    }
    // Its centre and four points inside its edge: another control can cover part of it only.
    const points = [[0.5, 0.5], [0.25, 0.25], [0.75, 0.25], [0.25, 0.75], [0.75, 0.75]] as const;
    for (const [x, y] of points) {
      const top = document.elementFromPoint(box.left + box.width * x, box.top + box.height * y);
      if (!top || !control.contains(top)) {
        failures.push(`${label} covered at ${x},${y} by ${top ? name(top) : "nothing"}`);
        break;
      }
    }
  }
  const bounds = composer.getBoundingClientRect();
  const past = [...composer.querySelectorAll<HTMLElement>("*")].filter(element => {
    if (element.closest("[hidden]") || !element.getClientRects().length) return false;
    const rect = element.getBoundingClientRect();
    // Visually hidden labels are a clipped pixel; they draw nothing.
    if (rect.width <= 1 && rect.height <= 1) return false;
    return rect.right > bounds.right + 0.5;
  });
  for (const element of past.slice(0, 5)) failures.push(`${name(element)} right ${Math.round(element.getBoundingClientRect().right)} > box ${Math.round(bounds.right)}`);
  if (failures.length) throw new Error(JSON.stringify({ viewport: `${innerWidth}×${innerHeight}`, failures }));
  return { viewport: `${innerWidth}×${innerHeight}`, ...boxes, box: describe(bounds) };
}

function describe(rect: DOMRect) {
  return `${Math.round(rect.left)},${Math.round(rect.top)} ${Math.round(rect.width)}×${Math.round(rect.height)}`;
}

function name(element: Element) {
  const label = element.getAttribute("aria-label") ?? element.textContent?.trim().slice(0, 30);
  return `${element.tagName.toLowerCase()}${element.className && typeof element.className === "string" ? `.${element.className.trim().split(/\s+/).join(".")}` : ""}${label ? ` "${label}"` : ""}`;
}
