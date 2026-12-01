// Prompting Time's theme: Sigil's `default` preset with these overrides: Katagami Text for all text
// and Katagami Mono for code; a night palette for dark mode (warm near-neutral grays, body text at
// 16.0:1 on the background instead of Sigil's 18.9:1, and syntax colors in rose, sage, gold, and
// peach); syntax colors in light mode darker than Sigil's, for contrast; and a card border that names
// its color. Light mode keeps Sigil's other colors. src/theme.test.ts
// checks that the committed files in src/theme/ equal what this produces; `pnpm --filter
// @prompting-time/ui test -u` rewrites them.
import { compileToCss, compileToTs, mergePresets, type ColorTokens, type DeepPartial } from "@sigil-ui/tokens";
import { defaultPreset } from "@sigil-ui/presets";

const text = "'Katagami Text', system-ui, sans-serif";
const mono = "'Katagami Mono', ui-monospace, monospace";

// The dark palette. Sigil accepts only functional color syntax, so each color is OKLCH, with the hex
// it equals beside it.
const night = {
  background: "oklch(0.1871 0.0043 84.5917)", // #141311
  surface: "oklch(0.2488 0.0063 78.2094)", // #23211e
  "surface-elevated": "oklch(0.3048 0.0072 95.2966)", // #302f2b
  "surface-sunken": "oklch(0.1582 0.0041 106.8627)", // #0d0d0b
  secondary: "oklch(0.3442 0.007 95.2622)", // #3a3935
  "secondary-hover": "oklch(0.3938 0.0067 95.229)", // #474642
  text: "oklch(0.9502 0.0176 73.0745)", // #f6ede2, 16.0:1 on the background
  "primary-hover": "oklch(0.9813 0.0175 81.3328)", // #fff8ec
  "text-secondary": "oklch(0.8041 0.013 75.3456)", // #c4beb6, 10.1:1
  "text-muted": "oklch(0.7392 0.0108 58.1594)", // #b0a9a4, 8.0:1
  "text-subtle": "oklch(0.683 0.0112 67.6385)", // #9e9892, 6.5:1
  "text-disabled": "oklch(0.4694 0.0108 78.222)", // #5e5a54
  border: "oklch(0.4208 0.007 84.5858)", // #4f4d49, 2.2:1
  "border-muted": "oklch(0.367 0.0085 97.5574)", // #403f3a
  "border-strong": "oklch(0.4857 0.0083 88.6967)", // #615f5a
  // A true green rather than a yellow-green, so it stays apart from the orange warning for a reader
  // with red-green color blindness.
  success: "oklch(0.8207 0.1203 148.2061)", // #8cda98
  warning: "oklch(0.7893 0.1405 70.2513)", // #f3a948
  error: "oklch(0.6991 0.1447 30.8757)", // #ea7865
  // Selection and a diff's modified-file icon: the palette's one cool color, a muted gray-violet.
  info: "oklch(0.7674 0.0347 298.9015)", // #b6afc7
  // A diff's added and deleted line backgrounds come from these two.
  "success-muted": "oklch(0.2909 0.0557 147.8464)", // #16331b
  "error-muted": "oklch(0.2751 0.0643 24.9929)", // #421917
  "warning-muted": "oklch(0.2804 0.0445 77.9324)", // #35260d
  "info-muted": "oklch(0.2706 0.032 300.4562)", // #292334
};

/** `color` with the given opacity, as Sigil writes its own translucent colors. */
const alpha = (color: string, opacity: number) => color.replace(")", ` / ${opacity})`);

const darkColors: Record<string, string> = {
  ...night,
  // The primary button is the body text color on the background: 16.0:1 rather than a white button.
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

// Sigil's syntax colors are Tailwind's 500 shades, 1.8:1 (yellow) to 3.7:1 (purple) on its light
// code background. These keep each one's hue and are darker, at least 4.6:1 on the code background,
// on added and deleted lines, and on a changed word's stronger tint within them (src/theme.test.ts).
const lightSyntax = {
  "comment-color": "oklch(0.463 0.0163 285.9285)", // #585862, the hue of Sigil's muted text
  "keyword-color": "oklch(0.4928 0.2325 303.9004)", // #8022c9, purple
  "string-color": "oklch(0.4467 0.13 149.5793)", // #006728, green
  "number-color": "oklch(0.4632 0.0977 86.0468)", // #715400, dark gold, also types
  "function-color": "oklch(0.4711 0.188 259.8145)", // #0352c2, blue
};
const syntax = (name: keyof typeof lightSyntax, dark: string) => `light-dark(${lightSyntax[name]}, ${dark})`;

export const theme = mergePresets(
  defaultPreset,
  {
    colors,
    typography: { "font-display": text, "font-body": text, "heading-family": text, "font-mono": mono },
    code: {
      // The preset sets the code font a second time here.
      "font-family": mono,
      "selection-bg": lightDark("selection-bg", "color-mix(in srgb, var(--s-info) 25%, transparent)"),
      "comment-color": syntax("comment-color", "#aea7bc"), // lavender-gray, 8.0:1
      "keyword-color": syntax("keyword-color", "#e9aec4"), // rose, 10.0:1
      "string-color": syntax("string-color", "#a6c7a4"), // sage, 10.0:1
      "number-color": syntax("number-color", "#e9ce81"), // gold, also types, 12.0:1
      "function-color": syntax("function-color", "#f9b99c"), // peach, 11.0:1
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
