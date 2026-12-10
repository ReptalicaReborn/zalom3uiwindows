//! Material 3 Expressive (M3E) theme tokens, 7 accents + Windows DWM dynamic color,
//! AMOLED Pure Black surface ladder, ReptDoc Gold warm dark theme, and shapes.
//!
//! Ported 1:1 from `zalom3ui/android/.../ui/Theme.kt`. Colors are kept as plain sRGB floats
//! ([`Color`]) so the palette math stays exact; they convert to GPUI's `Hsla`/`Rgba` with `.into()`.

use gpui_kit::{Corners, Hsla, Pixels, Rgba};

use crate::models::{AppearanceSettings, ChatAccent, ThemeMode};
use crate::utils::avatar_color_index;

/// An sRGB color with straight alpha, each channel in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
    pub const BLACK: Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };
    pub const WHITE: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };

    pub const fn from_rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// The same color at `a` alpha.
    pub const fn alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    /// This color with `on`'s state layer drawn over it at `opacity` (M3 hover 0.08, pressed 0.10–0.12).
    pub fn state_layer(self, on: Color, opacity: f32) -> Self {
        lerp_color(self, on, opacity)
    }

    pub fn to_rgba(self) -> Rgba {
        Rgba { r: self.r, g: self.g, b: self.b, a: self.a }
    }

    pub fn to_hsla(self) -> Hsla {
        self.to_rgba().into()
    }
}

impl From<Color> for Hsla {
    fn from(c: Color) -> Self {
        c.to_hsla()
    }
}

impl From<Color> for Rgba {
    fn from(c: Color) -> Self {
        c.to_rgba()
    }
}

impl From<Color> for gpui_kit::Fill {
    fn from(c: Color) -> Self {
        gpui_kit::Fill::from(c.to_hsla())
    }
}

/// Per-corner radii in logical pixels (`top_left, top_right, bottom_right, bottom_left`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Radius {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

impl Radius {
    pub const fn all(r: f32) -> Self {
        Self { top_left: r, top_right: r, bottom_right: r, bottom_left: r }
    }

    pub fn to_corners(self) -> Corners<Pixels> {
        Corners {
            top_left: gpui_kit::px(self.top_left),
            top_right: gpui_kit::px(self.top_right),
            bottom_right: gpui_kit::px(self.bottom_right),
            bottom_left: gpui_kit::px(self.bottom_left),
        }
    }
}

impl From<f32> for Radius {
    fn from(r: f32) -> Self {
        Self::all(r)
    }
}

