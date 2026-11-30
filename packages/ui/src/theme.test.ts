import { defaultPreset } from "@sigil-ui/presets";
import { describe, expect, it } from "vitest";
import { theme, themeCss, themeTs } from "../theme";

const text = "'Katagami Text', system-ui, sans-serif";
const mono = "'Katagami Mono', ui-monospace, monospace";

/** The dotted paths of the leaves that differ between two token objects. */
function changedPaths(before: unknown, after: unknown, path = ""): string[] {
  if (typeof before !== "object" || before === null || typeof after !== "object" || after === null) {
    return Object.is(before, after) ? [] : [path];
  }
  const keys = new Set([...Object.keys(before), ...Object.keys(after)]);
  return [...keys].flatMap((key) =>
    changedPaths((before as Record<string, unknown>)[key], (after as Record<string, unknown>)[key], path ? `${path}.${key}` : key),
  );
}

describe("theme", () => {
  it("matches the committed CSS variables and TypeScript tokens", async () => {
    await expect(themeCss).toMatchFileSnapshot("./theme/sigil.css");
    await expect(themeTs).toMatchFileSnapshot("./theme/tokens.ts");
  });

  it("is light by default, and dark for data-theme=\"dark\" or, without data-theme=\"light\", on a dark system", () => {
    const background = (block: string) => new RegExp(`${block} \\{\\n\\s*--s-background: ([^;]+);`).exec(themeCss)?.[1];
    const light = background(":root");
    const dark = background(':root\\[data-theme="dark"\\]');
    expect(light).toBeDefined();
    expect(dark).toBeDefined();
    expect(dark).not.toBe(light);
    expect(themeCss).toContain(`@media (prefers-color-scheme: dark) {\n  :root:not([data-theme="light"]) {\n    --s-background: ${dark};`);
  });

  it("uses Katagami Text for text and Katagami Mono for code in every font variable", () => {
    const fonts = Object.fromEntries(
      [...themeCss.matchAll(/^\s*(--s-[\w-]*(?:font|family)[\w-]*):\s*([^;]+);/gm)]
        .filter(([, name]) => !/size|weight/.test(name))
        .map(([, name, value]) => [name, value]),
    );
    expect(fonts).toEqual({
      "--s-font-display": text,
      "--s-font-body": text,
      "--s-font-mono": mono,
      "--s-heading-family": text,
      "--s-button-font-family": "inherit",
      "--s-code-font-family": mono,
    });
  });

  it("changes Sigil's default preset only in the fonts, the dark colors, the code colors, and the card border", () => {
    const fonts = ["code.font-family", "typography.font-body", "typography.font-display", "typography.font-mono", "typography.heading-family"];
    const changed = changedPaths(defaultPreset.tokens, theme.tokens);
    expect(changed.filter((path) => !/^colors\.|^code\.(?!font-family)/.test(path)).sort()).toEqual([...fonts, "borders.card-border"].sort());
    // Success, warning, error, and info have one value in Sigil, so they change as a whole.
    expect(changed.filter((path) => path.startsWith("colors.") && !path.endsWith(".dark"))).toEqual([
      "colors.success",
      "colors.warning",
      "colors.error",
      "colors.info",
    ]);
  });

  it("keeps Sigil's light colors", () => {
    // A color that has one value in Sigil, such as success or a code color, becomes light-dark() of
    // Sigil's color and the night one; any other color has a light and a dark value.
    const light = (value: string | { light: string }, sigil: string) =>
      typeof value === "object" ? value.light : value.startsWith(`light-dark(${sigil}, `) ? sigil : value;
    const sigilColors = defaultPreset.tokens.colors as unknown as Record<string, string | { light: string }>;
    for (const [name, value] of Object.entries(theme.tokens.colors as Record<string, string | { light: string }>)) {
      const sigil = sigilColors[name];
      const sigilLight = typeof sigil === "object" ? sigil.light : sigil;
      expect([name, light(value, sigilLight)]).toEqual([name, sigilLight]);
    }
    const sigilCode = defaultPreset.tokens.code as Record<string, string>;
    for (const [name, value] of Object.entries(theme.tokens.code as Record<string, string>)) {
      if (name === "font-family") continue;
      expect([name, light(value, sigilCode[name])]).toEqual([name, sigilCode[name]]);
    }
  });
});
