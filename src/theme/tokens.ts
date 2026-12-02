/**
 * Material 3 Expressive (M3E) color tokens, shape tokens, and dynamic Windows accent
 * generator — faithful port of `Theme.kt`.
 */

import type { Appearance, ChatAccent, ThemeMode } from "../state/models";

export interface AccentPalette {
  id: ChatAccent;
  label: string;
  swatch: string;
  lightPrimary: string;
  lightOnPrimary: string;
  lightPrimaryContainer: string;
  lightOnPrimaryContainer: string;
  lightSecondary: string;
  lightOnSecondary: string;
  lightSecondaryContainer: string;
  lightOnSecondaryContainer: string;
  lightOutgoing: string;
  lightOnOutgoing: string;
  lightTintedBg: string;
  darkPrimary: string;
  darkOnPrimary: string;
  darkPrimaryContainer: string;
  darkOnPrimaryContainer: string;
  darkSecondary: string;
  darkOnSecondary: string;
  darkSecondaryContainer: string;
  darkOnSecondaryContainer: string;
  darkOutgoing: string;
  darkOnOutgoing: string;
  darkTintedBg: string;
}

export const ACCENT_PALETTES: Record<ChatAccent, AccentPalette> = {
  ultramarine: {
    id: "ultramarine",
    label: "Ultramarine",
    swatch: "#2C6BED",
    lightPrimary: "#2C6BED",
    lightOnPrimary: "#FFFFFF",
    lightPrimaryContainer: "#DCE5FF",
    lightOnPrimaryContainer: "#00194A",
    lightSecondary: "#535E78",
    lightOnSecondary: "#FFFFFF",
    lightSecondaryContainer: "#DCE3FA",
    lightOnSecondaryContainer: "#101B32",
    lightOutgoing: "#2C6BED",
    lightOnOutgoing: "#FFFFFF",
    lightTintedBg: "#F3F6FD",
    darkPrimary: "#B3C7FF",
    darkOnPrimary: "#002B75",
    darkPrimaryContainer: "#1B44A8",
    darkOnPrimaryContainer: "#DCE5FF",
    darkSecondary: "#BCC6E0",
    darkOnSecondary: "#263047",
    darkSecondaryContainer: "#3C4760",
    darkOnSecondaryContainer: "#DCE3FA",
    darkOutgoing: "#2C6BED",
    darkOnOutgoing: "#FFFFFF",
    darkTintedBg: "#11151E",
  },
  gold: {
    id: "gold",
    label: "ReptDoc Gold",
    swatch: "#E6C275",
    lightPrimary: "#8C6616",
    lightOnPrimary: "#FFFFFF",
    lightPrimaryContainer: "#F6E3B7",
    lightOnPrimaryContainer: "#2B1D00",
    lightSecondary: "#6B5D47",
    lightOnSecondary: "#FFFFFF",
    lightSecondaryContainer: "#F2E2C9",
    lightOnSecondaryContainer: "#241A0B",
    lightOutgoing: "#9C7219",
    lightOnOutgoing: "#FFFFFF",
    lightTintedBg: "#FAF6EE",
    darkPrimary: "#E6C275",
    darkOnPrimary: "#1A1206",
    darkPrimaryContainer: "#2A2419",
    darkOnPrimaryContainer: "#E6C275",
    darkSecondary: "#C9C0B5",
    darkOnSecondary: "#1A1206",
    darkSecondaryContainer: "#221E1A",
    darkOnSecondaryContainer: "#EAE1D9",
    darkOutgoing: "#E6C275",
    darkOnOutgoing: "#1A1206",
    darkTintedBg: "#1B1710",
  },
  crimson: {
    id: "crimson",
    label: "Crimson",
    swatch: "#C93B4B",
    lightPrimary: "#C93B4B",
    lightOnPrimary: "#FFFFFF",
    lightPrimaryContainer: "#FFDADE",
    lightOnPrimaryContainer: "#40000D",
    lightSecondary: "#765659",
    lightOnSecondary: "#FFFFFF",
    lightSecondaryContainer: "#FFDADE",
    lightOnSecondaryContainer: "#2C1518",
    lightOutgoing: "#C93B4B",
    lightOnOutgoing: "#FFFFFF",
    lightTintedBg: "#FDF4F5",
    darkPrimary: "#FFB2B9",
    darkOnPrimary: "#670019",
    darkPrimaryContainer: "#911B2D",
    darkOnPrimaryContainer: "#FFDADE",
    darkSecondary: "#E5BDC0",
    darkOnSecondary: "#44292C",
    darkSecondaryContainer: "#5C3F42",
    darkOnSecondaryContainer: "#FFDADE",
    darkOutgoing: "#B53242",
    darkOnOutgoing: "#FFFFFF",
    darkTintedBg: "#1C1214",
  },
  forest: {
    id: "forest",
    label: "Forest",
    swatch: "#1E7D54",
    lightPrimary: "#1E7D54",
    lightOnPrimary: "#FFFFFF",
    lightPrimaryContainer: "#C4F1D7",
    lightOnPrimaryContainer: "#002113",
    lightSecondary: "#4E6356",
    lightOnSecondary: "#FFFFFF",
    lightSecondaryContainer: "#D0E8D8",
    lightOnSecondaryContainer: "#0B1F15",
    lightOutgoing: "#1E7D54",
    lightOnOutgoing: "#FFFFFF",
    lightTintedBg: "#F3F9F5",
    darkPrimary: "#8CD9B0",
    darkOnPrimary: "#003822",
    darkPrimaryContainer: "#0E5E3D",
    darkOnPrimaryContainer: "#C4F1D7",
    darkSecondary: "#B4CCBC",
    darkOnSecondary: "#203529",
    darkSecondaryContainer: "#364B3F",
    darkOnSecondaryContainer: "#D0E8D8",
    darkOutgoing: "#1B704B",
    darkOnOutgoing: "#FFFFFF",
    darkTintedBg: "#101914",
  },
  plum: {
    id: "plum",
    label: "Plum",
    swatch: "#7B46B8",
    lightPrimary: "#7B46B8",
    lightOnPrimary: "#FFFFFF",
    lightPrimaryContainer: "#EEDCFF",
    lightOnPrimaryContainer: "#2B0053",
    lightSecondary: "#645A70",
    lightOnSecondary: "#FFFFFF",
    lightSecondaryContainer: "#EBDEF7",
    lightOnSecondaryContainer: "#20182A",
    lightOutgoing: "#7B46B8",
    lightOnOutgoing: "#FFFFFF",
    lightTintedBg: "#F8F4FC",
    darkPrimary: "#D9B9FF",
    darkOnPrimary: "#471082",
    darkPrimaryContainer: "#612C9D",
    darkOnPrimaryContainer: "#EEDCFF",
    darkSecondary: "#CFC1DB",
    darkOnSecondary: "#352D40",
    darkSecondaryContainer: "#4C4357",
    darkOnSecondaryContainer: "#EBDEF7",
    darkOutgoing: "#7340AE",
    darkOnOutgoing: "#FFFFFF",
    darkTintedBg: "#18121E",
  },
  teal: {
    id: "teal",
    label: "Teal",
    swatch: "#0E7C86",
    lightPrimary: "#0E7C86",
    lightOnPrimary: "#FFFFFF",
    lightPrimaryContainer: "#BDF0F5",
    lightOnPrimaryContainer: "#002023",
    lightSecondary: "#4A6366",
    lightOnSecondary: "#FFFFFF",
    lightSecondaryContainer: "#CDE7EA",
    lightOnSecondaryContainer: "#051F22",
    lightOutgoing: "#0E7C86",
    lightOnOutgoing: "#FFFFFF",
    lightTintedBg: "#F2F9FA",
    darkPrimary: "#83D4DD",
    darkOnPrimary: "#00363C",
    darkPrimaryContainer: "#005D66",
    darkOnPrimaryContainer: "#BDF0F5",
    darkSecondary: "#B1CBCE",
    darkOnSecondary: "#1C3437",
    darkSecondaryContainer: "#334B4E",
    darkOnSecondaryContainer: "#CDE7EA",
    darkOutgoing: "#0E707A",
    darkOnOutgoing: "#FFFFFF",
    darkTintedBg: "#10191A",
  },
  slate: {
    id: "slate",
    label: "Slate",
    swatch: "#4B5A6E",
    lightPrimary: "#4B5A6E",
    lightOnPrimary: "#FFFFFF",
    lightPrimaryContainer: "#D6E3F5",
    lightOnPrimaryContainer: "#0F1D2E",
    lightSecondary: "#565F6D",
    lightOnSecondary: "#FFFFFF",
    lightSecondaryContainer: "#DAE3F0",
    lightOnSecondaryContainer: "#131C28",
    lightOutgoing: "#4B5A6E",
    lightOnOutgoing: "#FFFFFF",
    lightTintedBg: "#F4F6F9",
    darkPrimary: "#B7C7DC",
    darkOnPrimary: "#213042",
    darkPrimaryContainer: "#39485C",
    darkOnPrimaryContainer: "#D6E3F5",
    darkSecondary: "#BEC7D5",
    darkOnSecondary: "#28313E",
    darkSecondaryContainer: "#3F4755",
    darkOnSecondaryContainer: "#DAE3F0",
    darkOutgoing: "#445367",
    darkOnOutgoing: "#FFFFFF",
    darkTintedBg: "#13161B",
  },
};

