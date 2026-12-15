//! Material 3 Expressive type scale on bundled Roboto, matching `ExpressiveTypography` in
//! `zalom3ui/android/.../ui/Theme.kt`.
//!
//! Sizes are Compose `sp` values used 1:1 as logical pixels, with M3 line heights. Compose's
//! `FontWeight.SemiBold` is drawn with Roboto Bold, because the static Roboto release has no 600 face.
//!
//! Every helper returns a GPUI `Div` that holds the text, so callers keep styling it:
//! `ty::body_large(name).text_color(p.on_surface).truncate()`. GPUI's text system falls back to
//! system fonts (Segoe UI Emoji on Windows) for emoji and symbols Roboto lacks.

use std::sync::OnceLock;

use gpui_kit::{div, px, Div, Font, FontFallbacks, FontWeight, ParentElement, SharedString, Styled};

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

/// Cached emoji/symbol fallback chain computed once at startup.
///
/// On Linux distributions that ship COLRv1-only `Noto-COLRv1.ttf` (such as Fedora 42+),
/// GPUI's `swash` glyph rasterizer cannot render COLRv1 tables and draws blank boxes whenever
/// `cosmic-text` falls back to `"Noto Color Emoji"`. Putting outline-based fallback families
/// that pass GPUI's `load_family` check (`Symbola`, `DejaVu Sans`, `FreeSans`) into
/// `FontFallbacks` lets `cosmic-text` resolve emoji before hitting the unrenderable COLRv1 face.
/// On Linux distros with bitmap `CBDT` `NotoColorEmoji.ttf` and on Windows (`Segoe UI Emoji`),
/// this returns `None` so native full-color emoji rendering stays untouched.
static EMOJI_FALLBACKS: OnceLock<Option<FontFallbacks>> = OnceLock::new();

pub fn font_fallbacks() -> Option<FontFallbacks> {
    EMOJI_FALLBACKS.get_or_init(detect_emoji_fallbacks).clone()
}

/// Root `Font` descriptor for `Roboto` with platform emoji fallbacks attached.
pub fn root_font() -> Font {
    styled_font(REGULAR)
}

/// `Font` descriptor for `Roboto` at `weight` with platform emoji fallbacks attached.
pub fn styled_font(weight: FontWeight) -> Font {
    Font {
        family: ROBOTO.into(),
        weight,
        fallbacks: font_fallbacks(),
        ..Font::default()
    }
}

fn detect_emoji_fallbacks() -> Option<FontFallbacks> {
    #[cfg(target_os = "linux")]
    {
        if linux_noto_color_emoji_needs_outline_fallback() {
            return Some(FontFallbacks::from_fonts(vec![
                "Symbola".to_string(),
                "DejaVu Sans".to_string(),
                "FreeSans".to_string(),
            ]));
        }
    }
    None
}

/// Must be called on the main thread before GPUI initializes `CosmicTextSystem`.
///
/// On Linux distributions whose system `Noto Color Emoji` is COLRv1-only (e.g. Fedora 42+),
/// if a swash-compatible bitmap CBDT `NotoColorEmoji.ttf` is present in `<root_dir>/fonts` or
/// `~/.local/share/fonts`, this writes an app-local `fontconfig-emoji.conf` that puts that
/// directory ahead of `/etc/fonts/fonts.conf` and points `FONTCONFIG_FILE` at it for this
/// process only, so GPUI resolves full-color bitmap emoji ahead of the unrenderable COLRv1 face.
pub fn prepare_linux_emoji_fontconfig(root_dir: &std::path::Path) {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("FONTCONFIG_FILE").is_some() {
            return;
        }
        let Some(cbdt_dir) = find_user_cbdt_emoji_dir(root_dir) else {
            return;
        };
        let conf_path = root_dir.join("fontconfig-emoji.conf");
        let escaped_dir = cbdt_dir
            .to_string_lossy()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let xml = format!(
            "<?xml version=\"1.0\"?>\n\
             <!DOCTYPE fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\">\n\
             <fontconfig>\n\
               <dir>{escaped_dir}</dir>\n\
               <include ignore_missing=\"yes\">/etc/fonts/fonts.conf</include>\n\
             </fontconfig>\n"
        );
        if std::fs::create_dir_all(root_dir).is_ok() && std::fs::write(&conf_path, xml).is_ok() {
            // Called once at process startup before spawning worker threads or GPUI.
            std::env::set_var("FONTCONFIG_FILE", &conf_path);
            tracing::info!(
                "Prioritized bitmap CBDT NotoColorEmoji from {} via {}",
                cbdt_dir.display(),
                conf_path.display()
            );
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = root_dir;
    }
}

