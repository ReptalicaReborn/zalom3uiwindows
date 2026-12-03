//! Reusable Material 3 Expressive widgets for `iced 0.13.1`:
//! `avatar_widget`, `count_badge`, `section_header`, `expressive_settings_group`,
//! `connected_button_group`, `m3_loading_spinner`, `wavy_progress_bar`, `four_x_badge`,
//! and `m3_modal_backdrop`.

use iced::border::Radius;
use iced::widget::canvas::{self, Canvas, Frame, Geometry, LineCap, Path, Stroke};
use iced::widget::text::LineHeight;
use iced::widget::{
    button, column, container, horizontal_space, image, mouse_area, opaque, row, stack,
};
use crate::ui::typography::text;
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, Point, Rectangle};

use crate::ui::icons::{
    soft_burst_svg, svg_icon, svg_raw, ICON_PEOPLE, ICON_PERSON,
};
use crate::ui::theme::{
    avatar_colors, card_style, connected_pill_button_style, expressive_settings_item_style, hex,
    icon_button_style, menu_item_button_style, with_alpha, M3Palette,
};
use crate::ui::typography;
use crate::utils::initial;

// ============================================================================
// Rounded images: iced 0.13's `Image` can't round its corners and `container::clip` clips to a
// rectangle, so pictures are decoded once, cropped, scaled to 2x and given an anti-aliased rounded
// alpha mask. The resulting handle is cached, which also keeps iced from decoding the same bytes
// again on every redraw (a fresh `Handle::from_bytes` gets a new id each time).
// ============================================================================

thread_local! {
    static ROUNDED_CACHE: std::cell::RefCell<RoundedCache> = std::cell::RefCell::new(RoundedCache::default());
}

#[derive(Default)]
struct RoundedCache {
    entries: std::collections::HashMap<RoundedKey, (image::Handle, f32)>,
    bytes: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct RoundedKey {
    hash: u64,
    width: u32,
    height: u32,
    radii: [u32; 4],
}

/// Rendered rounded pictures kept in memory before the cache starts over.
const ROUNDED_CACHE_BUDGET: usize = 192 * 1024 * 1024;

/// A picture cropped to cover `width` x `height` (or `width` x its natural height, capped at
/// `max_height`, when `height` is `None`), with `radii` (`[top_left, top_right, bottom_right,
/// bottom_left]`) rounded off. Returns the handle and the height to draw it at.
pub fn rounded_image(
    bytes: &[u8],
    width: f32,
    height: Option<f32>,
    max_height: f32,
    radii: [f32; 4],
) -> Option<(image::Handle, f32)> {
    let key = RoundedKey {
        hash: fingerprint(bytes),
        width: width.round() as u32,
        height: height.map_or(u32::MAX, |h| h.round() as u32),
        radii: radii.map(|r| r.round() as u32),
    };
    if let Some(hit) = ROUNDED_CACHE.with(|c| c.borrow().entries.get(&key).cloned()) {
        return Some(hit);
    }

    let decoded = ::image::load_from_memory(bytes).ok()?.to_rgba8();
    let (iw, ih) = decoded.dimensions();
    if iw == 0 || ih == 0 {
        return None;
    }
    let draw_h = height
        .unwrap_or(width * ih as f32 / iw as f32)
        .clamp(1.0, max_height.max(1.0));
    // Crop to the target aspect ratio (like `ContentScale.Crop`), centered.
    let target_aspect = width / draw_h;
    let (cw, ch) = if iw as f32 / ih as f32 > target_aspect {
        (((ih as f32) * target_aspect).round().max(1.0) as u32, ih)
    } else {
        (iw, ((iw as f32) / target_aspect).round().max(1.0) as u32)
    };
    let cropped =
        ::image::imageops::crop_imm(&decoded, (iw - cw.min(iw)) / 2, (ih - ch.min(ih)) / 2, cw.min(iw), ch.min(ih))
            .to_image();
    let pw = ((width * 2.0).round() as u32).clamp(2, 1440);
    let ph = ((draw_h * 2.0).round() as u32).clamp(2, 1440);
    let mut out = ::image::imageops::resize(&cropped, pw, ph, ::image::imageops::FilterType::CatmullRom);
    let sx = pw as f32 / width;
    apply_rounded_mask(&mut out, radii.map(|r| r * sx));

    let size = (pw * ph * 4) as usize;
    let handle = image::Handle::from_rgba(pw, ph, out.into_raw());
    ROUNDED_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.bytes + size > ROUNDED_CACHE_BUDGET {
            c.entries.clear();
            c.bytes = 0;
        }
        c.bytes += size;
        c.entries.insert(key, (handle.clone(), draw_h));
    });
    Some((handle, draw_h))
}

