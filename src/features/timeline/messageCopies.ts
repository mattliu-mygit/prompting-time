/** The Copy button in each message's author line, not a code block's Copy code. */
const COPY = ".sc-message-header-actions .pt-copy button";

/**
 * Makes the Copy buttons of the messages in `list` one Tab stop rather than one each, so crossing a
 * long timeline by Tab takes one press: Tab reaches the newest message's, or the one used last, and
 * ↑ and ↓ move between them, Home and End to the first and last (a roving tab stop). Ditto's
 * Message owns the buttons, so this sets their tabindex as messages come and go. Returns the
 * cleanup.
 */
export function roveMessageCopies(list: HTMLElement): () => void {
  let current: HTMLElement | null = null;
  const copies = () => [...list.querySelectorAll<HTMLElement>(COPY)];
  const sync = () => {
    const all = copies();
    const stop = current && all.includes(current) ? current : all.at(-1);
    for (const copy of all) copy.tabIndex = copy === stop ? 0 : -1;
  };
  const onFocusIn = (event: FocusEvent) => {
    const target = event.target as HTMLElement;
    if (!target.matches(COPY) || target === current) return;
    current = target;
    sync();
  };
  const onKeyDown = (event: KeyboardEvent) => {
    const target = event.target as HTMLElement;
    if (!target.matches(COPY) || event.altKey || event.ctrlKey || event.metaKey) return;
    const all = copies();
    const index = all.indexOf(target);
    const next = event.key === "ArrowUp" ? all[Math.max(index - 1, 0)]
      : event.key === "ArrowDown" ? all[Math.min(index + 1, all.length - 1)]
        : event.key === "Home" ? all[0]
          : event.key === "End" ? all.at(-1) : undefined;
    if (!next) return;
    event.preventDefault();
    next.focus();
  };
  const observer = new MutationObserver(sync);
  observer.observe(list, { childList: true, subtree: true });
  list.addEventListener("focusin", onFocusIn);
  list.addEventListener("keydown", onKeyDown);
  sync();
  return () => {
    observer.disconnect();
    list.removeEventListener("focusin", onFocusIn);
    list.removeEventListener("keydown", onKeyDown);
  };
}
