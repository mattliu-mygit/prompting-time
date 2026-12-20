// Run on chat=density at 100% scale, with no copy feedback currently open.
export function measureMessageDensity() {
  const required = (selector: string) => {
    const element = document.querySelector<HTMLElement>(selector);
    if (!element) throw new Error(`Missing ${selector}`);
    return element;
  };
  const user = required(".sc-message[data-role=\"user\"]");
  const assistant = required(".sc-message[data-role=\"assistant\"]");
  const lifecycle = required(".timeline-activity.lifecycle");
  const copy = required(".sc-message[data-role=\"user\"] button");
  return {
    userHeight: user.getBoundingClientRect().height,
    assistantHeight: assistant.getBoundingClientRect().height,
    lifecycleHeight: lifecycle.getBoundingClientRect().height,
    transcriptHeight: required(".timeline-list").getBoundingClientRect().height,
    messageFont: getComputedStyle(required(".sc-message .pt-markdown")).fontSize,
    messageLineHeight: getComputedStyle(required(".sc-message .pt-markdown")).lineHeight,
    copyWidth: copy.getBoundingClientRect().width,
    copyHeight: copy.getBoundingClientRect().height,
    copyInHeader: user.querySelector("header")?.contains(copy) ?? false,
    overflow: document.documentElement.scrollWidth > innerWidth || document.documentElement.scrollHeight > innerHeight,
  };
}

export function checkMessageDensity() {
  const result = measureMessageDensity();
  const failures: string[] = [];
  // 76px today: 8px padding, the 30px header, a 4px gap, one 26px line, and 8px padding. 80 allows
  // for font rounding but not the last paragraph's 12px margin coming back.
  if (result.userHeight > 80) failures.push("short user message too tall");
  if (result.assistantHeight > 76) failures.push("short assistant message too tall");
  if (result.lifecycleHeight > 28) failures.push("ordinary lifecycle needs one compact line");
  if (result.messageFont !== "16px" || result.messageLineHeight !== "26px") failures.push("message readability changed");
  // A 30px square, Sigil's small control size.
  if (result.copyWidth < 29.5 || result.copyHeight < 29.5 || !result.copyInHeader) failures.push("copy must use an accessible header target");
  if (result.overflow) failures.push("layout escapes viewport");
  if (failures.length) throw new Error(JSON.stringify({ failures, result }));
  return result;
}