/// Cache key for an encoded picture: its length, first and last 4 KiB, and 32 evenly spaced 64-byte
/// windows. Compressed images that agree on all of that are the same picture in practice, and it
/// keeps a cache lookup in `view` from hashing multi-megabyte photos on every redraw.
fn fingerprint(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    const EDGE: usize = 4096;
    const WINDOW: usize = 64;
    const SAMPLES: usize = 32;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.len().hash(&mut h);
    if bytes.len() <= EDGE * 2 + WINDOW * SAMPLES {
        bytes.hash(&mut h);
    } else {
        bytes[..EDGE].hash(&mut h);
        bytes[bytes.len() - EDGE..].hash(&mut h);
        let step = bytes.len() / (SAMPLES + 1);
        for i in 1..=SAMPLES {
            let start = i * step;
            bytes[start..start + WINDOW].hash(&mut h);
        }
    }
    h.finish()
}

thread_local! {
    static HANDLE_CACHE: std::cell::RefCell<HandleCache> = std::cell::RefCell::new(HandleCache::default());
    static FRAME_HANDLE: std::cell::RefCell<Option<(FrameKey, image::Handle)>> =
        const { std::cell::RefCell::new(None) };
}

#[derive(Default)]
struct HandleCache {
    entries: std::collections::HashMap<u64, image::Handle>,
    bytes: usize,
}

/// Encoded pictures kept as handles before the cache starts over.
const HANDLE_CACHE_BUDGET: usize = 128 * 1024 * 1024;

/// A stable `image::Handle` for encoded picture bytes (PNG, JPEG, WebP, GIF…).
///
/// `Handle::from_bytes` mints a new id on every call, and iced keys its decoded-texture cache by that
/// id, so building one in `view` decodes and uploads the picture again on every redraw. Reusing the
/// handle lets iced keep the texture while the picture stays on screen.
pub fn cached_image(bytes: &[u8]) -> image::Handle {
    let key = fingerprint(bytes);
    if let Some(hit) = HANDLE_CACHE.with(|c| c.borrow().entries.get(&key).cloned()) {
        return hit;
    }
    let handle = image::Handle::from_bytes(bytes.to_vec());
    HANDLE_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.bytes + bytes.len() > HANDLE_CACHE_BUDGET {
            c.entries.clear();
            c.bytes = 0;
        }
        c.bytes += bytes.len();
        c.entries.insert(key, handle.clone());
    });
    handle
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FrameKey {
    ptr: usize,
    len: usize,
    width: u32,
    height: u32,
    sample: u64,
}

/// A handle for the current raw RGBA video frame, rebuilt only when the frame changes.
///
/// One slot: a new frame replaces the old one. The key is the buffer's address and size plus a
/// sample of its pixels, so redraws between frames reuse the uploaded texture instead of copying
/// and re-uploading the whole frame each time.
pub fn video_frame_image(width: u32, height: u32, rgba: &[u8]) -> image::Handle {
    let key = FrameKey {
        ptr: rgba.as_ptr() as usize,
        len: rgba.len(),
        width,
        height,
        sample: fingerprint(rgba),
    };
    FRAME_HANDLE.with(|slot| {
        let mut slot = slot.borrow_mut();
        match slot.as_ref() {
            Some((k, handle)) if *k == key => handle.clone(),
            _ => {
                let handle = image::Handle::from_rgba(width, height, rgba.to_vec());
                *slot = Some((key, handle.clone()));
                handle
            }
        }
    })
}