export const ACCENT_ORDER: ChatAccent[] = [
  "ultramarine",
  "gold",
  "crimson",
  "forest",
  "plum",
  "teal",
  "slate",
];

export interface ColorSchemeTokens {
  primary: string;
  onPrimary: string;
  primaryContainer: string;
  onPrimaryContainer: string;
  secondary: string;
  onSecondary: string;
  secondaryContainer: string;
  onSecondaryContainer: string;
  tertiary: string;
  onTertiary: string;
  tertiaryContainer: string;
  onTertiaryContainer: string;
  error: string;
  onError: string;
  errorContainer: string;
  onErrorContainer: string;
  background: string;
  onBackground: string;
  surface: string;
  onSurface: string;
  surfaceVariant: string;
  onSurfaceVariant: string;
  outline: string;
  outlineVariant: string;
  surfaceDim: string;
  surfaceBright: string;
  surfaceContainerLowest: string;
  surfaceContainerLow: string;
  surfaceContainer: string;
  surfaceContainerHigh: string;
  surfaceContainerHighest: string;
}

export interface ChatColors {
  background: string;
  outgoing: string;
  onOutgoing: string;
  incoming: string;
  onIncoming: string;
  dark: boolean;
}

export interface ShapeTokens {
  extraSmall: string;
  small: string;
  medium: string;
  large: string;
  extraLarge: string;
}