/// Helper to construct an opaque sRGB [`Color`] from `0xRRGGBB`.
pub const fn hex(rgb: u32) -> Color {
    Color {
        r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
        g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
        b: (rgb & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

/// Color with overridden alpha channel.
pub const fn with_alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

/// Linear interpolation between two colors.
pub fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// Formats a [`Color`] as `#RRGGBB` hex string (for dynamic SVG injection).
pub fn color_to_hex(c: Color) -> String {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Parses `#RRGGBB` or `RRGGBB` into a [`Color`].
pub fn parse_hex_color(s: &str) -> Option<Color> {
    let trimmed = s.trim().trim_start_matches('#');
    if trimmed.len() != 6 {
        return None;
    }
    let val = u32::from_str_radix(trimmed, 16).ok()?;
    Some(hex(val))
}

/// Relative luminance for WCAG contrast checks.
fn luminance(c: Color) -> f32 {
    0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
}

/// Shape scale: `ExpressiveShapes` (`6, 12, 18, 24, 32`) vs `GoldShapes` (`8, 10, 14, 18, 28`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct M3Shapes {
    pub extra_small: f32,
    pub small: f32,
    pub medium: f32,
    pub large: f32,
    pub extra_large: f32,
}

pub const EXPRESSIVE_SHAPES: M3Shapes = M3Shapes {
    extra_small: 6.0,
    small: 12.0,
    medium: 18.0,
    large: 24.0,
    extra_large: 32.0,
};

pub const GOLD_SHAPES: M3Shapes = M3Shapes {
    extra_small: 8.0,
    small: 10.0,
    medium: 14.0,
    large: 18.0,
    extra_large: 28.0,
};

/// Conversation bubble & canvas colors matching Android `ChatColors`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChatColors {
    pub chat_bg: Color,
    pub outgoing: Color,
    pub on_outgoing: Color,
    pub incoming: Color,
    pub on_incoming: Color,
    pub dark: bool,
}

/// Complete Material 3 Expressive surface & semantic token palette passed to widgets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct M3Palette {
    pub dark: bool,
    pub gold: bool,
    pub amoled: bool,
    pub ultra_expressive: bool,
    pub shapes: M3Shapes,

    pub primary: Color,
    pub on_primary: Color,
    pub primary_container: Color,
    pub on_primary_container: Color,

    pub secondary: Color,
    pub on_secondary: Color,
    pub secondary_container: Color,
    pub on_secondary_container: Color,

    pub tertiary: Color,
    pub on_tertiary: Color,
    pub tertiary_container: Color,
    pub on_tertiary_container: Color,

    pub error: Color,
    pub on_error: Color,
    pub error_container: Color,
    pub on_error_container: Color,

    pub background: Color,
    pub surface: Color,
    pub on_surface: Color,
    pub on_surface_variant: Color,
    pub outline: Color,
    pub outline_variant: Color,

    pub surface_container_lowest: Color,
    pub surface_container_low: Color,
    pub surface_container: Color,
    pub surface_container_high: Color,
    pub surface_container_highest: Color,

    pub chat: ChatColors,
}

#[derive(Debug, Clone, Copy)]
struct AccentSpec {
    swatch: Color,
    light_primary: Color,
    light_on_primary: Color,
    light_primary_container: Color,
    light_on_primary_container: Color,
    light_secondary: Color,
    light_on_secondary: Color,
    light_secondary_container: Color,
    light_on_secondary_container: Color,
    light_outgoing: Color,
    light_on_outgoing: Color,
    light_tinted_bg: Color,
    dark_primary: Color,
    dark_on_primary: Color,
    dark_primary_container: Color,
    dark_on_primary_container: Color,
    dark_secondary: Color,
    dark_on_secondary: Color,
    dark_secondary_container: Color,
    dark_on_secondary_container: Color,
    dark_outgoing: Color,
    dark_on_outgoing: Color,
    dark_tinted_bg: Color,
}

fn accent_spec(accent: ChatAccent) -> AccentSpec {
    match accent {
        ChatAccent::Ultramarine => AccentSpec {
            swatch: hex(0x2C6BED),
            light_primary: hex(0x2C6BED),
            light_on_primary: hex(0xFFFFFF),
            light_primary_container: hex(0xDCE5FF),
            light_on_primary_container: hex(0x00194A),
            light_secondary: hex(0x535E78),
            light_on_secondary: hex(0xFFFFFF),
            light_secondary_container: hex(0xDCE3FA),
            light_on_secondary_container: hex(0x101B32),
            light_outgoing: hex(0x2C6BED),
            light_on_outgoing: hex(0xFFFFFF),
            light_tinted_bg: hex(0xF3F6FD),
            dark_primary: hex(0xB3C7FF),
            dark_on_primary: hex(0x002B75),
            dark_primary_container: hex(0x1B44A8),
            dark_on_primary_container: hex(0xDCE5FF),
            dark_secondary: hex(0xBCC6E0),
            dark_on_secondary: hex(0x263047),
            dark_secondary_container: hex(0x3C4760),
            dark_on_secondary_container: hex(0xDCE3FA),
            dark_outgoing: hex(0x2C6BED),
            dark_on_outgoing: hex(0xFFFFFF),
            dark_tinted_bg: hex(0x121A2B),
        },
        ChatAccent::Gold => AccentSpec {
            swatch: hex(0xE6C275),
            light_primary: hex(0x8C6616),
            light_on_primary: hex(0xFFFFFF),
            light_primary_container: hex(0xF6E3B7),
            light_on_primary_container: hex(0x2B1D00),
            light_secondary: hex(0x6B5D47),
            light_on_secondary: hex(0xFFFFFF),
            light_secondary_container: hex(0xF2E2C9),
            light_on_secondary_container: hex(0x241A0B),
            light_outgoing: hex(0x9C7219),
            light_on_outgoing: hex(0xFFFFFF),
            light_tinted_bg: hex(0xFAF6EE),
            dark_primary: hex(0xE6C275),
            dark_on_primary: hex(0x1A1206),
            dark_primary_container: hex(0x2A2419),
            dark_on_primary_container: hex(0xE6C275),
            dark_secondary: hex(0xC9C0B5),
            dark_on_secondary: hex(0x1A1206),
            dark_secondary_container: hex(0x221E1A),
            dark_on_secondary_container: hex(0xEAE1D9),
            dark_outgoing: hex(0xE6C275),
            dark_on_outgoing: hex(0x1A1206),
            dark_tinted_bg: hex(0x211B11),
        },
        ChatAccent::Crimson => AccentSpec {
            swatch: hex(0xC93B4B),
            light_primary: hex(0xC93B4B),
            light_on_primary: hex(0xFFFFFF),
            light_primary_container: hex(0xFFDADE),
            light_on_primary_container: hex(0x40000D),
            light_secondary: hex(0x765659),
            light_on_secondary: hex(0xFFFFFF),
            light_secondary_container: hex(0xFFDADE),
            light_on_secondary_container: hex(0x2C1518),
            light_outgoing: hex(0xC93B4B),
            light_on_outgoing: hex(0xFFFFFF),
            light_tinted_bg: hex(0xFDF4F5),
            dark_primary: hex(0xFFB2B9),
            dark_on_primary: hex(0x670019),
            dark_primary_container: hex(0x911B2D),
            dark_on_primary_container: hex(0xFFDADE),
            dark_secondary: hex(0xE5BDC0),
            dark_on_secondary: hex(0x44292C),
            dark_secondary_container: hex(0x5C3F42),
            dark_on_secondary_container: hex(0xFFDADE),
            dark_outgoing: hex(0xB53242),
            dark_on_outgoing: hex(0xFFFFFF),
            dark_tinted_bg: hex(0x241418),
        },
        ChatAccent::Forest => AccentSpec {
            swatch: hex(0x1E7D54),
            light_primary: hex(0x1E7D54),
            light_on_primary: hex(0xFFFFFF),
            light_primary_container: hex(0xC4F1D7),
            light_on_primary_container: hex(0x002113),
            light_secondary: hex(0x4E6356),
            light_on_secondary: hex(0xFFFFFF),
            light_secondary_container: hex(0xD0E8D8),
            light_on_secondary_container: hex(0x0B1F15),
            light_outgoing: hex(0x1E7D54),
            light_on_outgoing: hex(0xFFFFFF),
            light_tinted_bg: hex(0xF3F9F5),
            dark_primary: hex(0x8CD9B0),
            dark_on_primary: hex(0x003822),
            dark_primary_container: hex(0x0E5E3D),
            dark_on_primary_container: hex(0xC4F1D7),
            dark_secondary: hex(0xB4CCBC),
            dark_on_secondary: hex(0x203529),
            dark_secondary_container: hex(0x364B3F),
            dark_on_secondary_container: hex(0xD0E8D8),
            dark_outgoing: hex(0x1B704B),
            dark_on_outgoing: hex(0xFFFFFF),
            dark_tinted_bg: hex(0x112119),
        },
        ChatAccent::Plum => AccentSpec {
            swatch: hex(0x7B46B8),
            light_primary: hex(0x7B46B8),
            light_on_primary: hex(0xFFFFFF),
            light_primary_container: hex(0xEEDCFF),
            light_on_primary_container: hex(0x2B0053),
            light_secondary: hex(0x645A70),
            light_on_secondary: hex(0xFFFFFF),
            light_secondary_container: hex(0xEBDEF7),
            light_on_secondary_container: hex(0x20182A),
            light_outgoing: hex(0x7B46B8),
            light_on_outgoing: hex(0xFFFFFF),
            light_tinted_bg: hex(0xF8F4FC),
            dark_primary: hex(0xD9B9FF),
            dark_on_primary: hex(0x471082),
            dark_primary_container: hex(0x612C9D),
            dark_on_primary_container: hex(0xEEDCFF),
            dark_secondary: hex(0xCFC1DB),
            dark_on_secondary: hex(0x352D40),
            dark_secondary_container: hex(0x4C4357),
            dark_on_secondary_container: hex(0xEBDEF7),
            dark_outgoing: hex(0x7340AE),
            dark_on_outgoing: hex(0xFFFFFF),
            dark_tinted_bg: hex(0x1D1428),
        },
        ChatAccent::Teal => AccentSpec {
            swatch: hex(0x0E7C86),
            light_primary: hex(0x0E7C86),
            light_on_primary: hex(0xFFFFFF),
            light_primary_container: hex(0xBDF0F5),
            light_on_primary_container: hex(0x002023),
            light_secondary: hex(0x4A6366),
            light_on_secondary: hex(0xFFFFFF),
            light_secondary_container: hex(0xCDE7EA),
            light_on_secondary_container: hex(0x051F22),
            light_outgoing: hex(0x0E7C86),
            light_on_outgoing: hex(0xFFFFFF),
            light_tinted_bg: hex(0xF2F9FA),
            dark_primary: hex(0x83D4DD),
            dark_on_primary: hex(0x00363C),
            dark_primary_container: hex(0x005D66),
            dark_on_primary_container: hex(0xBDF0F5),
            dark_secondary: hex(0xB1CBCE),
            dark_on_secondary: hex(0x1C3437),
            dark_secondary_container: hex(0x334B4E),
            dark_on_secondary_container: hex(0xCDE7EA),
            dark_outgoing: hex(0x0E707A),
            dark_on_outgoing: hex(0xFFFFFF),
            dark_tinted_bg: hex(0x102022),
        },
        ChatAccent::Slate => AccentSpec {
            swatch: hex(0x4B5A6E),
            light_primary: hex(0x4B5A6E),
            light_on_primary: hex(0xFFFFFF),
            light_primary_container: hex(0xD6E3F5),
            light_on_primary_container: hex(0x0F1D2E),
            light_secondary: hex(0x565F6D),
            light_on_secondary: hex(0xFFFFFF),
            light_secondary_container: hex(0xDAE3F0),
            light_on_secondary_container: hex(0x131C28),
            light_outgoing: hex(0x4B5A6E),
            light_on_outgoing: hex(0xFFFFFF),
            light_tinted_bg: hex(0xF4F6F9),
            dark_primary: hex(0xB7C7DC),
            dark_on_primary: hex(0x213042),
            dark_primary_container: hex(0x39485C),
            dark_on_primary_container: hex(0xD6E3F5),
            dark_secondary: hex(0xBEC7D5),
            dark_on_secondary: hex(0x28313E),
            dark_secondary_container: hex(0x3F4755),
            dark_on_secondary_container: hex(0xDAE3F0),
            dark_outgoing: hex(0x445367),
            dark_on_outgoing: hex(0xFFFFFF),
            dark_tinted_bg: hex(0x171C24),
        },
    }
}

/// Signature swatch color shown for a `ChatAccent` option in Settings & Chat Info.
pub fn accent_swatch_color(accent: ChatAccent) -> Color {
    accent_spec(accent).swatch
}

/// Generates a Material 3 Expressive `AccentSpec` dynamically from a Windows DWM `#RRGGBB` accent color.
fn dynamic_accent_spec(seed: Color) -> AccentSpec {
    let white = hex(0xFFFFFF);
    let black = hex(0x000000);
    let light_primary = if luminance(seed) > 0.65 {
        lerp_color(seed, black, 0.35)
    } else {
        seed
    };
    let light_on_primary = if luminance(light_primary) > 0.55 {
        hex(0x121214)
    } else {
        white
    };
    let light_primary_container = lerp_color(white, seed, 0.22);
    let light_on_primary_container = lerp_color(seed, black, 0.68);
    let light_secondary = lerp_color(hex(0x5B5E68), seed, 0.25);
    let light_secondary_container = lerp_color(white, light_secondary, 0.18);
    let light_on_secondary_container = lerp_color(light_secondary, black, 0.65);

    let dark_primary = lerp_color(seed, white, 0.52);
    let dark_on_primary = lerp_color(seed, black, 0.72);
    let dark_primary_container = lerp_color(seed, black, 0.38);
    let dark_on_primary_container = lerp_color(seed, white, 0.80);
    let dark_secondary = lerp_color(hex(0xC2C5D0), seed, 0.20);
    let dark_on_secondary = lerp_color(dark_secondary, black, 0.72);
    let dark_secondary_container = lerp_color(hex(0x2D2F36), seed, 0.18);
    let dark_on_secondary_container = lerp_color(seed, white, 0.82);

    let dark_outgoing = lerp_color(seed, black, 0.08);
    let dark_on_outgoing = if luminance(dark_outgoing) > 0.58 {
        hex(0x121214)
    } else {
        white
    };

    AccentSpec {
        swatch: seed,
        light_primary,
        light_on_primary,
        light_primary_container,
        light_on_primary_container,
        light_secondary,
        light_on_secondary: white,
        light_secondary_container,
        light_on_secondary_container,
        light_outgoing: light_primary,
        light_on_outgoing: light_on_primary,
        light_tinted_bg: lerp_color(white, seed, 0.045),
        dark_primary,
        dark_on_primary,
        dark_primary_container,
        dark_on_primary_container,
        dark_secondary,
        dark_on_secondary,
        dark_secondary_container,
        dark_on_secondary_container,
        dark_outgoing,
        dark_on_outgoing,
        dark_tinted_bg: lerp_color(hex(0x121214), seed, 0.12),
    }
}

/// Resolves dark mode boolean from `ThemeMode` and detected OS dark preference.
pub fn resolve_dark_mode(mode: ThemeMode, system_dark: bool) -> bool {
    match mode {
        ThemeMode::System => system_dark,
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
    }
}

impl M3Palette {
    /// Builds the full Material 3 Expressive palette matching `Theme.kt`'s `AppTheme`.
    pub fn from_settings(
        appearance: &AppearanceSettings,
        system_dark: bool,
        system_accent_hex: Option<&str>,
        chat_accent_override: Option<ChatAccent>,
    ) -> Self {
        let dark = resolve_dark_mode(appearance.theme_mode, system_dark);
        let dynamic_seed = if appearance.dynamic_color && chat_accent_override.is_none() {
            system_accent_hex.and_then(parse_hex_color)
        } else {
            None
        };
        let active_accent = chat_accent_override.unwrap_or(appearance.accent);
        let gold = dynamic_seed.is_none() && active_accent == ChatAccent::Gold;
        let gold_dark = gold && dark;
        let spec = match dynamic_seed {
            Some(seed) => dynamic_accent_spec(seed),
            None => accent_spec(active_accent),
        };

        let mut p = if gold_dark {
            Self {
                dark: true,
                gold: true,
                amoled: false,
                ultra_expressive: appearance.ultra_expressive,
                shapes: GOLD_SHAPES,
                primary: hex(0xE6C275),
                on_primary: hex(0x1A1206),
                primary_container: hex(0x2A2419),
                on_primary_container: hex(0xE6C275),
                secondary: hex(0xC9C0B5),
                on_secondary: hex(0x1A1206),
                secondary_container: hex(0x221E1A),
                on_secondary_container: hex(0xEAE1D9),
                tertiary: hex(0xD9A98B),
                on_tertiary: hex(0x1A1206),
                tertiary_container: hex(0x221E1A),
                on_tertiary_container: hex(0xEAE1D9),
                error: hex(0xE07A5F),
                on_error: hex(0x2B0E06),
                error_container: hex(0x4A2218),
                on_error_container: hex(0xFFDAD0),
                background: hex(0x14120F),
                surface: hex(0x14120F),
                on_surface: hex(0xEAE1D9),
                on_surface_variant: hex(0x8C8378),
                outline: hex(0x3D362E),
                outline_variant: hex(0x2E2923),
                surface_container_lowest: hex(0x0F0D0B),
                surface_container_low: hex(0x1A1714),
                surface_container: hex(0x1A1714),
                surface_container_high: hex(0x221E1A),
                surface_container_highest: hex(0x2A2520),
                chat: ChatColors {
                    chat_bg: if appearance.tinted_background {
                        spec.dark_tinted_bg
                    } else {
                        hex(0x14120F)
                    },
                    outgoing: hex(0xE6C275),
                    on_outgoing: hex(0x1A1206),
                    incoming: hex(0x221E1A),
                    on_incoming: hex(0xEAE1D9),
                    dark: true,
                },
            }
        } else if dark {
            let base_bg = hex(0x121214);
            Self {
                dark: true,
                gold,
                amoled: false,
                ultra_expressive: appearance.ultra_expressive,
                shapes: if gold { GOLD_SHAPES } else { EXPRESSIVE_SHAPES },
                primary: spec.dark_primary,
                on_primary: spec.dark_on_primary,
                primary_container: spec.dark_primary_container,
                on_primary_container: spec.dark_on_primary_container,
                secondary: spec.dark_secondary,
                on_secondary: spec.dark_on_secondary,
                secondary_container: spec.dark_secondary_container,
                on_secondary_container: spec.dark_on_secondary_container,
                tertiary: hex(0xE1BBDC),
                on_tertiary: hex(0x412741),
                tertiary_container: hex(0x5A3D58),
                on_tertiary_container: hex(0xFED7F9),
                error: hex(0xFFB4AB),
                on_error: hex(0x690005),
                error_container: hex(0x93000A),
                on_error_container: hex(0xFFDAD6),
                background: base_bg,
                surface: base_bg,
                on_surface: hex(0xE4E2E6),
                on_surface_variant: hex(0xA9AAB4),
                outline: hex(0x90909A),
                outline_variant: hex(0x45464F),
                surface_container_lowest: hex(0x0D0D0F),
                surface_container_low: hex(0x1A1A1D),
                surface_container: hex(0x1E1E21),
                surface_container_high: hex(0x28282B),
                surface_container_highest: hex(0x333336),
                chat: ChatColors {
                    chat_bg: if appearance.tinted_background {
                        spec.dark_tinted_bg
                    } else {
                        base_bg
                    },
                    outgoing: spec.dark_outgoing,
                    on_outgoing: spec.dark_on_outgoing,
                    incoming: hex(0x2B2C30),
                    on_incoming: hex(0xE4E4E7),
                    dark: true,
                },
            }
        } else {
            let base_bg = hex(0xFFFFFF);
            Self {
                dark: false,
                gold,
                amoled: false,
                ultra_expressive: appearance.ultra_expressive,
                shapes: if gold { GOLD_SHAPES } else { EXPRESSIVE_SHAPES },
                primary: spec.light_primary,
                on_primary: spec.light_on_primary,
                primary_container: spec.light_primary_container,
                on_primary_container: spec.light_on_primary_container,
                secondary: spec.light_secondary,
                on_secondary: spec.light_on_secondary,
                secondary_container: spec.light_secondary_container,
                on_secondary_container: spec.light_on_secondary_container,
                tertiary: hex(0x735471),
                on_tertiary: hex(0xFFFFFF),
                tertiary_container: hex(0xFED7F9),
                on_tertiary_container: hex(0x2A122B),
                error: hex(0xBA1A1A),
                on_error: hex(0xFFFFFF),
                error_container: hex(0xFFDAD6),
                on_error_container: hex(0x410002),
                background: base_bg,
                surface: base_bg,
                on_surface: hex(0x1B1B1F),
                on_surface_variant: hex(0x5E5F67),
                outline: hex(0x767680),
                outline_variant: hex(0xC6C6D0),
                surface_container_lowest: hex(0xFFFFFF),
                surface_container_low: hex(0xF6F6FA),
                surface_container: hex(0xF0F0F5),
                surface_container_high: hex(0xEAEAEF),
                surface_container_highest: hex(0xE4E4E9),
                chat: ChatColors {
                    chat_bg: if appearance.tinted_background {
                        spec.light_tinted_bg
                    } else {
                        base_bg
                    },
                    outgoing: spec.light_outgoing,
                    on_outgoing: spec.light_on_outgoing,
                    incoming: hex(0xEBECEF),
                    on_incoming: hex(0x1B1B1F),
                    dark: false,
                },
            }
        };

        // Pure black (AMOLED): only in dark mode; accents, bubbles, and text stay intact.
        if dark && appearance.amoled_black {
            p.amoled = true;
            p.background = hex(0x000000);
            p.surface = hex(0x000000);
            p.surface_container_lowest = hex(0x000000);
            p.surface_container_low = hex(0x0B0B0C);
            p.surface_container = hex(0x121214);
            p.surface_container_high = hex(0x1A1A1C);
            p.surface_container_highest = hex(0x222225);
            p.chat.chat_bg = if appearance.tinted_background {
                lerp_color(hex(0x000000), p.primary, 0.09)
            } else {
                hex(0x000000)
            };
        }

        p
    }

    /// Returns a copy of this palette with per-chat accent override applied for the chat pane.
    pub fn with_chat_accent(
        &self,
        appearance: &AppearanceSettings,
        system_dark: bool,
        system_accent_hex: Option<&str>,
        override_accent: Option<ChatAccent>,
    ) -> Self {
        match override_accent {
            Some(acc) => Self::from_settings(appearance, system_dark, system_accent_hex, Some(acc)),
            None => *self,
        }
    }
}

/// Letter avatar container & content colors (exact 12-color `AvatarPalette` from `Theme.kt`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AvatarColors {
    pub container: Color,
    pub content: Color,
}

