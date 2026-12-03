//! Material 3 Expressive type scale on bundled Roboto, matching `ExpressiveTypography` in
//! `zalom3ui/android/.../ui/Theme.kt`.
//!
//! Sizes are Compose `sp` values used 1:1 as logical pixels, with M3 line heights. Compose's
//! `FontWeight.SemiBold` is drawn with Roboto Bold, because the static Roboto release has no 600 face.
//!
//! Every helper returns a GPUI `Div` that holds the text, so callers keep styling it:
//! `ty::body_large(name).text_color(p.on_surface).truncate()`. GPUI's text system falls back to
//! system fonts (Segoe UI Emoji on Windows) for emoji and symbols Roboto lacks.

use gpui_kit::{div, px, Div, FontWeight, ParentElement, SharedString, Styled};

/// Roboto faces embedded in the executable (Regular, Medium, Bold, Italic).
pub const ROBOTO_FONTS: [&[u8]; 4] = [
    include_bytes!("../../assets/fonts/Roboto-Regular.ttf"),
    include_bytes!("../../assets/fonts/Roboto-Medium.ttf"),
    include_bytes!("../../assets/fonts/Roboto-Bold.ttf"),
    include_bytes!("../../assets/fonts/Roboto-Italic.ttf"),
];

/// Family name of the bundled faces.
pub const ROBOTO: &str = "Roboto";

pub const REGULAR: FontWeight = FontWeight::NORMAL;
pub const MEDIUM: FontWeight = FontWeight::MEDIUM;
/// Compose `FontWeight.SemiBold` (static Roboto has no 600 face, so this is Bold).
pub const SEMIBOLD: FontWeight = FontWeight::BOLD;
pub const BOLD: FontWeight = FontWeight::BOLD;

/// Registers the bundled Roboto faces with GPUI's text system. Call once at startup.
pub fn register_fonts(cx: &mut gpui_kit::App) {
    let fonts = ROBOTO_FONTS
        .iter()
        .map(|bytes| std::borrow::Cow::Borrowed(*bytes))
        .collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        tracing::warn!("Failed to register bundled Roboto fonts: {err}");
    }
}

/// A text container in the M3 style: Roboto at `size` px, `weight`, `line_height` px.
pub fn styled(s: impl Into<SharedString>, size: f32, weight: FontWeight, line_height: f32) -> Div {
    div()
        .font_family(ROBOTO)
        .text_size(px(size))
        .font_weight(weight)
        .line_height(px(line_height))
        .child(s.into())
}

/// Plain body text at an arbitrary size (line height 1.4x).
pub fn text(s: impl Into<SharedString>, size: f32) -> Div {
    styled(s, size, REGULAR, (size * 1.4).round())
}

/// `headlineMedium`: 28, Bold (expanded top app bar titles).
pub fn headline_medium(s: impl Into<SharedString>) -> Div {
    styled(s, 28.0, BOLD, 36.0)
}

/// `headlineSmall`: 24, SemiBold.
pub fn headline_small(s: impl Into<SharedString>) -> Div {
    styled(s, 24.0, SEMIBOLD, 32.0)
}

/// `titleLarge`: 22, SemiBold (top app bar titles, dialog titles).
pub fn title_large(s: impl Into<SharedString>) -> Div {
    styled(s, 22.0, SEMIBOLD, 28.0)
}

/// `titleMedium`: 16, SemiBold (chat names, sheet titles).
pub fn title_medium(s: impl Into<SharedString>) -> Div {
    styled(s, 16.0, SEMIBOLD, 24.0)
}

/// `titleSmall`: 14, Medium (section headers use it with SemiBold).
pub fn title_small(s: impl Into<SharedString>) -> Div {
    styled(s, 14.0, MEDIUM, 20.0)
}

/// `bodyLarge`: 15.5 (message text, list item titles).
pub fn body_large(s: impl Into<SharedString>) -> Div {
    styled(s, 15.5, REGULAR, 22.0)
}

/// `bodyMedium`: 14 (previews, supporting text).
pub fn body_medium(s: impl Into<SharedString>) -> Div {
    styled(s, 14.0, REGULAR, 20.0)
}

/// `bodySmall`: 12 (hints, subtitles).
pub fn body_small(s: impl Into<SharedString>) -> Div {
    styled(s, 12.0, REGULAR, 16.0)
}

/// `labelLarge`: 14, Medium (buttons, chips, filter pills).
pub fn label_large(s: impl Into<SharedString>) -> Div {
    styled(s, 14.0, MEDIUM, 20.0)
}

/// `labelMedium`: 12, Medium (list times, badges, day headers).
pub fn label_medium(s: impl Into<SharedString>) -> Div {
    styled(s, 12.0, MEDIUM, 16.0)
}

/// `labelSmall`: 11, Medium (bubble times, toolbar labels).
pub fn label_small(s: impl Into<SharedString>) -> Div {
    styled(s, 11.0, MEDIUM, 16.0)
}