export interface ResolvedTheme {
  dark: boolean;
  gold: boolean;
  amoled: boolean;
  dynamic: boolean;
  colors: ColorSchemeTokens;
  chat: ChatColors;
  shapes: ShapeTokens;
}

export const EXPRESSIVE_SHAPES: ShapeTokens = {
  extraSmall: "6px",
  small: "12px",
  medium: "18px",
  large: "24px",
  extraLarge: "32px",
};

export const GOLD_SHAPES: ShapeTokens = {
  extraSmall: "8px",
  small: "10px",
  medium: "14px",
  large: "18px",
  extraLarge: "28px",
};

const LIGHT_BASE: ColorSchemeTokens = {
  primary: "#2C6BED",
  onPrimary: "#FFFFFF",
  primaryContainer: "#DCE5FF",
  onPrimaryContainer: "#00194A",
  secondary: "#535E78",
  onSecondary: "#FFFFFF",
  secondaryContainer: "#DCE3FA",
  onSecondaryContainer: "#101B32",
  tertiary: "#735471",
  onTertiary: "#FFFFFF",
  tertiaryContainer: "#FED7F9",
  onTertiaryContainer: "#2A122B",
  error: "#BA1A1A",
  onError: "#FFFFFF",
  errorContainer: "#FFDAD6",
  onErrorContainer: "#410002",
  background: "#FFFFFF",
  onBackground: "#1B1B1F",
  surface: "#FFFFFF",
  onSurface: "#1B1B1F",
  surfaceVariant: "#E2E2EC",
  onSurfaceVariant: "#5E5F67",
  outline: "#767680",
  outlineVariant: "#C6C6D0",
  surfaceDim: "#DEDEE4",
  surfaceBright: "#FFFFFF",
  surfaceContainerLowest: "#FFFFFF",
  surfaceContainerLow: "#F6F6FA",
  surfaceContainer: "#F0F0F5",
  surfaceContainerHigh: "#EAEAEF",
  surfaceContainerHighest: "#E4E4E9",
};