/// Empties the decoded-picture caches (rounded pictures, picture handles, the last video frame).
/// Used when the window hides to the tray; pictures are rebuilt from their bytes when next drawn.
pub fn clear_image_caches() {
    ROUNDED_CACHE.with(|c| *c.borrow_mut() = RoundedCache::default());
    HANDLE_CACHE.with(|c| *c.borrow_mut() = HandleCache::default());
    FRAME_HANDLE.with(|f| *f.borrow_mut() = None);
}

/// Fades out the pixels outside a rounded rectangle with per-corner radii, anti-aliased over 1px.
fn apply_rounded_mask(img: &mut ::image::RgbaImage, radii: [f32; 4]) {
    let (w, h) = img.dimensions();
    let (wf, hf) = (w as f32, h as f32);
    let max_r = wf.min(hf) / 2.0;
    for y in 0..h {
        for x in 0..w {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let left = px < wf / 2.0;
            let top = py < hf / 2.0;
            let r = match (top, left) {
                (true, true) => radii[0],
                (true, false) => radii[1],
                (false, false) => radii[2],
                (false, true) => radii[3],
            }
            .min(max_r);
            if r <= 0.0 {
                continue;
            }
            // Distance past the corner's circle (signed-distance of a rounded box).
            let cx = if left { r } else { wf - r };
            let cy = if top { r } else { hf - r };
            let in_corner = (left && px < cx || !left && px > cx) && (top && py < cy || !top && py > cy);
            if !in_corner {
                continue;
            }
            let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r;
            let coverage = (0.5 - d).clamp(0.0, 1.0);
            if coverage < 1.0 {
                let p = img.get_pixel_mut(x, y);
                p[3] = (p[3] as f32 * coverage).round() as u8;
            }
        }
    }
}

/// Person or group avatar: photo when cached, else deterministic 12-color initial badge.
/// Circle for people, 30% rounded squircle for groups. Respects `hide_avatars` privacy mode.
pub fn avatar_widget<'a, Message: 'a>(
    name: &str,
    avatar_bytes: Option<&[u8]>,
    key: &str,
    is_group: bool,
    size: f32,
    hide_avatars: bool,
    palette: &M3Palette,
) -> Element<'a, Message> {
    let radius = if is_group { size * 0.30 } else { size / 2.0 };
    if hide_avatars {
        let icon = if is_group { ICON_PEOPLE } else { ICON_PERSON };
        let bg = palette.surface_container_high;
        return container(svg_icon(icon, size * 0.50, palette.on_surface_variant))
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_| card_style(bg, radius))
            .into();
    }

    if let Some(bytes) = avatar_bytes.filter(|b| !b.is_empty()) {
        if let Some((handle, _)) = rounded_image(bytes, size, Some(size), size, [radius; 4]) {
            return image::Image::new(handle)
                .width(Length::Fixed(size))
                .height(Length::Fixed(size))
                .content_fit(iced::ContentFit::Fill)
                .into();
        }
    }

    let colors = avatar_colors(key);
    let inner: Element<'a, Message> = if is_group && name.trim().is_empty() {
        svg_icon(ICON_PEOPLE, size * 0.50, colors.content).into()
    } else {
        text(initial(name))
            .size((size * 0.40).max(11.0))
            .font(typography::SEMIBOLD)
            .shaping(iced::widget::text::Shaping::Advanced)
            .color(colors.content)
            .into()
    };

    container(inner)
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| card_style(colors.container, radius))
        .into()
}

/// Pill badge with a number or `"@"`, matching `Components.kt`'s `CountBadge`
/// (at least `22x22`, `labelMedium` Bold, `6px` side padding).
pub fn count_badge<'a, Message: 'a>(label: String, bg: Color, fg: Color) -> Element<'a, Message> {
    container(
        typography::label_medium(label)
            .font(typography::BOLD)
            .color(fg)
            .line_height(LineHeight::Absolute(16.0.into())),
    )
    .padding([3, 6])
    .height(Length::Fixed(22.0))
    .width(Length::Shrink)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .style(move |_| card_style(bg, 999.0))
    .into()
}