pub const AVATAR_PALETTE: [AvatarColors; 12] = [
    AvatarColors { container: hex(0xDCE5FD), content: hex(0x1F4FD1) }, // blue
    AvatarColors { container: hex(0xD6ECF6), content: hex(0x0B6A96) }, // sky
    AvatarColors { container: hex(0xCFEDE6), content: hex(0x0B6F5C) }, // teal
    AvatarColors { container: hex(0xD9EDD3), content: hex(0x2E7A1E) }, // green
    AvatarColors { container: hex(0xECEBCB), content: hex(0x6B6512) }, // olive
    AvatarColors { container: hex(0xFCEBC8), content: hex(0x8A5A00) }, // amber
    AvatarColors { container: hex(0xFDDFD0), content: hex(0xB24A12) }, // orange
    AvatarColors { container: hex(0xFBD9DA), content: hex(0xB3261E) }, // red
    AvatarColors { container: hex(0xF9D9EA), content: hex(0xA8216E) }, // pink
    AvatarColors { container: hex(0xEBDDFB), content: hex(0x6D3CC4) }, // purple
    AvatarColors { container: hex(0xE0E0F8), content: hex(0x4A4AB8) }, // indigo
    AvatarColors { container: hex(0xDEE1E6), content: hex(0x4B5563) }, // slate
];

