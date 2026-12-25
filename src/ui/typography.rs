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
/// On Linux distros with bitmap `CBDT` `NotoColorEmoji.ttf`, this names that font, so that it comes
/// before the plain outlines of `DejaVu Sans` and others (see [`super::emoji_font`]).
/// On Linux distributions that ship COLRv1-only `Noto-COLRv1.ttf` (such as Fedora 42+),
/// GPUI's `swash` glyph rasterizer cannot render COLRv1 tables and draws blank boxes whenever
/// `cosmic-text` falls back to `"Noto Color Emoji"`. Putting outline-based fallback families
/// that pass GPUI's `load_family` check (`Symbola`, `DejaVu Sans`, `FreeSans`) into
/// `FontFallbacks` lets `cosmic-text` resolve emoji before hitting the unrenderable COLRv1 face.
/// On Windows (`Segoe UI Emoji`), this returns `None` so native full-color emoji rendering stays
/// untouched.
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
    let families: &[&str] = match linux_emoji_font() {
        EmojiFont::Bitmaps(_) => &[super::emoji_font::FAMILY],
        EmojiFont::Colrv1 => &["Symbola", "DejaVu Sans", "FreeSans"],
        EmojiFont::Unknown => &[],
    };
    #[cfg(not(target_os = "linux"))]
    let families: &[&str] = &[];
    (!families.is_empty()).then(|| FontFallbacks::from_fonts(families.iter().map(|f| f.to_string()).collect()))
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
    let has_bitmaps = |dir: &std::path::PathBuf| matches!(find_emoji_font(vec![dir.clone()]), EmojiFont::Bitmaps(_));
    user_font_dirs(root_dir).into_iter().find(has_bitmaps)
}

/// Where the user can put fonts of their own.
#[cfg(target_os = "linux")]
fn user_font_dirs(root_dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut dirs = vec![root_dir.join("fonts")];
    if let Some(home) = dirs::home_dir() {
        dirs.push(home.join(".local/share/fonts"));
        dirs.push(home.join(".fonts"));
    }
    dirs
}

/// What there is to draw emoji with.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq)]
enum EmojiFont {
    /// This `Noto Color Emoji` has a `CBDT` bitmap table.
    Bitmaps(std::path::PathBuf),
    /// The only `Noto Color Emoji` uses COLRv1, which `swash` cannot rasterize.
    Colrv1,
    Unknown,
}

#[cfg(target_os = "linux")]
fn linux_emoji_font() -> &'static EmojiFont {
    static FOUND: OnceLock<EmojiFont> = OnceLock::new();
    FOUND.get_or_init(|| {
        let mut dirs = user_font_dirs(&crate::backend::settings_store::resolve_app_root_dir());
        dirs.extend(["/usr/local/share/fonts", "/usr/share/fonts"].map(Into::into));
        find_emoji_font(dirs)
    })
}

/// Looks for `Noto Color Emoji` in `dirs`, the first one first.
#[cfg(target_os = "linux")]
fn find_emoji_font(mut dirs: Vec<std::path::PathBuf>) -> EmojiFont {
    let mut found = EmojiFont::Unknown;
    let mut seen = std::collections::HashSet::new();
    dirs.reverse();
    while let Some(dir) = dirs.pop() {
        // Links between folders can go round in circles.
        if !dir.canonicalize().is_ok_and(|dir| seen.insert(dir)) {
            continue;
        }
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let is_noto_color = (name.contains("noto") && name.contains("emoji") && name.contains("color"))
                || name.contains("noto-colrv1");
            if !is_noto_color || !name.ends_with(".ttf") {
                continue;
            }
            if let Ok(bytes) = std::fs::read(&path) {
                if sfnt_has_cbdt(&bytes) {
                    return EmojiFont::Bitmaps(path);
                } else if sfnt_colr_version(&bytes).is_some_and(|v| v >= 1) {
                    found = EmojiFont::Colrv1;
                }
            }
        }
    }
    found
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

/// Registers the bundled Roboto faces (and on Linux, the emoji font) with GPUI's text system. Call
/// once at startup.
pub fn register_fonts(cx: &mut gpui_kit::App) {
    #[cfg(target_os = "linux")]
    let emoji = match linux_emoji_font() {
        EmojiFont::Bitmaps(path) => super::emoji_font::usable_as_fallback(path),
        _ => None,
    };
    #[cfg(not(target_os = "linux"))]
    let emoji = None;
    let fonts = ROBOTO_FONTS.into_iter().chain(emoji).map(std::borrow::Cow::Borrowed).collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        tracing::warn!("Failed to register the fonts: {err}");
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