/// M3E section header (`SectionHeader` in `Components.kt`): `titleSmall`, SemiBold, `onSurface`,
/// padded `16 / 16 / 16 / 8`.
pub fn section_header<'a, Message: 'a>(title: &'a str, palette: &M3Palette) -> Element<'a, Message> {
    container(
        typography::title_small(title)
            .font(typography::SEMIBOLD)
            .color(palette.on_surface),
    )
    .padding(Padding {
        top: 16.0,
        right: 16.0,
        bottom: 8.0,
        left: 16.0,
    })
    .into()
}

/// Standard M3 `IconButton`: a `40x40` circle holding a `24px` icon.
pub fn icon_btn<'a, Message: Clone + 'a>(
    icon: &'static str,
    tint: Color,
    on_press: Message,
    palette: M3Palette,
) -> Element<'a, Message> {
    button(
        container(svg_icon(icon, 24.0, tint))
            .width(Length::Fixed(24.0))
            .height(Length::Fixed(24.0)),
    )
    .padding(8)
    .on_press(on_press)
    .style(icon_button_style(palette, None))
    .into()
}

/// One row of a bottom sheet (`SheetActionRow` in `ThreadListScreen.kt`):
/// `24px` icon, `16px` gap, `bodyLarge` Medium label, `52px` tall, `16px` rounded hover.
pub fn sheet_action_row<'a, Message: Clone + 'a>(
    icon: &'static str,
    label: &'a str,
    destructive: bool,
    on_press: Message,
    palette: M3Palette,
) -> Element<'a, Message> {
    let tint = if destructive {
        palette.error
    } else {
        palette.on_surface
    };
    container(
        button(
            row![
                svg_icon(icon, 24.0, tint),
                typography::body_large(label)
                    .font(typography::MEDIUM)
                    .color(tint),
            ]
            .spacing(16)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(52.0))
        .padding([12, 12])
        .on_press(on_press)
        .style(menu_item_button_style(palette, 16.0)),
    )
    .padding([2, 12])
    .into()
}

/// `ModalBottomSheet`: scrim plus a sheet anchored to the bottom edge with `28px` top corners,
/// a drag handle, and `surfaceContainerLow`. Clicking the scrim sends `on_dismiss`.
pub fn bottom_sheet<'a, Message: Clone + 'a>(
    content: Element<'a, Message>,
    on_dismiss: Message,
    palette: M3Palette,
) -> Element<'a, Message> {
    let p = palette;
    let scrim = mouse_area(
        container(horizontal_space())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.32))),
                ..Default::default()
            }),
    )
    .on_press(on_dismiss);

    let handle = container(horizontal_space())
        .width(Length::Fixed(32.0))
        .height(Length::Fixed(4.0))
        .style(move |_| card_style(with_alpha(p.on_surface_variant, 0.4), 999.0));

    let sheet = container(
        column![
            container(handle)
                .width(Length::Fill)
                .align_x(Alignment::Center)
                .padding([22, 0]),
            content,
        ]
        .width(Length::Fill),
    )
    .width(Length::Fill)
    .max_width(640)
    .padding(Padding {
        top: 0.0,
        right: 0.0,
        bottom: 20.0,
        left: 0.0,
    })
    .style(move |_| container::Style {
        background: Some(Background::Color(p.surface_container_low)),
        text_color: Some(p.on_surface),
        border: Border {
            radius: Radius {
                top_left: 28.0,
                top_right: 28.0,
                bottom_right: 0.0,
                bottom_left: 0.0,
            },
            width: 0.0,
            color: Color::TRANSPARENT,
        },
        shadow: iced::Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.18),
            offset: iced::Vector::new(0.0, -2.0),
            blur_radius: 12.0,
        },
    });

    let anchored = container(opaque(sheet))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::End);

    stack![scrim, anchored]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// `DropdownMenu` anchored to the top-end corner below a top app bar: a transparent click-away layer
