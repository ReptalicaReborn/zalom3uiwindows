//! Reusable Material 3 Expressive widgets for `iced 0.13.1`:
//! `avatar_widget`, `count_badge`, `section_header`, `expressive_settings_group`,
//! `connected_button_group`, `m3_loading_spinner`, `wavy_progress_bar`, `four_x_badge`,
//! and `m3_modal_backdrop`.

use iced::widget::canvas::{self, Canvas, Frame, Geometry, LineCap, Path, Stroke};
use iced::widget::{button, column, container, image, mouse_area, opaque, row, stack, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, Point, Rectangle};

use crate::ui::icons::{
    soft_burst_svg, svg_icon, svg_raw, ICON_PEOPLE, ICON_PERSON,
};
use crate::ui::theme::{
    avatar_colors, card_style, connected_pill_button_style, expressive_settings_item_style, hex,
    with_alpha, M3Palette,
};
use crate::utils::initial;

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

    if let Some(bytes) = avatar_bytes {
        if !bytes.is_empty() {
            let handle = image::Handle::from_bytes(bytes.to_vec());
            return container(
                image::Image::new(handle)
                    .width(Length::Fixed(size))
                    .height(Length::Fixed(size))
                    .content_fit(iced::ContentFit::Cover),
            )
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .clip(true)
            .style(move |_| card_style(Color::TRANSPARENT, radius))
            .into();
        }
    }

    let colors = avatar_colors(key);
    let inner: Element<'a, Message> = if is_group && name.trim().is_empty() {
        svg_icon(ICON_PEOPLE, size * 0.50, colors.content).into()
    } else {
        text(initial(name))
            .size((size * 0.42).max(11.0))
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

/// Pill badge with a number or `"@"`, matching `Components.kt`'s `CountBadge`.
pub fn count_badge<'a, Message: 'a>(label: String, bg: Color, fg: Color) -> Element<'a, Message> {
    container(text(label).size(11).color(fg))
        .padding([2, 7])
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| card_style(bg, 999.0))
        .into()
}

/// Bold M3E section header (`titleSmall`).
pub fn section_header<'a, Message: 'a>(title: &'a str, palette: &M3Palette) -> Element<'a, Message> {
    container(text(title).size(13).color(palette.primary))
        .padding(Padding {
            top: 14.0,
            right: 16.0,
            bottom: 6.0,
            left: 16.0,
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
    let mut r = row![].spacing(3).width(Length::Fill);
    for (idx, (label, selected, msg)) in items.into_iter().enumerate() {
        let p = palette;
        r = r.push(
            button(
                container(text(label).size(13))
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([7, 10])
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
    palette: M3Palette,
) -> Element<'a, Message> {
    let scrim = mouse_area(
        container(text(""))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(
                    0.0,
                    0.0,
                    0.0,
                    if palette.dark { 0.62 } else { 0.42 },
                ))),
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