const DARK_BASE: ColorSchemeTokens = {
  primary: "#B3C7FF",
  onPrimary: "#002B75",
  primaryContainer: "#1B44A8",
  onPrimaryContainer: "#DCE5FF",
  secondary: "#BCC6E0",
  onSecondary: "#263047",
  secondaryContainer: "#3C4760",
  onSecondaryContainer: "#DCE3FA",
  tertiary: "#E1BBDC",
  onTertiary: "#412741",
  tertiaryContainer: "#5A3D58",
  onTertiaryContainer: "#FED7F9",
  error: "#FFB4AB",
  onError: "#690005",
  errorContainer: "#93000A",
  onErrorContainer: "#FFDAD6",
  background: "#121214",
  onBackground: "#E4E2E6",
  surface: "#121214",
  onSurface: "#E4E2E6",
  surfaceVariant: "#45464F",
  onSurfaceVariant: "#A9AAB4",
  outline: "#90909A",
  outlineVariant: "#45464F",
  surfaceDim: "#121214",
  surfaceBright: "#38383C",
  surfaceContainerLowest: "#0D0D0F",
  surfaceContainerLow: "#1A1A1D",
  surfaceContainer: "#1E1E21",
  surfaceContainerHigh: "#28282B",
  surfaceContainerHighest: "#333336",
};

const GOLD_DARK_COLORS: ColorSchemeTokens = {
  primary: "#E6C275",
  onPrimary: "#1A1206",
  primaryContainer: "#2A2419",
  onPrimaryContainer: "#E6C275",
  secondary: "#C9C0B5",
  onSecondary: "#1A1206",
  secondaryContainer: "#221E1A",
  onSecondaryContainer: "#EAE1D9",
  tertiary: "#D9A98B",
  onTertiary: "#1A1206",
  tertiaryContainer: "#221E1A",
  onTertiaryContainer: "#EAE1D9",
  error: "#E07A5F",
  onError: "#2B0E06",
  errorContainer: "#4A2218",
  onErrorContainer: "#FFDAD0",
  background: "#14120F",
  onBackground: "#EAE1D9",
  surface: "#14120F",
  onSurface: "#EAE1D9",
  surfaceVariant: "#221E1A",
  onSurfaceVariant: "#8C8378",
  outline: "#3D362E",
  outlineVariant: "#2E2923",
  surfaceDim: "#14120F",
  surfaceBright: "#322C26",
  surfaceContainerLowest: "#0F0D0B",
  surfaceContainerLow: "#1A1714",
  surfaceContainer: "#1A1714",
  surfaceContainerHigh: "#221E1A",
  surfaceContainerHighest: "#2A2520",
};

export const AMOLED_SURFACES = {
  background: "#000000",
  surface: "#000000",
  surfaceDim: "#000000",
  surfaceContainerLowest: "#000000",
  surfaceContainerLow: "#0B0B0C",
  surfaceContainer: "#121214",
  surfaceContainerHigh: "#1A1A1C",
  surfaceContainerHighest: "#222225",
  surfaceBright: "#29292D",
} as const;

// ---- Color math utilities for dynamic Windows System Accent tonal palette ----