/// plus a `surfaceContainer` menu card. Each item is `(label, enabled, message)`.
pub fn dropdown_menu<'a, Message: Clone + 'a>(
    items: Vec<(&'a str, bool, Message)>,
    top: f32,
    on_dismiss: Message,
    palette: M3Palette,
) -> Element<'a, Message> {
    let p = palette;
    let click_away = mouse_area(
        container(horizontal_space())
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_press(on_dismiss);

    let mut col = column![].width(Length::Fixed(220.0));
    for (label, enabled, msg) in items {
        let fg = if enabled {
            p.on_surface
        } else {
            with_alpha(p.on_surface, 0.38)
        };
        let mut b = button(
            container(typography::label_large(label).font(typography::ROBOTO).color(fg))
                .height(Length::Fill)
                .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(48.0))
        .padding([0, 12])
        .style(menu_item_button_style(p, 0.0));
        if enabled {
            b = b.on_press(msg);
        }
        col = col.push(b);
    }

    let card = container(col)
        .padding([8, 0])
        .style(move |_| container::Style {
            background: Some(Background::Color(p.surface_container)),
            text_color: Some(p.on_surface),
            border: Border {
                radius: 4.0.into(),
                width: 0.0,
                color: Color::TRANSPARENT,
            },
            shadow: iced::Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, if p.dark { 0.5 } else { 0.22 }),
                offset: iced::Vector::new(0.0, 3.0),
                blur_radius: 10.0,
            },
        });

    let placed = container(opaque(card))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::End)
        .align_y(Alignment::Start)
        .padding(Padding {
            top,
            right: 8.0,
            bottom: 0.0,
            left: 0.0,
        });

    stack![click_away, placed]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// Empty-list placeholder (`EmptyChats`): a `72px` SoftBurst in `primaryContainer` with an icon,
/// a `titleMedium` SemiBold title and a `bodyMedium` subtitle.
pub fn empty_state<'a, Message: Clone + 'a>(
    icon: &'static str,
    title: &'a str,
    subtitle: &'a str,
    action: Option<(&'a str, Message)>,
    palette: M3Palette,
) -> Element<'a, Message> {
    let p = palette;
    let burst = stack![
        svg_raw(soft_burst_svg(p.primary_container), 72.0, 72.0),
        container(svg_icon(icon, 32.0, p.on_primary_container))
            .width(Length::Fixed(72.0))
            .height(Length::Fixed(72.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    ]
    .width(Length::Fixed(72.0))
    .height(Length::Fixed(72.0));

    let mut col = column![
        burst,
        container(horizontal_space()).height(Length::Fixed(4.0)),
        typography::title_medium(title).color(p.on_surface),
        container(
            typography::body_medium(subtitle)
                .color(p.on_surface_variant)
                .align_x(iced::alignment::Horizontal::Center),
        )
        .padding([0, 32]),
    ]
    .spacing(8)
    .align_x(Alignment::Center);

    if let Some((label, msg)) = action {
        col = col.push(
            button(typography::label_large(label).color(p.primary))
                .padding([10, 12])
                .on_press(msg)
                .style(menu_item_button_style(p, 999.0)),
        );
    }

    container(col)
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .padding(Padding {
            top: 88.0,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        })
        .into()
}

/// Material 3 Expressive stacked settings group:
/// `24px` outer corners, `6px` inner corners, `4px` gaps, `surfaceContainerLow`.
pub fn expressive_settings_group<'a, Message: 'a>(
    items: Vec<Element<'a, Message>>,
    palette: M3Palette,
) -> Element<'a, Message> {
    let count = items.len();
    let mut col = column![].spacing(4).width(Length::Fill);
    for (idx, item) in items.into_iter().enumerate() {
        let p = palette;
        col = col.push(
            container(item)
                .width(Length::Fill)
                .style(move |_| expressive_settings_item_style(&p, idx, count)),
        );
    }
    col.into()
}

/// Material 3 Expressive connected pill toggle bar (e.g. `All / Unread / Groups`, `This PC / Remote`).
pub fn connected_button_group<'a, Message: Clone + 'a>(
    items: Vec<(String, bool, Message)>,
    palette: M3Palette,
) -> Element<'a, Message> {
    let count = items.len();
    // `ButtonGroupDefaults.ConnectedSpaceBetween` is 2dp; toggle buttons are 40dp tall.
    let mut r = row![].spacing(2).width(Length::Fill);
    for (idx, (label, selected, msg)) in items.into_iter().enumerate() {
        let p = palette;
        let fg = if selected {
            p.on_primary_container
        } else {
            p.on_surface_variant
        };
        r = r.push(
            button(
                container(
                    typography::label_large(label)
                        .font(if selected {
                            typography::BOLD
                        } else {
                            typography::MEDIUM
                        })
                        .color(fg)
                        .wrapping(iced::widget::text::Wrapping::None),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fixed(40.0))
            .padding([0, 12])
            .on_press(msg)
            .style(connected_pill_button_style(p, selected, idx, count)),
        );
    }
    r.into()
}

/// Animated M3E contained loading spinner drawn with `iced::widget::Canvas`.
pub fn m3_loading_spinner<'a, Message: 'a>(phase: f32, palette: M3Palette) -> Element<'a, Message> {
    Canvas::new(SpinnerProgram { phase, palette })
        .width(Length::Fixed(48.0))
        .height(Length::Fixed(48.0))
        .into()
}