/// Deterministic avatar colors matching Android `avatarColors(key)`.
pub fn avatar_colors(key: &str) -> AvatarColors {
    AVATAR_PALETTE[avatar_color_index(key, AVATAR_PALETTE.len())]
}

/// Theme-aware avatar colors: crisp pastels in light mode, toned-down deep tint + pastel glyph in
/// dark mode so letter avatars don't glare against dark panes.
pub fn avatar_colors_for_theme(key: &str, dark: bool) -> AvatarColors {
    let c = avatar_colors(key);
    if dark {
        AvatarColors {
            container: lerp_color(hex(0x1F2024), c.content, 0.42),
            content: c.container,
        }
    } else {
        c
    }
}

/// Group member name color on incoming bubbles, readable in both light & dark modes.
pub fn sender_name_color(key: &str, dark: bool) -> Color {
    let c = avatar_colors(key);
    if dark {
        c.container
    } else {
        c.content
    }
}

// ============================================================================
// Shape and surface helpers shared by the widgets
// ============================================================================

/// Corner radius helper for Material 3 Expressive stacked settings cards (`24px` outer / `6px` inner).
pub fn expressive_group_radius(index: usize, count: usize) -> Radius {
    if count <= 1 {
        Radius::from(24.0)
    } else if index == 0 {
        Radius {
            top_left: 24.0,
            top_right: 24.0,
            bottom_right: 6.0,
            bottom_left: 6.0,
        }
    } else if index + 1 == count {
        Radius {
            top_left: 6.0,
            top_right: 6.0,
            bottom_right: 24.0,
            bottom_left: 24.0,
        }
    } else {
        Radius::from(6.0)
    }
}

