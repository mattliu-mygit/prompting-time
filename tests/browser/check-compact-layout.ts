// Browser geometry, not jsdom: run on an idle root conversation at 100% zoom.
export function checkCompactLayout() {
  function required(selector: string) {
    const element = document.querySelector<HTMLElement>(selector);
    if (!element) throw new Error(`Missing ${selector}`);
    return element;
  }
  const header = required(".app-toolbar").getBoundingClientRect();
  const timeline = required(".sc-thread-scroll").getBoundingClientRect();
  const composer = required(".composer").getBoundingClientRect();
  // What the idle composer shows; Composer help's content takes no space while it is closed.
  const composerParts = [...required(".sc-composer-form").children].filter((part) => part.getBoundingClientRect().height > 0);
  const input = getComputedStyle(required(".sc-composer-field"));
  const controls = [...required(".app-toolbar").querySelectorAll<HTMLElement>("button")];
  const measurements = {
    headerHeight: header.height,
    timelineTop: timeline.top,
    timelineHeight: timeline.height,
    composerHeight: composer.height,
    composerParts: composerParts.map((part) => part.className),
    composerBottom: composer.bottom,
    inputFont: input.fontSize,
    horizontalOverflow: document.documentElement.scrollWidth > innerWidth,
    verticalOverflow: document.documentElement.scrollHeight > innerHeight,
    headerTargets: controls.map(element => element.getBoundingClientRect().height),
  };
  const failures: string[] = [];
  if (header.height < 48 || header.height > 56) failures.push("header must occupy one 48–56px row");
  if (timeline.top > 72) failures.push("root timeline starts too far below the header");
  if (composerParts.length !== 2 || !composerParts[0].matches(".sc-composer-field") || !composerParts[1].matches(".sc-composer-actions")) {
    failures.push("idle composer should have only field and footer");
  }
  if (measurements.inputFont !== "16px") failures.push("input typography changed");
  // Sigil's small control height, controls.height-sm in @sigil-ui/presets' default preset.
  if (measurements.headerTargets.some(height => height < 29.5)) failures.push("header targets shrank below 30px");
  if (composer.bottom > innerHeight + 1 || measurements.horizontalOverflow || measurements.verticalOverflow) failures.push("layout escapes the window");
  if (failures.length) throw new Error(JSON.stringify({ failures, measurements }));
  return measurements;
}

export function checkComposerHelpLayout() {
  const help = document.querySelector<HTMLElement>(".composer-help-content");
  const toggle = document.querySelector<HTMLElement>(".composer-help");
  if (!help || toggle?.getAttribute("aria-expanded") !== "true" || help.hidden) {
    throw new Error("Open Composer help before checking its layout");
  }
  const footerControls = [...document.querySelectorAll<HTMLElement>(".sc-composer-actions button, .sc-composer-actions select")];
  const helpTop = help.getBoundingClientRect().top;
  const footerBottom = Math.max(...footerControls.map(element => element.getBoundingClientRect().bottom));
  if (helpTop < footerBottom) throw new Error(JSON.stringify({ helpTop, footerBottom }));
  return { helpTop, footerBottom };
}

/** With a notice up, such as a row action's refusal or a confirmed action's progress: it must not cover the composer's or a save bar's controls. */
export function checkNoticePlacement() {
  const notice = document.querySelector<HTMLElement>(".app-notice");
  if (!notice) throw new Error("Show a notice before checking its placement");
  const box = notice.getBoundingClientRect();
  const covered = [...document.querySelectorAll<HTMLElement>(".composer button, .composer select, .plugin-save-bar button")].filter((element) => {
    const rect = element.getBoundingClientRect();
    return rect.width > 0 && Math.min(box.right, rect.right) - Math.max(box.left, rect.left) > 1
      && Math.min(box.bottom, rect.bottom) - Math.max(box.top, rect.top) > 1;
  });
  const outside = box.left < 0 || box.right > innerWidth || box.bottom > innerHeight;
  if (covered.length || outside) throw new Error(JSON.stringify({ covered: covered.map((element) => element.textContent || element.getAttribute("aria-label")), outside }));
  return { top: box.top, right: innerWidth - box.right, width: box.width };
}