struct SpinnerProgram {
    phase: f32,
    palette: M3Palette,
}

impl<Message> canvas::Program<Message> for SpinnerProgram {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);
        let bg_r = bounds.width.min(bounds.height) * 0.46;
        frame.fill(&Path::circle(center, bg_r), self.palette.primary_container);

        let arc_r = bg_r * 0.54;
        let start = self.phase * std::f32::consts::TAU;
        let sweep = std::f32::consts::PI * 1.25;
        let steps = 28;
        let path = Path::new(|b| {
            for i in 0..=steps {
                let t = start + sweep * (i as f32 / steps as f32);
                let pt = Point::new(center.x + arc_r * t.cos(), center.y + arc_r * t.sin());
                if i == 0 {
                    b.move_to(pt);
                } else {
                    b.line_to(pt);
                }
            }
        });
        frame.stroke(
            &path,
            Stroke {
                width: 3.5,
                line_cap: LineCap::Round,
                ..Stroke::default()
            }
            .with_color(self.palette.on_primary_container),
        );
        vec![frame.into_geometry()]
    }
}

/// Material 3 Expressive wavy progress indicator drawn with `iced::widget::Canvas`.
pub fn wavy_progress_bar<'a, Message: 'a>(
    progress: f32,
    phase: f32,
    palette: M3Palette,
) -> Element<'a, Message> {
    Canvas::new(WavyProgressProgram {
        progress: progress.clamp(0.0, 1.0),
        phase,
        palette,
    })
    .width(Length::Fill)
    .height(Length::Fixed(14.0))
    .into()
}

struct WavyProgressProgram {
    progress: f32,
    phase: f32,
    palette: M3Palette,
}

impl<Message> canvas::Program<Message> for WavyProgressProgram {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let cy = bounds.height / 2.0;
        let active_w = bounds.width * self.progress;

        // Track
        let track = Path::line(Point::new(active_w.min(bounds.width), cy), Point::new(bounds.width, cy));
        frame.stroke(
            &track,
            Stroke {
                width: 3.5,
                line_cap: LineCap::Round,
                ..Stroke::default()
            }
            .with_color(self.palette.surface_container_highest),
        );

        // Active wavy sine stroke
        if active_w > 2.0 {
            let amp = 2.6_f32;
            let freq = 0.24_f32;
            let shift = self.phase * std::f32::consts::TAU;
            let steps = (active_w / 2.0).ceil().max(4.0) as usize;
            let wave = Path::new(|b| {
                for i in 0..=steps {
                    let x = active_w * (i as f32 / steps as f32);
                    let y = cy + amp * (x * freq + shift).sin();
                    if i == 0 {
                        b.move_to(Point::new(x, y));
                    } else {
                        b.line_to(Point::new(x, y));
                    }
                }
            });
            frame.stroke(
                &wave,
                Stroke {
                    width: 3.8,
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                }
                .with_color(self.palette.primary),
            );
        }

        vec![frame.into_geometry()]
    }
}