#[cfg(target_os = "linux")]
fn find_user_cbdt_emoji_dir(root_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut candidates = vec![root_dir.join("fonts")];
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".local/share/fonts"));
        candidates.push(home.join(".fonts"));
    }
    for dir in candidates {
        if dir_contains_cbdt_noto_emoji(&dir) {
            return Some(dir);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn dir_contains_cbdt_noto_emoji(root: &std::path::Path) -> bool {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            let is_noto_color = (lower.contains("noto") && lower.contains("emoji") && lower.contains("color"))
                || lower == "notocoloremoji.ttf";
            if is_noto_color && lower.ends_with(".ttf") {
                if let Ok(bytes) = std::fs::read(&path) {
                    if sfnt_has_cbdt(&bytes) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Returns `true` on Linux when the installed `Noto Color Emoji` font uses COLRv1 without a
/// `CBDT` bitmap table (which `swash` cannot rasterize), and no user-installed CBDT
/// `NotoColorEmoji.ttf` is available.
#[cfg(target_os = "linux")]
fn linux_noto_color_emoji_needs_outline_fallback() -> bool {
    let mut dirs = vec![
        crate::backend::settings_store::resolve_app_root_dir().join("fonts"),
        std::path::PathBuf::from("/usr/share/fonts"),
        std::path::PathBuf::from("/usr/local/share/fonts"),
    ];
    if let Some(home) = dirs::home_dir() {
        dirs.push(home.join(".local/share/fonts"));
        dirs.push(home.join(".fonts"));
    }

    let mut found_cbdt = false;
    let mut found_colrv1_only = false;
    let mut stack = dirs;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            let is_noto_color = (lower.contains("noto") && lower.contains("emoji") && lower.contains("color"))
                || lower.contains("noto-colrv1")
                || lower == "notocoloremoji.ttf";
            if !is_noto_color || !lower.ends_with(".ttf") {
                continue;
            }
            if let Ok(bytes) = std::fs::read(&path) {
                if sfnt_has_cbdt(&bytes) {
                    found_cbdt = true;
                } else if sfnt_colr_version(&bytes).is_some_and(|v| v >= 1) {
                    found_colrv1_only = true;
                }
            }
        }
    }

    !found_cbdt && found_colrv1_only
}

/// Inspects an OpenType/TrueType SFNT header to see whether it carries a `CBDT` bitmap table.
#[cfg(any(target_os = "linux", test))]
fn sfnt_has_cbdt(bytes: &[u8]) -> bool {
    sfnt_find_table(bytes, b"CBDT").is_some()
}

/// Inspects an OpenType/TrueType SFNT header and returns the `COLR` table version (`0` or `1`).
#[cfg(any(target_os = "linux", test))]
fn sfnt_colr_version(bytes: &[u8]) -> Option<u16> {
    let (off, len) = sfnt_find_table(bytes, b"COLR")?;
    if len < 2 || off + 2 > bytes.len() {
        return None;
    }
    Some(u16::from_be_bytes([bytes[off], bytes[off + 1]]))
}

#[cfg(any(target_os = "linux", test))]
fn sfnt_find_table(bytes: &[u8], tag: &[u8; 4]) -> Option<(usize, usize)> {
    if bytes.len() < 12 {
        return None;
    }
    let num_tables = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    let dir_end = 12usize.checked_add(num_tables.checked_mul(16)?)?;
    if dir_end > bytes.len() {
        return None;
    }
    for i in 0..num_tables {
        let rec = 12 + i * 16;
        if &bytes[rec..rec + 4] == tag {
            let offset = u32::from_be_bytes([
                bytes[rec + 8],
                bytes[rec + 9],
                bytes[rec + 10],
                bytes[rec + 11],
            ]) as usize;
            let length = u32::from_be_bytes([
                bytes[rec + 12],
                bytes[rec + 13],
                bytes[rec + 14],
                bytes[rec + 15],
            ]) as usize;
            return Some((offset, length));
        }
    }
    None
}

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

#[cfg(target_os = "linux")]
thread_local! {
    // GPUI builds text and virtualized rows on the window's UI thread.
    pub(super) static DISPLAY_SCALE: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
}

fn snap_size(size: f32, scale: f32) -> f32 {
    if scale > 0.0 && scale.fract() != 0.0 {
        (size * scale).round() / scale
    } else {
        size
    }
}

pub fn text_px(size: f32) -> gpui_kit::Pixels {
    #[cfg(target_os = "linux")]
    let scale = DISPLAY_SCALE.get();
    #[cfg(not(target_os = "linux"))]
    let scale = 1.0;
    px(snap_size(size, scale))
}

/// A text container in the M3 style with logical font size and line height.
pub fn styled(s: impl Into<SharedString>, size: f32, weight: FontWeight, line_height: f32) -> Div {
    div()
        .font(styled_font(weight))
        .text_size(text_px(size))
        .line_height(text_px(line_height))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_text_sizes_align_to_device_pixels() {
        for scale in [1.25, 4.0 / 3.0, 1.5] {
            for size in [11.0, 14.0, 15.5, 16.0, 22.0] {
                let physical = snap_size(size, scale) * scale;
                assert!((physical - physical.round()).abs() < 0.0001);
            }
        }
        assert_eq!(snap_size(15.5, 1.0), 15.5);
        assert_eq!(snap_size(15.5, 2.0), 15.5);
    }

    #[test]
    fn sfnt_table_probe_detects_colrv1_and_cbdt() {
        // Minimal 1-table SFNT containing a COLR v1 table at offset 28.
        let mut colrv1 = vec![0u8; 32];
        colrv1[4..6].copy_from_slice(&1u16.to_be_bytes());
        colrv1[12..16].copy_from_slice(b"COLR");
        colrv1[20..24].copy_from_slice(&28u32.to_be_bytes());
        colrv1[24..28].copy_from_slice(&4u32.to_be_bytes());
        colrv1[28..30].copy_from_slice(&1u16.to_be_bytes());
        assert!(!sfnt_has_cbdt(&colrv1));
        assert_eq!(sfnt_colr_version(&colrv1), Some(1));

        // Minimal 1-table SFNT containing a CBDT table.
        let mut cbdt = vec![0u8; 32];
        cbdt[4..6].copy_from_slice(&1u16.to_be_bytes());
        cbdt[12..16].copy_from_slice(b"CBDT");
        cbdt[20..24].copy_from_slice(&28u32.to_be_bytes());
        cbdt[24..28].copy_from_slice(&4u32.to_be_bytes());
        assert!(sfnt_has_cbdt(&cbdt));
        assert_eq!(sfnt_colr_version(&cbdt), None);
    }
}
