import { afterEach, describe, expect, it } from "vitest";
import { applyTheme } from "./index";

afterEach(() => {
  delete document.documentElement.dataset.theme;
});

describe("applyTheme", () => {
  it("sets data-theme on the root element, which the theme's CSS reads", () => {
    expect(document.documentElement).not.toHaveAttribute("data-theme");
    applyTheme("light");
    expect(document.documentElement).toHaveAttribute("data-theme", "light");
    applyTheme("dark");
    expect(document.documentElement).toHaveAttribute("data-theme", "dark");
  });

  it("turns transitions off only while the colors change", () => {
    const root = document.documentElement;
    let changingWhileLaidOut: boolean | null = null;
    const layout = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetHeight")!;
    Object.defineProperty(root, "offsetHeight", {
      configurable: true,
      get() {
        changingWhileLaidOut = root.hasAttribute("data-theme-changing") && root.dataset.theme === "dark";
        return layout.get!.call(root);
      },
    });
    try {
      applyTheme("dark");
    } finally {
      delete (root as { offsetHeight?: number }).offsetHeight;
    }
    expect(changingWhileLaidOut).toBe(true);
    expect(root).not.toHaveAttribute("data-theme-changing");
  });
});