/// Salmon-pink Material 3 Expressive `SoftBurst` badge for the "4x faster!" Easter egg.
pub fn four_x_badge<'a, Message: 'a>(size: f32, compact: bool) -> Element<'a, Message> {
    let bg_svg = svg_raw(soft_burst_svg(hex(0xFF9EA8)), size, size);
    let label = if compact { "4x!" } else { "4x\nfaster!" };
    let text_size = if compact { (size * 0.26).max(10.0) } else { (size * 0.20).max(13.0) };
    let text_el = container(
        text(label)
            .size(text_size)
            .color(hex(0x1F1114))
            .align_x(iced::alignment::Horizontal::Center),
    )
    .width(Length::Fixed(size))
    .height(Length::Fixed(size))
    .align_x(Alignment::Center)
    .align_y(Alignment::Center);

    stack![bg_svg, text_el]
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .into()
}

/// Full-window translucent scrim + centered elevated modal card that dismisses on backdrop click.
pub fn m3_modal_backdrop<'a, Message: Clone + 'a>(
    content: Element<'a, Message>,
    on_dismiss: Message,
    _palette: M3Palette,
) -> Element<'a, Message> {
    let scrim = mouse_area(
        container(text(""))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                // M3 dialog scrim: 32% black.
                background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.32))),
                ..Default::default()
            }),
    )
    .on_press(on_dismiss);

    let centered_card = container(opaque(content))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .padding(24);

    stack![scrim, centered_card]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// Compact pill chip (e.g., label chip or status pill).
pub fn pill_chip<'a, Message: Clone + 'a>(
    label: String,
    active: bool,
    on_press: Message,
    palette: M3Palette,
) -> Element<'a, Message> {
    let (bg, fg) = if active {
        (palette.primary_container, palette.on_primary_container)
    } else {
        (palette.surface_container_high, palette.on_surface_variant)
    };
    button(text(label).size(12).color(fg))
        .padding([5, 11])
        .on_press(on_press)
        .style(move |_theme, status| {
            let hover_bg = if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                with_alpha(fg, 0.14)
            } else {
                bg
            };
            button::Style {
                background: Some(Background::Color(if hover_bg == bg { bg } else { bg })),
                text_color: fg,
                border: Border {
                    radius: 999.0.into(),
                    width: if active { 1.0 } else { 0.0 },
                    color: if active { palette.primary } else { Color::TRANSPARENT },
                },
                ..Default::default()
            }
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(len: usize, seed: u8) -> Vec<u8> {
        (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
    }

    #[test]
    fn same_picture_bytes_reuse_one_handle() {
        // Two separate copies of the same bytes, as `view` sees on each redraw.
        let a = picture(2 * 1024 * 1024, 7);
        let b = a.clone();
        assert_eq!(cached_image(&a).id(), cached_image(&b).id());
        // Small pictures are hashed whole.
        let s = picture(900, 1);
        assert_eq!(cached_image(&s).id(), cached_image(&s.clone()).id());
    }

    #[test]
    fn different_pictures_get_different_handles() {
        let a = picture(2 * 1024 * 1024, 7);
        let mut b = a.clone();
        b[10] ^= 0xFF; // differs inside the first 4 KiB
        let mut c = a.clone();
        let tail = c.len() - 5;
        c[tail] ^= 0xFF; // differs inside the last 4 KiB
        let d = picture(2 * 1024 * 1024 + 1, 7); // differs in length
        let ids = [&a, &b, &c, &d].map(|v| cached_image(v).id());
        for i in 0..ids.len() {
            for j in i + 1..ids.len() {
                assert_ne!(ids[i], ids[j], "pictures {i} and {j} share a handle");
            }
        }
    }

    #[test]
    fn video_frame_handle_changes_only_with_the_frame() {
        let frame1 = picture(64 * 48 * 4, 3);
        let first = video_frame_image(64, 48, &frame1).id();
        // Redraws of the same frame reuse the uploaded texture.
        assert_eq!(video_frame_image(64, 48, &frame1).id(), first);
        // A new frame (new buffer, new pixels) gets a new handle.
        let frame2 = picture(64 * 48 * 4, 4);
        assert_ne!(video_frame_image(64, 48, &frame2).id(), first);
    }
}
