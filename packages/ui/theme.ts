// Prompting Time's theme: Sigil's `default` preset with these overrides: Katagami Text for all text
// and Katagami Mono for code; a night palette for dark mode (warm near-neutral grays, body text at
// 10.1:1 on the background instead of Sigil's 18.9:1, and syntax colors in rose, sage, gold, and
// peach); and a card border that names its color. Light mode keeps Sigil's colors. src/theme.test.ts
// checks that the committed files in src/theme/ equal what this produces; `pnpm --filter
// @prompting-time/ui test -u` rewrites them.
import { compileToCss, compileToTs, mergePresets, type ColorTokens, type DeepPartial } from "@sigil-ui/tokens";
import { defaultPreset } from "@sigil-ui/presets";

const text = "'Katagami Text', system-ui, sans-serif";
const mono = "'Katagami Mono', ui-monospace, monospace";

// The dark palette. Sigil accepts only functional color syntax, so each color is OKLCH, with the hex
// it equals beside it.
const night = {
  background: "oklch(0.2134 0.006 91.6295)", // #1a1916
  surface: "oklch(0.2365 0.0049 67.5895)", // #201e1c
  "surface-elevated": "oklch(0.285 0.0056 91.5701)", // #2b2a27
  "surface-sunken": "oklch(0.1871 0.0043 84.5917)", // #141311
  secondary: "oklch(0.321 0.0054 91.5498)", // #343330
  "secondary-hover": "oklch(0.3714 0.0052 91.528)", // #41403d
  text: "oklch(0.8206 0.0176 76.0879)", // #cbc3b8, 10.1:1 on the background
  "primary-hover": "oklch(0.861 0.0174 76.0961)", // #d8d0c5
  "text-secondary": "oklch(0.712 0.0122 71.8502)", // #a7a19a, 6.9:1
  "text-muted": "oklch(0.6931 0.0101 62.5204)", // #a19b96, 6.4:1
  "text-subtle": "oklch(0.6636 0.0102 62.5095)", // #98928d, 5.7:1
  "text-disabled": "oklch(0.415 0.0098 73.6225)", // #4f4b46
  border: "oklch(0.3787 0.0068 95.2381)", // #43423e
  "border-muted": "oklch(0.3246 0.0071 95.2782)", // #353430
  "border-strong": "oklch(0.4392 0.007 84.5847)", // #54524e
  success: "oklch(0.8291 0.1096 128.2509)", // #b2d587
  warning: "oklch(0.7893 0.1405 70.2513)", // #f3a948
  error: "oklch(0.6991 0.1447 30.8757)", // #ea7865
  // Selection and a diff's modified-file icon: the palette's one cool color, a muted gray-violet.
  info: "oklch(0.7674 0.0347 298.9015)", // #b6afc7
  // A diff's added and deleted line backgrounds come from these two.
  "success-muted": "oklch(0.2896 0.0358 144.5826)", // #203020
  "error-muted": "oklch(0.2694 0.0412 24.8727)", // #381e1c
  "warning-muted": "oklch(0.2838 0.0294 77.255)", // #322819
  "info-muted": "oklch(0.2736 0.0208 301.6276)", // #292530
};

/** `color` with the given opacity, as Sigil writes its own translucent colors. */
const alpha = (color: string, opacity: number) => color.replace(")", ` / ${opacity})`);

const darkColors: Record<string, string> = {
  ...night,
  // The primary button is the body text color on the background: 10.1:1 rather than a white button.
  primary: night.text,
  "primary-muted": alpha(night.text, 0.1),
  "primary-contrast": night.background,
  "secondary-muted": alpha(night.secondary, 0.6),
  accent: night.secondary,
  "accent-hover": night["secondary-hover"],
  "accent-muted": alpha(night.secondary, 0.6),
  "text-inverse": night.background,
  "border-interactive": night["text-secondary"],
  highlight: alpha(night.warning, 0.15),
};

// Each color keeps Sigil's light value and takes the dark one above. Sigil allows only one value for
// success, warning, error, and info, so its dark mode had no red, orange, or green of its own; those
// four become light-dark() of Sigil's color and the night one, as the code colors below do.
const sigilColors = defaultPreset.tokens.colors as unknown as Record<string, string | { light: string }>;
const colors = Object.fromEntries(
  Object.entries(darkColors).map(([name, dark]) => {
    const sigil = sigilColors[name];
    return [name, typeof sigil === "string" ? `light-dark(${sigil}, ${dark})` : { light: sigil.light, dark }];
  }),
) as unknown as DeepPartial<ColorTokens>;

// Sigil's code colors also have one value for both modes. In light-dark(), the page's color-scheme
// (light or dark as data-theme or the system says, in src/base.css) picks which value applies.
const sigilCode = defaultPreset.tokens.code;
const lightDark = (name: keyof typeof sigilCode, dark: string) => `light-dark(${sigilCode[name]}, ${dark})`;

export const theme = mergePresets(
  defaultPreset,
  {
    colors,
    typography: { "font-display": text, "font-body": text, "heading-family": text, "font-mono": mono },
    code: {
      // The preset sets the code font a second time here.
      "font-family": mono,
      "selection-bg": lightDark("selection-bg", "color-mix(in srgb, var(--s-info) 25%, transparent)"),
      "comment-color": lightDark("comment-color", "#a099ad"), // lavender-gray, 6.4:1
      "keyword-color": lightDark("keyword-color", "#e0a5bb"), // rose, 8.6:1
      "string-color": lightDark("string-color", "#a5c6a4"), // sage, 9.4:1
      "number-color": lightDark("number-color", "#e8cd81"), // gold, also types, 11.3:1
      "function-color": lightDark("function-color", "#f2b295"), // peach, 9.7:1
    },
    // Sigil's card border names no color, so it took the text color: a bright white outline.
    borders: { "card-border": "1px solid var(--s-border)" },
  },
  "default-katagami",
);

const generatedNote = "Generated by packages/ui/theme.ts with @sigil-ui/tokens; do not edit.";

// Light colors apply by default. The dark colors apply when the root element says
// data-theme="dark", which applyTheme (src/themeMode.ts) sets, or, while it says neither "light"
// nor "dark", when the system is dark. Sigil emits one selector per block, so the system's dark
// block is the attribute's block again, inside a media query.
const lightCss = compileToCss(theme.tokens, { selector: ":root", includeDark: false });
const darkCss = (selector: string) => compileToCss(theme.tokens, { includeLight: false, darkSelector: selector }).trim();
const systemDarkCss = darkCss(':root:not([data-theme="light"])').replace(/^/gm, "  ");

export const themeCss = `/* ${generatedNote} */
${lightCss}
${darkCss(':root[data-theme="dark"]')}

@media (prefers-color-scheme: dark) {
${systemDarkCss}
}
`;

export const themeTs = `// ${generatedNote}\n${compileToTs(theme.tokens)}`;
