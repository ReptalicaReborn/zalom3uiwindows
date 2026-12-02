import { describe, expect, it } from "vitest";
import { defaultAppSettings } from "../state/models";
import {
  ACCENT_ORDER,
  ACCENT_PALETTES,
  AMOLED_SURFACES,
  EXPRESSIVE_SHAPES,
  GOLD_SHAPES,
  applyThemeToElement,
  generateDynamicPalette,
  resolveThemeTokens,
} from "../theme/tokens";

describe("M3E Theme Tokens", () => {
  it("contains all 7 exact ChatAccent swatch hex codes from Theme.kt", () => {
    expect(ACCENT_ORDER).toEqual([
      "ultramarine",
      "gold",
      "crimson",
      "forest",
      "plum",
      "teal",
      "slate",
    ]);
    expect(ACCENT_PALETTES.ultramarine.swatch).toBe("#2C6BED");
    expect(ACCENT_PALETTES.gold.swatch).toBe("#E6C275");
    expect(ACCENT_PALETTES.crimson.swatch).toBe("#C93B4B");
    expect(ACCENT_PALETTES.forest.swatch).toBe("#1E7D54");
    expect(ACCENT_PALETTES.plum.swatch).toBe("#7B46B8");
    expect(ACCENT_PALETTES.teal.swatch).toBe("#0E7C86");
    expect(ACCENT_PALETTES.slate.swatch).toBe("#4B5A6E");
  });

  it("resolves ReptDoc Gold dark warm surface #14120F and 14px GoldShapes", () => {
    const ap = { ...defaultAppSettings().appearance, themeMode: "dark" as const, accent: "gold" as const };
    const resolved = resolveThemeTokens(ap, true);
    expect(resolved.dark).toBe(true);
    expect(resolved.gold).toBe(true);
    expect(resolved.colors.background).toBe("#14120F");
    expect(resolved.colors.primary).toBe("#E6C275");
    expect(resolved.chat.outgoing).toBe("#E6C275");
    expect(resolved.chat.onOutgoing).toBe("#1A1206");
    expect(resolved.shapes).toEqual(GOLD_SHAPES);
    expect(resolved.shapes.medium).toBe("14px");
  });

  it("applies exact AMOLED black surface ladder only in dark mode", () => {
    const darkAp = { ...defaultAppSettings().appearance, themeMode: "dark" as const, amoledBlack: true };
    const darkRes = resolveThemeTokens(darkAp, true);
    expect(darkRes.amoled).toBe(true);
    expect(darkRes.colors.background).toBe(AMOLED_SURFACES.background);
    expect(darkRes.colors.surfaceContainerLow).toBe("#0B0B0C");
    expect(darkRes.colors.surfaceContainer).toBe("#121214");
    expect(darkRes.colors.surfaceContainerHigh).toBe("#1A1A1C");
    expect(darkRes.colors.surfaceContainerHighest).toBe("#222225");
    expect(darkRes.chat.background).toBe("#000000");

    const lightAp = { ...darkAp, themeMode: "light" as const };
    const lightRes = resolveThemeTokens(lightAp, false);
    expect(lightRes.amoled).toBe(false);
    expect(lightRes.colors.background).toBe("#FFFFFF");
    expect(lightRes.shapes).toEqual(EXPRESSIVE_SHAPES);
  });

  it("generates dynamic Windows System Accent tonal palette from #RRGGBB", () => {
    const pal = generateDynamicPalette("#0078D4");
    expect(pal).not.toBeNull();
    expect(pal!.swatch).toBe("#0078D4");
    expect(pal!.lightPrimary).toMatch(/^#[0-9A-F]{6}$/);
    expect(pal!.darkPrimary).toMatch(/^#[0-9A-F]{6}$/);
    expect(generateDynamicPalette("not-a-color")).toBeNull();

    const ap = {
      ...defaultAppSettings().appearance,
      themeMode: "light" as const,
      dynamicColor: true,
      tintedBackground: true,
    };
    const res = resolveThemeTokens(ap, false, "#0078D4");
    expect(res.dynamic).toBe(true);
    expect(res.colors.primary).toBe(pal!.lightPrimary);
    expect(res.chat.background).not.toBe("#FFFFFF");
  });

  it("writes CSS variables and dataset flags onto target element", () => {
    const el = document.createElement("div");
    const ap = {
      ...defaultAppSettings().appearance,
      themeMode: "dark" as const,
      accent: "crimson" as const,
      ultraExpressive: true,
      reducedMotion: true,
    };
    const res = resolveThemeTokens(ap, true);
    applyThemeToElement(el, res, ap);
    expect(el.style.getPropertyValue("--md-primary")).toBe("#FFB2B9");
    expect(el.dataset.theme).toBe("dark");
    expect(el.dataset.ultraExpressive).toBe("true");
    expect(el.dataset.reducedMotion).toBe("true");
  });
});