/// Grouped message bubble radius (`20px` outer / `4px` inner tail corners).
pub fn grouped_bubble_radius(is_self: bool, first_of_run: bool, last_of_run: bool) -> Radius {
    let big = 20.0;
    let small = 4.0;
    if is_self {
        Radius {
            top_left: big,
            bottom_left: big,
            top_right: if first_of_run { big } else { small },
            bottom_right: if last_of_run { big } else { small },
        }
    } else {
        Radius {
            top_right: big,
            bottom_right: big,
            top_left: if first_of_run { big } else { small },
            bottom_left: if last_of_run { big } else { small },
        }
    }
}

/// M3 `inverseSurface` (snackbars), derived from the palette like Compose's baseline schemes.
pub fn inverse_surface(p: &M3Palette) -> Color {
    if p.dark {
        p.on_surface
    } else {
        hex(0x303034)
    }
}

/// M3 `inverseOnSurface` (snackbar text).
pub fn inverse_on_surface(p: &M3Palette) -> Color {
    if p.dark {
        hex(0x303034)
    } else {
        hex(0xF2F0F4)
    }
}

/// M3 scrim behind dialogs and sheets (32% black).
pub const SCRIM: Color = Color::from_rgba(0.0, 0.0, 0.0, 0.32);

/// Level-3 elevation shadow (dialogs, menus, FAB) for the palette's light/dark mode.
pub fn elevation_shadow(p: &M3Palette, level: u8) -> Vec<gpui_kit::BoxShadow> {
    let (y, blur, alpha) = match level {
        0 => return Vec::new(),
        1 => (1.0, 3.0, if p.dark { 0.40 } else { 0.14 }),
        2 => (2.0, 6.0, if p.dark { 0.42 } else { 0.16 }),
        3 => (4.0, 12.0, if p.dark { 0.45 } else { 0.18 }),
        _ => (6.0, 18.0, if p.dark { 0.50 } else { 0.22 }),
    };
    vec![gpui_kit::BoxShadow {
        color: Color::from_rgba(0.0, 0.0, 0.0, alpha).into(),
        offset: gpui_kit::point(gpui_kit::px(0.0), gpui_kit::px(y)),
        blur_radius: gpui_kit::px(blur),
        spread_radius: gpui_kit::px(0.0),
        inset: false,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_seven_accents_resolve_in_light_and_dark() {
        for accent in ChatAccent::ALL {
            let mut app = AppearanceSettings::default();
            app.accent = accent;
            app.theme_mode = ThemeMode::Light;
            let light = M3Palette::from_settings(&app, false, None, None);
            assert!(!light.dark);
            assert_eq!(light.background, hex(0xFFFFFF));

            app.theme_mode = ThemeMode::Dark;
            let dark = M3Palette::from_settings(&app, false, None, None);
            assert!(dark.dark);
            if accent == ChatAccent::Gold {
                assert_eq!(dark.background, hex(0x14120F));
                assert_eq!(dark.primary, hex(0xE6C275));
                assert_eq!(dark.shapes, GOLD_SHAPES);
            } else {
                assert_eq!(dark.background, hex(0x121214));
                assert_eq!(dark.shapes, EXPRESSIVE_SHAPES);
            }
        }
    }

    #[test]
    fn amoled_pure_black_surface_ladder_matches_android() {
        let app = AppearanceSettings {
            theme_mode: ThemeMode::Dark,
            amoled_black: true,
            ..Default::default()
        };
        let p = M3Palette::from_settings(&app, true, None, None);
        assert!(p.amoled);
        assert_eq!(p.background, hex(0x000000));
        assert_eq!(p.surface_container_lowest, hex(0x000000));
        assert_eq!(p.surface_container_low, hex(0x0B0B0C));
        assert_eq!(p.surface_container, hex(0x121214));
        assert_eq!(p.surface_container_high, hex(0x1A1A1C));
        assert_eq!(p.surface_container_highest, hex(0x222225));
        assert_eq!(p.chat.chat_bg, hex(0x000000));
    }

    #[test]
    fn dynamic_windows_accent_generates_custom_palette() {
        let app = AppearanceSettings {
            theme_mode: ThemeMode::Light,
            dynamic_color: true,
            ..Default::default()
        };
        let p = M3Palette::from_settings(&app, false, Some("#0078D4"), None);
        assert_eq!(p.primary, hex(0x0078D4));
        assert_ne!(p.primary_container, hex(0xDCE5FF));
    }

    #[test]
    fn expressive_group_and_bubble_radii() {
        assert_eq!(expressive_group_radius(0, 1), Radius::from(24.0));
        let top = expressive_group_radius(0, 3);
        assert_eq!(top.top_left, 24.0);
        assert_eq!(top.bottom_left, 6.0);
        let mid = grouped_bubble_radius(true, false, false);
        assert_eq!(mid.top_left, 20.0);
        assert_eq!(mid.top_right, 4.0);
        assert_eq!(mid.bottom_right, 4.0);
    }
}
