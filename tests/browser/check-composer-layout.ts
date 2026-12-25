// Run on the invented composer fixture with Auto on its longest profile label and an unavailable
// provider's long diagnostic (`?composer=send&labels=long&profile=usageBalance`): Send stays in the
// window with nothing over it, and nothing in the composer reaches past its box's right edge.
// This measures real layout only.
export function checkComposerLayout() {
  const composer = document.querySelector<HTMLElement>(".composer");
  if (!composer) throw new Error("Missing composer");
  if (!composer.textContent?.includes("Usage balance")) throw new Error("Choose Auto with the Usage balance profile before checking the composer layout");
  const send = [...composer.querySelectorAll<HTMLElement>("button")]
    .find(button => (button.getAttribute("aria-label") ?? button.textContent?.trim()) === "Send");
  if (!send) throw new Error("Missing Send");
  const failures: string[] = [];
  const sendBox = send.getBoundingClientRect();
  if (sendBox.width === 0 || sendBox.left < 0 || sendBox.top < 0 || sendBox.right > innerWidth || sendBox.bottom > innerHeight) {
    failures.push(`Send outside the window: ${describe(sendBox)}`);
  }
  // Its centre and four points inside its round edge: another control can cover part of it only.
  const points = [[0.5, 0.5], [0.25, 0.25], [0.75, 0.25], [0.25, 0.75], [0.75, 0.75]] as const;
  for (const [x, y] of points) {
    const top = document.elementFromPoint(sendBox.left + sendBox.width * x, sendBox.top + sendBox.height * y);
    if (!top || !send.contains(top)) {
      failures.push(`Send covered at ${x},${y} by ${top ? name(top) : "nothing"}`);
      break;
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
  return { viewport: `${innerWidth}×${innerHeight}`, send: describe(sendBox), box: describe(bounds) };
}

function describe(rect: DOMRect) {
  return `${Math.round(rect.left)},${Math.round(rect.top)} ${Math.round(rect.width)}×${Math.round(rect.height)}`;
}

function name(element: Element) {
  const label = element.getAttribute("aria-label") ?? element.textContent?.trim().slice(0, 30);
  return `${element.tagName.toLowerCase()}${element.className && typeof element.className === "string" ? `.${element.className.trim().split(/\s+/).join(".")}` : ""}${label ? ` "${label}"` : ""}`;
}