export function parseHexRgb(hex: string): [number, number, number] | null {
  const clean = hex.trim().replace(/^#/, "");
  if (!/^[0-9a-fA-F]{6}$/.test(clean)) return null;
  return [
    parseInt(clean.slice(0, 2), 16),
    parseInt(clean.slice(2, 4), 16),
    parseInt(clean.slice(4, 6), 16),
  ];
}

export function rgbToHex(r: number, g: number, b: number): string {
  const c = (n: number) =>
    Math.max(0, Math.min(255, Math.round(n)))
      .toString(16)
      .padStart(2, "0")
      .toUpperCase();
  return `#${c(r)}${c(g)}${c(b)}`;
}

export function lerpHex(a: string, b: string, t: number): string {
  const ra = parseHexRgb(a);
  const rb = parseHexRgb(b);
  if (!ra || !rb) return a;
  return rgbToHex(
    ra[0] + (rb[0] - ra[0]) * t,
    ra[1] + (rb[1] - ra[1]) * t,
    ra[2] + (rb[2] - ra[2]) * t,
  );
}

function rgbToHsl(r: number, g: number, b: number): [number, number, number] {
  const rn = r / 255;
  const gn = g / 255;
  const bn = b / 255;
  const max = Math.max(rn, gn, bn);
  const min = Math.min(rn, gn, bn);
  const l = (max + min) / 2;
  if (max === min) return [0, 0, l];
  const d = max - min;
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
  let h = 0;
  if (max === rn) h = ((gn - bn) / d + (gn < bn ? 6 : 0)) / 6;
  else if (max === gn) h = ((bn - rn) / d + 2) / 6;
  else h = ((rn - gn) / d + 4) / 6;
  return [h * 360, s, l];
}

function hslToHex(h: number, s: number, l: number): string {
  const hn = (((h % 360) + 360) % 360) / 360;
  const sn = Math.max(0, Math.min(1, s));
  const ln = Math.max(0, Math.min(1, l));
  if (sn === 0) {
    const v = Math.round(ln * 255);
    return rgbToHex(v, v, v);
  }
  const q = ln < 0.5 ? ln * (1 + sn) : ln + sn - ln * sn;
  const p = 2 * ln - q;
  const hue2rgb = (t: number) => {
    let tn = t;
    if (tn < 0) tn += 1;
    if (tn > 1) tn -= 1;
    if (tn < 1 / 6) return p + (q - p) * 6 * tn;
    if (tn < 1 / 2) return q;
    if (tn < 2 / 3) return p + (q - p) * (2 / 3 - tn) * 6;
    return p;
  };
  return rgbToHex(hue2rgb(hn + 1 / 3) * 255, hue2rgb(hn) * 255, hue2rgb(hn - 1 / 3) * 255);
}

/**
 * Generates an M3-style tonal accent palette from a Windows System Accent hex color (`#RRGGBB`).
 */
export function generateDynamicPalette(seedHex: string): AccentPalette | null {
  const rgb = parseHexRgb(seedHex);
  if (!rgb) return null;
  const [h, s] = rgbToHsl(rgb[0], rgb[1], rgb[2]);
  const primarySat = Math.max(0.28, Math.min(0.85, s));
  const secondarySat = Math.max(0.12, Math.min(0.32, s * 0.42));

  return {
    id: "ultramarine",
    label: "Windows Accent",
    swatch: rgbToHex(rgb[0], rgb[1], rgb[2]),
    lightPrimary: hslToHex(h, primarySat, 0.44),
    lightOnPrimary: "#FFFFFF",
    lightPrimaryContainer: hslToHex(h, Math.min(0.9, primarySat + 0.08), 0.91),
    lightOnPrimaryContainer: hslToHex(h, primarySat, 0.14),
    lightSecondary: hslToHex(h, secondarySat, 0.40),
    lightOnSecondary: "#FFFFFF",
    lightSecondaryContainer: hslToHex(h, secondarySat, 0.91),
    lightOnSecondaryContainer: hslToHex(h, secondarySat, 0.15),
    lightOutgoing: hslToHex(h, primarySat, 0.44),
    lightOnOutgoing: "#FFFFFF",
    lightTintedBg: hslToHex(h, Math.min(0.55, primarySat), 0.97),
    darkPrimary: hslToHex(h, Math.min(0.95, primarySat + 0.12), 0.80),
    darkOnPrimary: hslToHex(h, primarySat, 0.18),
    darkPrimaryContainer: hslToHex(h, primarySat, 0.30),
    darkOnPrimaryContainer: hslToHex(h, Math.min(0.9, primarySat + 0.08), 0.92),
    darkSecondary: hslToHex(h, secondarySat, 0.80),
    darkOnSecondary: hslToHex(h, secondarySat, 0.20),
    darkSecondaryContainer: hslToHex(h, secondarySat, 0.30),
    darkOnSecondaryContainer: hslToHex(h, secondarySat, 0.91),
    darkOutgoing: hslToHex(h, primarySat, 0.42),
    darkOnOutgoing: "#FFFFFF",
    darkTintedBg: hslToHex(h, Math.min(0.38, primarySat), 0.09),
  };
}

export function resolveDarkMode(mode: ThemeMode, systemPrefersDark: boolean): boolean {
  if (mode === "dark") return true;
  if (mode === "light") return false;
  return systemPrefersDark;
}

export function resolveThemeTokens(
  appearance: Appearance,
  systemPrefersDark: boolean,
  systemAccentHex?: string | null,
  accentOverride?: ChatAccent | null,
): ResolvedTheme {
  const dark = resolveDarkMode(appearance.themeMode, systemPrefersDark);
  const dynamicPalette =
    appearance.dynamicColor && !accentOverride && systemAccentHex
      ? generateDynamicPalette(systemAccentHex)
      : null;
  const dynamic = Boolean(dynamicPalette);
  const effectiveAccent = accentOverride ?? appearance.accent;
  const gold = !dynamic && effectiveAccent === "gold";
  const goldDark = gold && dark;
  const palette = dynamicPalette ?? ACCENT_PALETTES[effectiveAccent] ?? ACCENT_PALETTES.ultramarine;

  let colors: ColorSchemeTokens;
  if (goldDark) {
    colors = { ...GOLD_DARK_COLORS };
  } else if (dark) {
    colors = {
      ...DARK_BASE,
      primary: palette.darkPrimary,
      onPrimary: palette.darkOnPrimary,
      primaryContainer: palette.darkPrimaryContainer,
      onPrimaryContainer: palette.darkOnPrimaryContainer,
      secondary: palette.darkSecondary,
      onSecondary: palette.darkOnSecondary,
      secondaryContainer: palette.darkSecondaryContainer,
      onSecondaryContainer: palette.darkOnSecondaryContainer,
    };
  } else {
    colors = {
      ...LIGHT_BASE,
      primary: palette.lightPrimary,
      onPrimary: palette.lightOnPrimary,
      primaryContainer: palette.lightPrimaryContainer,
      onPrimaryContainer: palette.lightOnPrimaryContainer,
      secondary: palette.lightSecondary,
      onSecondary: palette.lightOnSecondary,
      secondaryContainer: palette.lightSecondaryContainer,
      onSecondaryContainer: palette.lightOnSecondaryContainer,
    };
  }

  let chat: ChatColors;
  if (goldDark) {
    chat = {
      background: appearance.tintedBackground ? palette.darkTintedBg : GOLD_DARK_COLORS.background,
      outgoing: "#E6C275",
      onOutgoing: "#1A1206",
      incoming: "#221E1A",
      onIncoming: "#EAE1D9",
      dark: true,
    };
  } else if (dynamic) {
    chat = {
      background: appearance.tintedBackground
        ? lerpHex(colors.background, colors.primary, dark ? 0.07 : 0.045)
        : colors.background,
      outgoing: dark ? palette.darkOutgoing : palette.lightOutgoing,
      onOutgoing: dark ? palette.darkOnOutgoing : palette.lightOnOutgoing,
      incoming: colors.surfaceContainerHigh,
      onIncoming: colors.onSurface,
      dark,
    };
  } else if (dark) {
    chat = {
      background: appearance.tintedBackground ? palette.darkTintedBg : DARK_BASE.background,
      outgoing: palette.darkOutgoing,
      onOutgoing: palette.darkOnOutgoing,
      incoming: "#2B2C30",
      onIncoming: "#E4E4E7",
      dark: true,
    };
  } else {
    chat = {
      background: appearance.tintedBackground ? palette.lightTintedBg : LIGHT_BASE.background,
      outgoing: palette.lightOutgoing,
      onOutgoing: palette.lightOnOutgoing,
      incoming: "#EBECEF",
      onIncoming: "#1B1B1F",
      dark: false,
    };
  }

  const amoled = dark && appearance.amoledBlack;
  if (amoled) {
    colors = { ...colors, ...AMOLED_SURFACES };
    chat = {
      ...chat,
      background: appearance.tintedBackground
        ? lerpHex("#000000", colors.primary, 0.06)
        : "#000000",
    };
  }

  return {
    dark,
    gold,
    amoled,
    dynamic,
    colors,
    chat,
    shapes: gold ? GOLD_SHAPES : EXPRESSIVE_SHAPES,
  };
}

/** Applies the resolved M3E theme tokens onto CSS custom properties on `:root`. */
export function applyThemeToElement(
  el: HTMLElement,
  theme: ResolvedTheme,
  appearance: Appearance,
): void {
  const s = el.style;
  const c = theme.colors;
  s.setProperty("--md-primary", c.primary);
  s.setProperty("--md-on-primary", c.onPrimary);
  s.setProperty("--md-primary-container", c.primaryContainer);
  s.setProperty("--md-on-primary-container", c.onPrimaryContainer);
  s.setProperty("--md-secondary", c.secondary);
  s.setProperty("--md-on-secondary", c.onSecondary);
  s.setProperty("--md-secondary-container", c.secondaryContainer);
  s.setProperty("--md-on-secondary-container", c.onSecondaryContainer);
  s.setProperty("--md-tertiary", c.tertiary);
  s.setProperty("--md-on-tertiary", c.onTertiary);
  s.setProperty("--md-tertiary-container", c.tertiaryContainer);
  s.setProperty("--md-on-tertiary-container", c.onTertiaryContainer);
  s.setProperty("--md-error", c.error);
  s.setProperty("--md-on-error", c.onError);
  s.setProperty("--md-error-container", c.errorContainer);
  s.setProperty("--md-on-error-container", c.onErrorContainer);
  s.setProperty("--md-background", c.background);
  s.setProperty("--md-on-background", c.onBackground);
  s.setProperty("--md-surface", c.surface);
  s.setProperty("--md-on-surface", c.onSurface);
  s.setProperty("--md-surface-variant", c.surfaceVariant);
  s.setProperty("--md-on-surface-variant", c.onSurfaceVariant);
  s.setProperty("--md-outline", c.outline);
  s.setProperty("--md-outline-variant", c.outlineVariant);
  s.setProperty("--md-surface-dim", c.surfaceDim);
  s.setProperty("--md-surface-bright", c.surfaceBright);
  s.setProperty("--md-surface-container-lowest", c.surfaceContainerLowest);
  s.setProperty("--md-surface-container-low", c.surfaceContainerLow);
  s.setProperty("--md-surface-container", c.surfaceContainer);
  s.setProperty("--md-surface-container-high", c.surfaceContainerHigh);
  s.setProperty("--md-surface-container-highest", c.surfaceContainerHighest);

  s.setProperty("--chat-bg", theme.chat.background);
  s.setProperty("--chat-outgoing", theme.chat.outgoing);
  s.setProperty("--chat-on-outgoing", theme.chat.onOutgoing);
  s.setProperty("--chat-incoming", theme.chat.incoming);
  s.setProperty("--chat-on-incoming", theme.chat.onIncoming);

  s.setProperty("--shape-xs", theme.shapes.extraSmall);
  s.setProperty("--shape-sm", theme.shapes.small);
  s.setProperty("--shape-md", theme.shapes.medium);
  s.setProperty("--shape-lg", theme.shapes.large);
  s.setProperty("--shape-xl", theme.shapes.extraLarge);

  const fontScale =
    appearance.fontSize === "small" ? "0.92" : appearance.fontSize === "large" ? "1.1" : "1";
  s.setProperty("--font-scale", fontScale);

  el.dataset.theme = theme.dark ? "dark" : "light";
  el.dataset.reducedMotion = appearance.reducedMotion ? "true" : "false";
  el.dataset.ultraExpressive = appearance.ultraExpressive ? "true" : "false";
  el.dataset.compact = appearance.compactList ? "true" : "false";
}

export function applyChatAccentOverride(
  el: HTMLElement | null,
  appearance: Appearance,
  systemPrefersDark: boolean,
  accentOverride?: ChatAccent | null,
): void {
  if (!el) return;
  if (!accentOverride) {
    el.style.removeProperty("--chat-bg");
    el.style.removeProperty("--chat-outgoing");
    el.style.removeProperty("--chat-on-outgoing");
    el.style.removeProperty("--chat-incoming");
    el.style.removeProperty("--chat-on-incoming");
    el.style.removeProperty("--md-primary");
    el.style.removeProperty("--md-on-primary");
    el.style.removeProperty("--md-primary-container");
    el.style.removeProperty("--md-on-primary-container");
    return;
  }
  const t = resolveThemeTokens(appearance, systemPrefersDark, null, accentOverride);
  el.style.setProperty("--chat-bg", t.chat.background);
  el.style.setProperty("--chat-outgoing", t.chat.outgoing);
  el.style.setProperty("--chat-on-outgoing", t.chat.onOutgoing);
  el.style.setProperty("--chat-incoming", t.chat.incoming);
  el.style.setProperty("--chat-on-incoming", t.chat.onIncoming);
  el.style.setProperty("--md-primary", t.colors.primary);
  el.style.setProperty("--md-on-primary", t.colors.onPrimary);
  el.style.setProperty("--md-primary-container", t.colors.primaryContainer);
  el.style.setProperty("--md-on-primary-container", t.colors.onPrimaryContainer);
}
