// Color math for the theme's contrast test: OKLCH to sRGB, color-mix() in Lab, alpha over a
// background, and WCAG 2's contrast ratio. sRGB channels run from 0 to 1.
type Rgb = [number, number, number];

const linear = (c: number) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
const gamma = (c: number) => (c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055);
const clamp = (c: number) => Math.min(1, Math.max(0, c));
const times = (m: number[][], v: number[]) => m.map((row) => row[0] * v[0] + row[1] * v[1] + row[2] * v[2]) as Rgb;

/** A color written `oklch(L C H)`, as the theme writes its colors, in sRGB. */
export function oklch(text: string): Rgb {
  const [l, c, h] = /^oklch\(([\d.]+) ([\d.]+) ([\d.]+)\)$/.exec(text)!.slice(1).map(Number);
  const a = c * Math.cos((h * Math.PI) / 180);
  const b = c * Math.sin((h * Math.PI) / 180);
  const lms = times([[1, 0.3963377774, 0.2158037573], [1, -0.1055613458, -0.0638541728], [1, -0.0894841775, -1.291485548]], [l, a, b]).map((v) => v ** 3);
  return times([[4.0767416621, -3.3077115913, 0.2309699292], [-1.2684380046, 2.6097574011, -0.3413193965], [-0.0041960863, -0.7034186147, 1.707614701]], lms).map((v) => gamma(clamp(v))) as Rgb;
}

// sRGB to CIE XYZ under D50, the white point of CSS's lab, and back.
const TO_XYZ = [[0.4360747, 0.3850649, 0.1430804], [0.2225045, 0.7168786, 0.0606169], [0.0139322, 0.0971045, 0.7141733]];
const FROM_XYZ = [[3.1338561, -1.6168667, -0.4906146], [-0.9787684, 1.9161415, 0.033454], [0.0719453, -0.2289914, 1.4052427]];
const WHITE = [0.96422, 1, 0.82521];
const E = 216 / 24389;
const K = 24389 / 27;

function lab(rgb: Rgb): Rgb {
  const f = (t: number) => (t > E ? Math.cbrt(t) : (K * t + 16) / 116);
  const [x, y, z] = times(TO_XYZ, rgb.map(linear)).map((v, i) => f(v / WHITE[i]));
  return [116 * y - 16, 500 * (x - y), 200 * (y - z)];
}

function fromLab([l, a, b]: Rgb): Rgb {
  const y = (l + 16) / 116;
  const f = (t: number) => (t ** 3 > E ? t ** 3 : (116 * t - 16) / K);
  const xyz = [f(y + a / 500), f(y), f(y - b / 200)].map((v, i) => v * WHITE[i]);
  return times(FROM_XYZ, xyz).map((v) => gamma(clamp(v))) as Rgb;
}

/** color-mix(in lab, a share, b). */
export function mixLab(a: Rgb, b: Rgb, share: number): Rgb {
  const [x, y] = [lab(a), lab(b)];
  return fromLab(x.map((v, i) => v * share + y[i] * (1 - share)) as Rgb);
}

/** `color` at `alpha` opacity drawn over `background`. */
export const over = (color: Rgb, alpha: number, background: Rgb) => color.map((v, i) => v * alpha + background[i] * (1 - alpha)) as Rgb;

const luminance = (rgb: Rgb) => {
  const [r, g, b] = rgb.map(linear);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};

/** WCAG 2's contrast ratio of two colors, from 1 to 21. */
export function contrast(a: Rgb, b: Rgb): number {
  const [light, dark] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (light + 0.05) / (dark + 0.05);
}
