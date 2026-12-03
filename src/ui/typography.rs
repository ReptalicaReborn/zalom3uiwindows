//! Material 3 Expressive type scale on bundled Roboto, matching `ExpressiveTypography` in
//! `zalom3ui/android/.../ui/Theme.kt`.
//!
//! Sizes are Compose `sp` values used 1:1 as logical pixels. Compose's `FontWeight.SemiBold` is drawn
//! with Roboto Bold, because the static Roboto release has no 600 face.
//!
//! Every helper uses advanced shaping, so emoji and combining marks in names and messages fall back to
//! system fonts (Segoe UI Emoji) the way Android does.

use iced::font::{Style, Weight};
use iced::widget::text::{IntoFragment, Shaping, Wrapping};
use iced::widget::Text;
use iced::Font;

/// Roboto faces embedded in the executable (Regular, Medium, Bold, Italic).
pub const ROBOTO_FONTS: [&[u8]; 4] = [
    include_bytes!("../../assets/fonts/Roboto-Regular.ttf"),
    include_bytes!("../../assets/fonts/Roboto-Medium.ttf"),
    include_bytes!("../../assets/fonts/Roboto-Bold.ttf"),
    include_bytes!("../../assets/fonts/Roboto-Italic.ttf"),
];

pub const ROBOTO: Font = Font::with_name("Roboto");
pub const MEDIUM: Font = Font {
    weight: Weight::Medium,
    ..ROBOTO
};
/// Compose `FontWeight.SemiBold` (static Roboto has no 600 face, so this is Bold).
pub const SEMIBOLD: Font = Font {
    weight: Weight::Bold,
    ..ROBOTO
};
pub const BOLD: Font = Font {
    weight: Weight::Bold,
    ..ROBOTO
};
pub const ITALIC: Font = Font {
    style: Style::Italic,
    ..ROBOTO
};

fn styled<'a>(s: impl IntoFragment<'a>, size: f32, font: Font) -> Text<'a> {
    text(s).size(size).font(font).shaping(Shaping::Advanced)
}

/// One line of text, cut off at the edge of the space it gets (Compose's `maxLines = 1`). Text that
/// doesn't wrap would otherwise draw on past its bounds, over whatever sits beside it.
pub fn one_line<'a, Message: 'a>(t: Text<'a>) -> iced::Element<'a, Message> {
    iced::widget::container(t.wrapping(Wrapping::None)).clip(true).into()
}

/// Drop-in for `iced::widget::text` with advanced shaping. iced's default (basic) shaping does no font
/// fallback, so emoji and symbols such as ✓ ✨ would draw as empty boxes in Roboto.
pub fn text<'a>(s: impl IntoFragment<'a>) -> Text<'a> {
    iced::widget::text(s).shaping(Shaping::Advanced)
}

/// `headlineMedium`: 28, Bold (expanded top app bar titles).
pub fn headline_medium<'a>(s: impl IntoFragment<'a>) -> Text<'a> {
    styled(s, 28.0, BOLD)
}

/// `headlineSmall`: 24, SemiBold.
pub fn headline_small<'a>(s: impl IntoFragment<'a>) -> Text<'a> {
    styled(s, 24.0, SEMIBOLD)
}

/// `titleLarge`: 22, SemiBold (top app bar titles, dialog titles).
pub fn title_large<'a>(s: impl IntoFragment<'a>) -> Text<'a> {
    styled(s, 22.0, SEMIBOLD)
}

/// `titleMedium`: 16, SemiBold (chat names, sheet titles).
pub fn title_medium<'a>(s: impl IntoFragment<'a>) -> Text<'a> {
    styled(s, 16.0, SEMIBOLD)
}

/// `titleSmall`: 14, Medium (section headers use it with SemiBold).
pub fn title_small<'a>(s: impl IntoFragment<'a>) -> Text<'a> {
    styled(s, 14.0, MEDIUM)
}

/// `bodyLarge`: 15.5 (message text, list item titles).
pub fn body_large<'a>(s: impl IntoFragment<'a>) -> Text<'a> {
    styled(s, 15.5, ROBOTO)
}

/// `bodyMedium`: 14 (previews, supporting text).
pub fn body_medium<'a>(s: impl IntoFragment<'a>) -> Text<'a> {
    styled(s, 14.0, ROBOTO)
}

/// `bodySmall`: 12 (hints, subtitles).
pub fn body_small<'a>(s: impl IntoFragment<'a>) -> Text<'a> {
    styled(s, 12.0, ROBOTO)
}

/// `labelLarge`: 14, Medium (buttons, chips, filter pills).
pub fn label_large<'a>(s: impl IntoFragment<'a>) -> Text<'a> {
    styled(s, 14.0, MEDIUM)
}

/// `labelMedium`: 12, Medium (list times, badges, day headers).
pub fn label_medium<'a>(s: impl IntoFragment<'a>) -> Text<'a> {
    styled(s, 12.0, MEDIUM)
}

/// `labelSmall`: 11, Medium (bubble times, toolbar labels).
pub fn label_small<'a>(s: impl IntoFragment<'a>) -> Text<'a> {
    styled(s, 11.0, MEDIUM)
}
