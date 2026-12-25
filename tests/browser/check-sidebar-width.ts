// Run in a real browser through Playwright; jsdom cannot measure these bounds. Narrows the sidebar
// to the resize edge's minimum and checks that it narrows that far, as the edge reports, and that
// nothing in it reaches past its right edge: a search field's built-in width or a long section
// heading such as "Chats · example-org/widgets on release" once held it wider (383 px in WebKit).
import { SIDEBAR_WIDTH } from "../../src/app/SidebarResizer";

export async function checkSidebarWidth(width: number = SIDEBAR_WIDTH.min) {
  const pane = document.querySelector<HTMLElement>(".sidebar-pane");
  if (!pane) throw new Error("Missing .sidebar-pane");
  pane.style.setProperty("--sidebar-width", `${width}px`);
  await new Promise(requestAnimationFrame);
  const box = pane.getBoundingClientRect();
  const sticking = [...pane.querySelectorAll<HTMLElement>("*")]
    // The resize edge straddles the border on purpose.
    .filter((element) => !element.closest(".sidebar-resizer") && element.getClientRects().length > 0 && element.getBoundingClientRect().right > box.right + 1)
    .map((element) => `${element.tagName.toLowerCase()}.${element.className}`.slice(0, 80));
  const measurements = { width: box.width, sticking: sticking.slice(0, 5) };
  const failures: string[] = [];
  if (Math.abs(box.width - width) > 1) failures.push(`the sidebar must narrow to ${width}px, not ${box.width}px`);
  if (sticking.length > 0) failures.push("nothing in the sidebar may reach past its right edge");
  if (failures.length) throw new Error(JSON.stringify({ failures, measurements }));
  return measurements;
}
