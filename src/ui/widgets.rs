//! Reusable Material 3 Expressive widgets on GPUI, with Android-style interaction and motion.
//!
//! Every clickable surface is a [`Pressable`]: a hover state layer that fades in on a spring, a
//! touch ripple that grows from the pointer (or a pressed state layer on pill shapes, where a
//! rectangular clip would show), and optionally an M3 Expressive *shape morph*: corners that
//! tighten while pressed and spring back on release.
//!
//! Conventions:
//! - Colors are [`Color`] (`theme.rs`); pass the palette by reference.
//! - Widgets that send a message on click take `(message, cx)` and wire it with
//!   [`ZaloApp::on_click`]. Ids must be unique among siblings and stable across renders (use the
//!   thread key / message id), since GPUI keys hover/ripple/spring state by element id.
//! - Overlays (dialogs, sheets, menus, snackbars) take a presence `progress` (0 → 1 entering,
//!   1 → 0 exiting) from [`crate::ui::motion::presence`] so they can animate out.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::{
    canvas, div, img, point, px, AnimationExt as _, AnyElement, App, Bounds, ClickEvent, Context,
    Div, ElementId, Entity, ImageSource, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseUpEvent, ObjectFit, ParentElement, PathBuilder, Pixels, Point, RenderOnce,
    SharedString, SpringAnimation, Stateful, StatefulInteractiveElement as _, Styled, StyleRefinement,
    StyledImage as _, Window, Focusable as _,
};

use crate::ui::icons::{soft_burst_svg, svg_icon, svg_shape, ICON_PEOPLE, ICON_PERSON};
use crate::ui::motion::Motion;
use crate::ui::pictures::Picture;
use crate::ui::theme::{
    avatar_colors_for_theme, elevation_shadow, expressive_group_radius, hex, inverse_on_surface,
    inverse_surface, with_alpha, Color, M3Palette, Radius, SCRIM,
};
use crate::ui::typography as ty;
use crate::ui::{Message, ZaloApp};
use crate::utils::initial;

/// A click handler as GPUI takes it.
pub type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Wraps a message as a click handler.
pub fn click(message: Message, cx: &Context<ZaloApp>) -> ClickHandler {
    Rc::new(ZaloApp::on_click(message, cx))
}

// ============================================================================
// Layout helpers
// ============================================================================

/// Horizontal flex row with children centered vertically.
pub fn row() -> Div {
    div().flex().flex_row().items_center()
}

/// Vertical flex column.
pub fn col() -> Div {
    div().flex().flex_col()
}

/// Flexible empty space.
pub fn spacer() -> Div {
    div().flex_1()
}

/// Applies per-corner radii.
pub fn with_radius<E: Styled>(el: E, r: Radius) -> E {
    el.rounded_tl(px(r.top_left))
        .rounded_tr(px(r.top_right))
        .rounded_br(px(r.bottom_right))
        .rounded_bl(px(r.bottom_left))
}

/// A vertically scrolling area (no visible rail, like Android). Needs a unique id.
pub fn scroll_area(id: impl Into<ElementId>) -> Stateful<Div> {
    div().id(id).overflow_y_scroll().flex().flex_col()
}

/// A horizontally scrolling row (chips, sticker strips). Needs a unique id.
pub fn hscroll_area(id: impl Into<ElementId>) -> Stateful<Div> {
    div().id(id).overflow_x_scroll().flex().flex_row().items_center()
}

/// A flat surface with rounded corners.
pub fn card(bg: Color, radius: f32) -> Div {
    div().bg(bg).rounded(px(radius))
}

/// M3 dialog / menu surface: `surfaceContainerHigh` with a level-3 shadow.
pub fn elevated_card(p: &M3Palette, radius: f32) -> Div {
    div()
        .bg(p.surface_container_high)
        .text_color(p.on_surface)
        .rounded(px(radius))
        .shadow(elevation_shadow(p, 3))
}

/// 1px divider in `outlineVariant`.
pub fn divider(p: &M3Palette) -> Div {
    div().h(px(1.0)).w_full().flex_none().bg(p.outline_variant)
}

// ============================================================================
// Pressable: state layer + ripple + shape morph
// ============================================================================

const RIPPLE_GROW: Duration = Duration::from_millis(320);
const RIPPLE_FADE: Duration = Duration::from_millis(220);
/// A ripple stays at least this long before fading, so quick taps still show it.
const RIPPLE_MIN_HOLD: Duration = Duration::from_millis(90);

#[derive(Clone, Copy)]
struct Ripple {
    origin: Point<Pixels>,
    started: Instant,
    released: Option<Instant>,
}

#[derive(Default)]
struct PressState {
    hovered: bool,
    pressed: bool,
    ripples: Vec<Ripple>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
}

/// A clickable M3 surface. Build it like a `div` (it is `Styled` and a `ParentElement`).
#[derive(IntoElement)]
pub struct Pressable {
    id: ElementId,
    base: Div,
    /// Color of the state layer / ripple (the content color, e.g. `onSurface`).
    on: Color,
    bg: Option<Color>,
    radius: Radius,
    pressed_radius: Option<f32>,
    ripple: bool,
    disabled: bool,
    selected: bool,
    on_click: Option<ClickHandler>,
    motion: Motion,
}

/// A clickable surface keyed by `id`, whose state layer and ripple use `on`.
pub fn pressable(id: impl Into<ElementId>, on: Color) -> Pressable {
    Pressable {
        id: id.into(),
        base: div(),
        on,
        bg: None,
        radius: Radius::all(0.0),
        pressed_radius: None,
        ripple: true,
        disabled: false,
        selected: false,
        on_click: None,
        motion: Motion::default(),
    }
}

impl Pressable {
    /// Container color (drawn under the state layer).
    pub fn surface(mut self, bg: Color) -> Self {
        self.bg = Some(bg);
        self
    }
    /// Corner radius at rest.
    pub fn radius(mut self, r: impl Into<Radius>) -> Self {
        self.radius = r.into();
        self
    }
    /// M3 Expressive shape morph: corners spring to `r` while pressed.
    pub fn pressed_radius(mut self, r: f32) -> Self {
        self.pressed_radius = Some(r);
        self
    }
    /// Show a ripple from the pointer (default). Turned off automatically for pill shapes.
    pub fn ripple(mut self, ripple: bool) -> Self {
        self.ripple = ripple;
        self
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    /// Keeps a persistent selected state layer (e.g. the open chat in the list).
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }
    pub fn motion(mut self, motion: Motion) -> Self {
        self.motion = motion;
        self
    }
    pub fn on_click(mut self, handler: ClickHandler) -> Self {
        self.on_click = Some(handler);
        self
    }
    /// Dispatches `message` on click.
    pub fn on_click_msg(self, message: Message, cx: &Context<ZaloApp>) -> Self {
        self.on_click(click(message, cx))
    }
}

impl Styled for Pressable {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl ParentElement for Pressable {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.base.extend(elements)
    }
}

impl RenderOnce for Pressable {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Pressable {
            id,
            base,
            on,
            bg,
            radius,
            pressed_radius,
            ripple,
            disabled,
            selected,
            on_click,
            motion,
        } = self;

        let state = window.use_keyed_state(id.clone(), cx, |_, _| PressState::default());
        let now = Instant::now();
        let (hovered, pressed, bounds_cell, ripples) = {
            let s = state.read(cx);
            (s.hovered, s.pressed, s.bounds.clone(), s.ripples.clone())
        };
        let bounds = bounds_cell.get();
        let w = f32::from(bounds.size.width);
        let h = f32::from(bounds.size.height);
        // Pill shapes would show the ripple's rectangular clip at their ends: use a pressed layer.
        let max_corner = radius
            .top_left
            .max(radius.top_right)
            .max(radius.bottom_left)
            .max(radius.bottom_right);
        let circle_ripple = ripple && max_corner <= 12.0;

        // Ripple circles (time-based, eased out), fading after release.
        let mut animating = false;
        let mut ripple_layers: Vec<AnyElement> = Vec::new();
        let mut pressed_layer_alpha = 0.0_f32;
        for r in &ripples {
            let grow = (now.saturating_duration_since(r.started).as_secs_f32()
                / RIPPLE_GROW.as_secs_f32())
            .clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - grow).powi(3);
            let fade = match r.released {
                Some(rel) => {
                    let fade_from = rel.max(r.started + RIPPLE_MIN_HOLD);
                    1.0 - (now.saturating_duration_since(fade_from).as_secs_f32()
                        / RIPPLE_FADE.as_secs_f32())
                    .clamp(0.0, 1.0)
                }
                None => 1.0,
            };
            if fade <= 0.0 {
                continue;
            }
            animating |= grow < 1.0 || r.released.is_some();
            if circle_ripple && w > 0.0 {
                let ox = f32::from(r.origin.x);
                let oy = f32::from(r.origin.y);
                let far_x = ox.max(w - ox);
                let far_y = oy.max(h - oy);
                let max_r = (far_x * far_x + far_y * far_y).sqrt();
                let rr = (max_r * (0.2 + 0.8 * eased)).max(1.0);
                ripple_layers.push(
                    div()
                        .absolute()
                        .left(px(ox - rr))
                        .top(px(oy - rr))
                        .size(px(rr * 2.0))
                        .rounded_full()
                        .bg(on.alpha(0.12 * fade))
                        .into_any_element(),
                );
            } else {
                pressed_layer_alpha = pressed_layer_alpha.max(0.10 * fade * (0.4 + 0.6 * eased));
            }
        }
        if animating {
            window.request_animation_frame();
        }
        // Drop finished ripples lazily on the next interaction.

        let hover_target = if disabled {
            0.0
        } else {
            (if hovered { 0.08 } else { 0.0 }) + if selected { 0.10 } else { 0.0 }
        };

        let corner_target = match (pressed_radius, pressed && !disabled) {
            (Some(pr), true) => pr,
            _ => radius.top_left,
        };
        let morph = pressed_radius.is_some();

        let state_for_down = state.clone();
        let state_for_up = state.clone();
        let state_for_up_out = state.clone();
        let state_for_hover = state.clone();
        let bounds_for_canvas = bounds_cell.clone();

        let mut el = base
            .id(id.clone())
            .relative()
            .overflow_hidden()
            .when_some(bg, |el, bg| el.bg(bg))
            .child(
                // Tracks this surface's bounds for ripple origins (no repaint needed).
                canvas(
                    move |b, _, _| bounds_for_canvas.set(b),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(state_layer(
                &id,
                radius,
                morph.then_some(corner_target),
                hover_target,
                pressed_layer_alpha,
                on,
                motion,
            ))
            .children(ripple_layers);

        if !disabled {
            el = el
                .cursor_pointer()
                .on_hover(move |hovered: &bool, _, cx| {
                    state_for_hover.update(cx, |s, cx| {
                        s.hovered = *hovered;
                        cx.notify();
                    });
                })
                .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, cx| {
                    state_for_down.update(cx, |s, cx| {
                        let b = s.bounds.get();
                        let local = point(ev.position.x - b.origin.x, ev.position.y - b.origin.y);
                        let now = Instant::now();
                        s.ripples.retain(|r| {
                            r.released.is_none_or(|rel| {
                                now.saturating_duration_since(rel) < RIPPLE_FADE + RIPPLE_MIN_HOLD
                            })
                        });
                        s.ripples.push(Ripple {
                            origin: local,
                            started: now,
                            released: None,
                        });
                        s.pressed = true;
                        cx.notify();
                    });
                })
                .on_mouse_up(MouseButton::Left, move |_: &MouseUpEvent, _, cx| {
                    release(&state_for_up, cx);
                })
                .on_mouse_up_out(MouseButton::Left, move |_: &MouseUpEvent, _, cx| {
                    release(&state_for_up_out, cx);
                });
            if let Some(handler) = on_click {
                let state_for_click = state.clone();
                el = el.on_click(move |ev, window, cx| {
                    release(&state_for_click, cx);
                    handler(ev, window, cx);
                });
            }
        } else {
            el = el.opacity(0.38);
        }

        let spring = motion.fast_spatial();
        let rest = radius;
        el.with_spring(
            SharedString::from(format!("{id}-shape")),
            SpringAnimation::new(spring).to(corner_target),
            move |el, r: f32| {
                if morph {
                    el.rounded(px(r.max(0.0)))
                } else {
                    with_radius(el, rest)
                }
            },
        )
    }
}

/// The hover / selected / pressed layer over a [`Pressable`]. GPUI clips children to a rectangle,
/// not to rounded corners, so the layer carries the surface's own corners: the resting `radius`,
/// or, for shape-morphing surfaces, a spring to `morph_target` that tracks the surface's spring
/// (same spring, same target, so both corners move together).
fn state_layer(
    id: &ElementId,
    radius: Radius,
    morph_target: Option<f32>,
    hover_alpha: f32,
    pressed_alpha: f32,
    on: Color,
    motion: Motion,
) -> AnyElement {
    let layer = div().absolute().inset_0();
    let layer = if morph_target.is_some() { layer } else { with_radius(layer, radius) };
    let layer = layer.with_spring(
        SharedString::from(format!("{id}-hover")),
        SpringAnimation::new(motion.fast_effects()).to(hover_alpha),
        move |el, a: f32| el.bg(on.alpha(a.max(0.0) + pressed_alpha)),
    );
    match morph_target {
        Some(target) => layer
            .with_spring(
                SharedString::from(format!("{id}-layer-shape")),
                SpringAnimation::new(motion.fast_spatial()).to(target),
                move |el, r: f32| el.map_element(|d| d.rounded(px(r.max(0.0)))),
            )
            .into_any_element(),
        None => layer.into_any_element(),
    }
}

fn release(state: &Entity<PressState>, cx: &mut App) {
    state.update(cx, |s, cx| {
        if s.pressed {
            s.pressed = false;
            let now = Instant::now();
            for r in s.ripples.iter_mut().filter(|r| r.released.is_none()) {
                r.released = Some(now);
            }
            cx.notify();
        }
    });
}

use gpui_kit::prelude::FluentBuilder as _;

// ============================================================================
// Buttons
// ============================================================================

/// Which M3 button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Filled,
    Tonal,
    Outlined,
    Text,
    Danger,
}

/// An M3 Expressive pill button (40px tall): corners morph from round to 12px while pressed.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    p: &M3Palette,
    message: Message,
    cx: &Context<ZaloApp>,
) -> Pressable {
    button_with_icon(id, None, label, kind, p, message, cx)
}

/// [`button`] with a leading 18px icon.
pub fn button_with_icon(
    id: impl Into<ElementId>,
    icon: Option<&'static str>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    p: &M3Palette,
    message: Message,
    cx: &Context<ZaloApp>,
) -> Pressable {
    let (bg, fg, border) = match kind {
        ButtonKind::Filled => (Some(p.primary), p.on_primary, None),
        ButtonKind::Tonal => (Some(p.secondary_container), p.on_secondary_container, None),
        ButtonKind::Outlined => (None, p.primary, Some(p.outline)),
        ButtonKind::Text => (None, p.primary, None),
        ButtonKind::Danger => (Some(p.error), p.on_error, None),
    };
    let mut b = pressable(id, fg)
        .radius(20.0)
        .pressed_radius(12.0)
        .h(px(40.0))
        .px(px(if kind == ButtonKind::Text { 12.0 } else { 24.0 }))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .flex_none()
        .text_color(fg)
        .on_click_msg(message, cx);
    if let Some(bg) = bg {
        b = b.surface(bg);
    }
    if let Some(border) = border {
        b = b.border_1().border_color(border);
    }
    if let Some(icon) = icon {
        b = b.child(svg_icon(icon, 18.0, fg));
    }
    b.child(ty::label_large(label).whitespace_nowrap())
}

/// Standard M3 `IconButton`: a 40x40 circle holding a 24px icon.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: &'static str,
    tint: Color,
    p: &M3Palette,
    message: Message,
    cx: &Context<ZaloApp>,
) -> Pressable {
    let _ = p;
    pressable(id, tint)
        .radius(20.0)
        .size(px(40.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .on_click_msg(message, cx)
        .child(svg_icon(icon, 24.0, tint))
}

/// A filled circular icon button (composer send / mic / attach): squircles while pressed.
pub fn filled_icon_button(
    id: impl Into<ElementId>,
    icon: &'static str,
    size: f32,
    bg: Color,
    fg: Color,
    message: Message,
    cx: &Context<ZaloApp>,
) -> Pressable {
    pressable(id, fg)
        .surface(bg)
        .radius(size / 2.0)
        .pressed_radius(size * 0.3)
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .on_click_msg(message, cx)
        .child(svg_icon(icon, (size * 0.5).round(), fg))
}

/// M3 FAB (56px, `primaryContainer`, 16px corners → 12px while pressed), level-3 shadow.
pub fn fab(
    id: impl Into<ElementId>,
    icon: &'static str,
    p: &M3Palette,
    message: Message,
    cx: &Context<ZaloApp>,
) -> Pressable {
    let mut b = pressable(id, p.on_primary_container)
        .surface(p.primary_container)
        .radius(16.0)
        .pressed_radius(10.0)
        .size(px(56.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .shadow(elevation_shadow(p, 3))
        .on_click_msg(message, cx)
        .child(svg_icon(icon, 24.0, p.on_primary_container));
    if !p.dark {
        b = b.border_1().border_color(with_alpha(p.primary, 0.30));
    }
    b
}

// ============================================================================
// Rows, chips, groups
// ============================================================================

/// One row of a bottom sheet / menu (`SheetActionRow`): 24px icon, 16px gap, `bodyLarge` Medium,
/// 52px tall, 16px rounded state layer.
pub fn sheet_action_row(
    id: impl Into<ElementId>,
    icon: &'static str,
    label: impl Into<SharedString>,
    destructive: bool,
    p: &M3Palette,
    message: Message,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let tint = if destructive { p.error } else { p.on_surface };
    div()
        .px(px(12.0))
        .py(px(2.0))
        .child(
            pressable(id, tint)
                .radius(16.0)
                .h(px(52.0))
                .px(px(12.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(16.0))
                .text_color(tint)
                .on_click_msg(message, cx)
                .child(svg_icon(icon, 24.0, tint))
                .child(ty::body_large(label).font_weight(ty::MEDIUM)),
        )
        .into_any_element()
}

/// M3E section header (`SectionHeader`): `titleSmall` SemiBold, padded 16/16/16/8.
pub fn section_header(title: impl Into<SharedString>, p: &M3Palette) -> Div {
    div()
        .pt(px(16.0))
        .px(px(16.0))
        .pb(px(8.0))
        .child(
            ty::title_small(title)
                .font_weight(ty::SEMIBOLD)
                .text_color(p.on_surface),
        )
}

/// Pill badge with a number or `"@"` (`CountBadge`): at least 22x22, `labelMedium` Bold.
pub fn count_badge(label: impl Into<SharedString>, bg: Color, fg: Color) -> Div {
    div()
        .h(px(22.0))
        .min_w(px(22.0))
        .px(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .child(ty::label_medium(label).font_weight(ty::BOLD))
}

/// Material 3 Expressive stacked settings group: 24px outer corners, 6px inner corners, 4px gaps,
/// `surfaceContainerLow`. Items are laid out edge to edge inside their segment.
pub fn settings_group(items: Vec<AnyElement>, p: &M3Palette) -> Div {
    let count = items.len();
    let mut c = col().gap(px(4.0)).w_full();
    for (idx, item) in items.into_iter().enumerate() {
        c = c.child(
            with_radius(div(), expressive_group_radius(idx, count))
                .w_full()
                .overflow_hidden()
                .bg(p.surface_container_low)
                .child(item),
        );
    }
    c
}

/// A clickable settings / info row inside a [`settings_group`] segment (no own background).
pub fn group_row(
    id: impl Into<ElementId>,
    index: usize,
    count: usize,
    p: &M3Palette,
    message: Message,
    cx: &Context<ZaloApp>,
) -> Pressable {
    let r = expressive_group_radius(index, count);
    pressable(id, p.on_surface)
        .radius(r)
        .w_full()
        .min_h(px(56.0))
        .px(px(16.0))
        .py(px(12.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(16.0))
        .on_click_msg(message, cx)
}

/// Material 3 Expressive connected button group (`All / Unread / Groups`): 40px segments 2px apart,
/// the selected one `primaryContainer` with fully round ends; the others get 8px inner corners.
/// The selection's corners morph on the fast spatial spring as it moves.
pub fn connected_button_group(
    id: &str,
    items: Vec<(SharedString, bool, Message)>,
    p: &M3Palette,
    motion: Motion,
    cx: &Context<ZaloApp>,
) -> Div {
    let count = items.len();
    let mut r = row().gap(px(2.0)).w_full();
    for (idx, (label, selected, message)) in items.into_iter().enumerate() {
        let (bg, fg) = if selected {
            (p.primary_container, p.on_primary_container)
        } else {
            (p.surface_container_high, p.on_surface_variant)
        };
        let outer = 20.0;
        let inner = if selected { 20.0 } else { 8.0 };
        let radius = Radius {
            top_left: if idx == 0 { outer } else { inner },
            bottom_left: if idx == 0 { outer } else { inner },
            top_right: if idx + 1 == count { outer } else { inner },
            bottom_right: if idx + 1 == count { outer } else { inner },
        };
        r = r.child(
            pressable(SharedString::from(format!("{id}-{idx}")), fg)
                .surface(bg)
                .radius(radius)
                .motion(motion)
                .flex_1()
                .h(px(40.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .justify_center()
                .text_color(fg)
                .on_click_msg(message, cx)
                .child(
                    ty::label_large(label)
                        .font_weight(if selected { ty::BOLD } else { ty::MEDIUM })
                        .whitespace_nowrap(),
                ),
        );
    }
    r
}

/// M3 filter chip (32px, 8px corners): selected chips fill with `secondaryContainer` and show a check.
pub fn filter_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    p: &M3Palette,
    message: Message,
    cx: &Context<ZaloApp>,
) -> Pressable {
    let (bg, fg) = if selected {
        (Some(p.secondary_container), p.on_secondary_container)
    } else {
        (None, p.on_surface_variant)
    };
    let mut chip = pressable(id, fg)
        .radius(8.0)
        .pressed_radius(16.0)
        .h(px(32.0))
        .px(px(12.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .flex_none()
        .text_color(fg)
        .on_click_msg(message, cx);
    match bg {
        Some(bg) => chip = chip.surface(bg),
        None => chip = chip.border_1().border_color(p.outline_variant),
    }
    if selected {
        chip = chip.child(svg_icon(crate::ui::icons::ICON_CHECK, 18.0, fg));
    }
    chip.child(ty::label_large(label).whitespace_nowrap())
}

/// Compact pill chip (label chip, status pill).
pub fn pill_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    p: &M3Palette,
    message: Message,
    cx: &Context<ZaloApp>,
) -> Pressable {
    let (bg, fg) = if active {
        (p.primary_container, p.on_primary_container)
    } else {
        (p.surface_container_high, p.on_surface_variant)
    };
    let mut chip = pressable(id, fg)
        .surface(bg)
        .radius(14.0)
        .h(px(28.0))
        .px(px(11.0))
        .flex()
        .items_center()
        .flex_none()
        .text_color(fg)
        .on_click_msg(message, cx)
        .child(ty::label_medium(label).whitespace_nowrap());
    if active {
        chip = chip.border_1().border_color(p.primary);
    }
    chip
}

// ============================================================================
// Switch, slider, select
// ============================================================================

/// M3 switch (52x32): the thumb slides and grows (16px off → 24px on → 28px pressed) on the fast
/// spatial spring, and the track color crossfades.
#[derive(IntoElement)]
pub struct M3Switch {
    id: ElementId,
    on: bool,
    p: M3Palette,
    motion: Motion,
    on_click: Option<ClickHandler>,
    disabled: bool,
}

pub fn m3_switch(
    id: impl Into<ElementId>,
    on: bool,
    p: &M3Palette,
    motion: Motion,
    message: Message,
    cx: &Context<ZaloApp>,
) -> M3Switch {
    M3Switch {
        id: id.into(),
        on,
        p: *p,
        motion,
        on_click: Some(click(message, cx)),
        disabled: false,
    }
}

impl M3Switch {
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for M3Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let M3Switch {
            id,
            on,
            p,
            motion,
            on_click,
            disabled,
        } = self;
        let pressed = window.use_keyed_state(
            SharedString::from(format!("{id}-pressed")),
            cx,
            |_, _| false,
        );
        let is_pressed = *pressed.read(cx);
        let target = if on { 1.0_f32 } else { 0.0 };
        let pressed_down = pressed.clone();
        let pressed_up = pressed.clone();
        let pressed_out = pressed.clone();

        let mut el = div()
            .id(id.clone())
            .w(px(52.0))
            .h(px(32.0))
            .flex_none()
            .relative()
            .rounded_full();
        if disabled {
            el = el.opacity(0.38);
        } else {
            el = el
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    pressed_down.update(cx, |v, cx| {
                        *v = true;
                        cx.notify();
                    })
                })
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    pressed_up.update(cx, |v, cx| {
                        *v = false;
                        cx.notify();
                    })
                })
                .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                    pressed_out.update(cx, |v, cx| {
                        *v = false;
                        cx.notify();
                    })
                });
            if let Some(handler) = on_click {
                let pressed_click = pressed.clone();
                el = el.on_click(move |ev, window, cx| {
                    pressed_click.update(cx, |v, cx| {
                        if *v {
                            *v = false;
                            cx.notify();
                        }
                    });
                    handler(ev, window, cx);
                });
            }
        }

        el.with_spring(
            SharedString::from(format!("{id}-thumb")),
            SpringAnimation::new(motion.fast_spatial()).to(target),
            move |el, t: f32| {
                let tc = t.clamp(0.0, 1.0);
                let track = crate::ui::theme::lerp_color(p.surface_container_highest, p.primary, tc);
                let border = crate::ui::theme::lerp_color(p.outline, p.primary, tc);
                let thumb_color = crate::ui::theme::lerp_color(p.on_surface_variant, p.on_primary, tc);
                let size = if is_pressed { 28.0 } else { 16.0 + 8.0 * tc };
                let center_x = 16.0 + 20.0 * t;
                el.bg(track).border_2().border_color(border).child(
                    div()
                        .absolute()
                        .left(px(center_x - size / 2.0 - 2.0))
                        .top(px(16.0 - size / 2.0 - 2.0))
                        .size(px(size))
                        .rounded_full()
                        .bg(thumb_color),
                )
            },
        )
    }
}

/// M3 slider over `range`: a 16px track with a 4px-wide handle. Dragging or clicking sends
/// `on_change(value)`.
#[derive(IntoElement)]
pub struct M3Slider {
    id: ElementId,
    value: f32,
    range: std::ops::RangeInclusive<f32>,
    p: M3Palette,
    on_change: Rc<dyn Fn(f32) -> Message>,
    app: gpui_kit::WeakEntity<ZaloApp>,
}

pub fn m3_slider(
    id: impl Into<ElementId>,
    value: f32,
    range: std::ops::RangeInclusive<f32>,
    p: &M3Palette,
    on_change: impl Fn(f32) -> Message + 'static,
    cx: &Context<ZaloApp>,
) -> M3Slider {
    M3Slider {
        id: id.into(),
        value,
        range,
        p: *p,
        on_change: Rc::new(on_change),
        app: cx.weak_entity(),
    }
}

impl RenderOnce for M3Slider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let M3Slider {
            id,
            value,
            range,
            p,
            on_change,
            app,
        } = self;
        let bounds = window.use_keyed_state(
            SharedString::from(format!("{id}-bounds")),
            cx,
            |_, _| Rc::new(Cell::new(Bounds::<Pixels>::default())),
        );
        let dragging = window.use_keyed_state(
            SharedString::from(format!("{id}-drag")),
            cx,
            |_, _| false,
        );
        let cell = bounds.read(cx).clone();
        let (lo, hi) = (*range.start(), *range.end());
        let frac = ((value - lo) / (hi - lo)).clamp(0.0, 1.0);
        let is_dragging = *dragging.read(cx);

        let set_from = {
            let cell = cell.clone();
            let on_change = on_change.clone();
            let app = app.clone();
            Rc::new(move |x: Pixels, cx: &mut App| {
                let b = cell.get();
                let w = f32::from(b.size.width).max(1.0);
                let f = (f32::from(x - b.origin.x) / w).clamp(0.0, 1.0);
                let v = lo + (hi - lo) * f;
                let msg = on_change(v);
                let _ = app.update(cx, |app, cx| app.dispatch(msg, cx));
            })
        };
        let set_down = set_from.clone();
        let set_move = set_from;
        let drag_down = dragging.clone();
        let drag_move = dragging.clone();
        let drag_out = dragging.clone();
        let drag_up = dragging;
        let cell_canvas = cell;

        let track_h = 16.0;
        div()
            .id(id)
            .h(px(44.0))
            .w_full()
            .relative()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, cx| {
                drag_down.update(cx, |d, _| *d = true);
                set_down(ev.position.x, cx);
            })
            .on_mouse_move(move |ev: &gpui_kit::MouseMoveEvent, _, cx| {
                if *drag_move.read(cx) && ev.pressed_button == Some(MouseButton::Left) {
                    set_move(ev.position.x, cx);
                }
            })
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                drag_up.update(cx, |d, _| *d = false);
            })
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                drag_out.update(cx, |d, _| *d = false);
            })
            .child(
                canvas(move |b, _, _| cell_canvas.set(b), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(
                row()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px((44.0 - track_h) / 2.0))
                    .h(px(track_h))
                    .gap(px(6.0))
                    .child(
                        div()
                            .h_full()
                            .flex_basis(gpui_kit::relative(frac))
                            .rounded_l(px(track_h / 2.0))
                            .rounded_r(px(2.0))
                            .bg(p.primary),
                    )
                    .child(
                        div()
                            .w(px(if is_dragging { 2.0 } else { 4.0 }))
                            .h(px(44.0))
                            .flex_none()
                            .rounded_full()
                            .bg(p.primary),
                    )
                    .child(
                        div()
                            .h_full()
                            .flex_1()
                            .rounded_r(px(track_h / 2.0))
                            .rounded_l(px(2.0))
                            .bg(p.secondary_container),
                    ),
            )
    }
}

/// An exposed dropdown (`ExposedDropdownMenu`): shows `selected` and opens a menu of `options`
/// that fades and grows in below the field.
#[derive(IntoElement)]
pub struct M3Select {
    id: ElementId,
    placeholder: SharedString,
    selected: Option<SharedString>,
    options: Vec<(SharedString, Message)>,
    p: M3Palette,
    app: gpui_kit::WeakEntity<ZaloApp>,
}

pub fn m3_select(
    id: impl Into<ElementId>,
    placeholder: impl Into<SharedString>,
    selected: Option<SharedString>,
    options: Vec<(SharedString, Message)>,
    p: &M3Palette,
    cx: &Context<ZaloApp>,
) -> M3Select {
    M3Select {
        id: id.into(),
        placeholder: placeholder.into(),
        selected,
        options,
        p: *p,
        app: cx.weak_entity(),
    }
}

/// A select over the microphones or speakers, with the system's default first.
pub fn device_select(
    id: &'static str,
    default: &'static str,
    devices: &[String],
    selected: Option<&str>,
    choose: fn(Option<String>) -> Message,
    p: &M3Palette,
    cx: &Context<ZaloApp>,
) -> M3Select {
    let named = devices.iter().map(|name| (SharedString::from(name.clone()), choose(Some(name.clone()))));
    let options = std::iter::once((default.into(), choose(None))).chain(named).collect();
    let selected = selected.unwrap_or(default).to_string();
    m3_select(id, default, Some(selected.into()), options, p, cx)
}

impl RenderOnce for M3Select {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let M3Select {
            id,
            placeholder,
            selected,
            options,
            p,
            app,
        } = self;
        let open = window.use_keyed_state(SharedString::from(format!("{id}-open")), cx, |_, _| false);
        let is_open = *open.read(cx);
        let menu = crate::ui::motion::presence(
            SharedString::from(format!("{id}-menu")),
            is_open,
            Duration::from_millis(220),
            window,
            cx,
        );
        let toggle = open.clone();
        let field_bounds = window.use_keyed_state(SharedString::from(format!("{id}-bounds")), cx, |_, _| {
            Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()))
        });
        let field_bounds = field_bounds.read(cx).clone();
        let label = selected.clone().unwrap_or(placeholder);
        let label_color = if selected.is_some() { p.on_surface } else { p.on_surface_variant };

        let field = pressable(SharedString::from(format!("{id}-field")), p.on_surface)
            .surface(p.surface_container_highest)
            .radius(12.0)
            .h(px(52.0))
            .w_full()
            .px(px(16.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .border_1()
            .border_color(if is_open { p.primary } else { p.outline_variant })
            .on_click(Rc::new(move |_, _, cx| {
                cx.stop_propagation();
                toggle.update(cx, |o, cx| {
                    *o = !*o;
                    cx.notify();
                })
            }))
            .child(ty::body_large(label).text_color(label_color).flex_1().truncate())
            .child(crate::ui::icons::svg_icon_rotated(
                crate::ui::icons::ICON_EXPAND_MORE,
                24.0,
                p.on_surface_variant,
                if is_open { 0.5 } else { 0.0 },
            ));

        let measured = field_bounds.clone();
        let measure = canvas(move |bounds, _, _| measured.set(bounds), |_, _, _, _| {}).absolute().inset_0();
        let mut root = div().relative().w_full().child(field).child(measure);
        if menu.should_render() {
            let t = menu.progress;
            let away = open.clone();
            let mut list = col()
                .id(SharedString::from(format!("{id}-popup")))
                .occlude()
                .on_mouse_down_out(move |ev: &MouseDownEvent, _, cx| {
                    // A click on the field closes it as well.
                    if !field_bounds.get().contains(&ev.position) {
                        cx.stop_propagation();
                        away.update(cx, |o, cx| {
                            *o = false;
                            cx.notify();
                        });
                    }
                })
                .py(px(8.0))
                .w_full()
                .bg(p.surface_container)
                .rounded(px(12.0))
                .shadow(elevation_shadow(&p, 2))
                .opacity(t)
                .max_h(px(280.0 * t.max(0.05)))
                .overflow_x_hidden()
                .overflow_y_scroll();
            for (idx, (option, message)) in options.into_iter().enumerate() {
                let close = open.clone();
                let app = app.clone();
                let is_sel = selected.as_ref() == Some(&option);
                list = list.child(
                    pressable(SharedString::from(format!("{id}-opt-{idx}")), p.on_surface)
                        .flex_none()
                        .h(px(48.0))
                        .px(px(16.0))
                        .flex()
                        .items_center()
                        .when(is_sel, |el| el.bg(p.secondary_container))
                        .on_click(Rc::new(move |_, _, cx| {
                            cx.stop_propagation();
                            close.update(cx, |o, cx| {
                                *o = false;
                                cx.notify();
                            });
                            let msg = message.clone();
                            let _ = app.update(cx, |app, cx| app.dispatch(msg, cx));
                        }))
                        .child(ty::body_large(option).truncate()),
                );
            }
            root = root.child(
                gpui_kit::deferred(
                    gpui_kit::anchored()
                        .snap_to_window_with_margin(px(8.0))
                        .child(div().w(px(320.0)).pt(px(4.0)).top(px((1.0 - t) * -8.0)).child(list)),
                )
                .with_priority(1),
            );
        }
        root
    }
}

// ============================================================================
// Text fields
// ============================================================================

/// Pill-shaped search field (`SearchTopBar`, sticker search): `surfaceContainerHigh`, 48px tall,
/// leading icon, the bound single-line input.
pub fn search_field(input: &Entity<InputState>, icon: &'static str, p: &M3Palette) -> Div {
    row()
        .h(px(48.0))
        .w_full()
        .px(px(16.0))
        .gap(px(12.0))
        .rounded_full()
        .bg(p.surface_container_high)
        .child(svg_icon(icon, 22.0, p.on_surface_variant))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(ty::text_px(15.5))
                .child(Input::new(input).appearance(false).bordered(false)),
        )
}

/// M3 filled text field: `surfaceContainerHighest`, 12px top corners, an `outline` underline
/// (2px `primary` when focused), optional floating label above the text.
#[derive(IntoElement)]
pub struct TextField {
    input: Entity<InputState>,
    label: Option<SharedString>,
    p: M3Palette,
    trailing: Option<AnyElement>,
}

pub fn text_field(input: &Entity<InputState>, label: Option<&str>, p: &M3Palette) -> TextField {
    TextField {
        input: input.clone(),
        label: label.map(|l| SharedString::from(l.to_string())),
        p: *p,
        trailing: None,
    }
}

impl TextField {
    pub fn trailing(mut self, el: impl IntoElement) -> Self {
        self.trailing = Some(el.into_any_element());
        self
    }
}

impl RenderOnce for TextField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let TextField {
            input,
            label,
            p,
            trailing,
        } = self;
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let line = if focused { p.primary } else { p.outline };
        let mut inner = col().flex_1().min_w(px(0.0)).gap(px(2.0));
        if let Some(label) = label {
            inner = inner.child(
                ty::body_small(label).text_color(if focused { p.primary } else { p.on_surface_variant }),
            );
        }
        inner = inner.child(
            div()
                .text_size(ty::text_px(15.5))
                .child(Input::new(&input).appearance(false).bordered(false)),
        );
        row()
            .w_full()
            .min_h(px(56.0))
            .px(px(16.0))
            .py(px(6.0))
            .gap(px(8.0))
            .rounded_tl(px(12.0))
            .rounded_tr(px(12.0))
            .bg(p.surface_container_highest)
            .border_b(px(if focused { 2.0 } else { 1.0 }))
            .border_color(line)
            .child(inner)
            .children(trailing)
    }
}

/// A borderless multi-line field (the composer, notes) inside the caller's container.
pub fn bare_text_area(input: &Entity<TextareaState>) -> Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .text_size(ty::text_px(15.5))
        .child(Textarea::new(input).appearance(false).bordered(false))
}

/// A borderless single-line field inside the caller's container.
pub fn bare_input(input: &Entity<InputState>) -> Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .text_size(ty::text_px(15.5))
        .child(Input::new(input).appearance(false).bordered(false))
}

// ============================================================================
// Avatars and images
// ============================================================================

/// Person or group avatar: photo when downloaded, else the deterministic 12-color initial badge.
/// Circle for people, 30% rounded squircle for groups. Respects the `hide_avatars` privacy mode.
pub fn avatar(
    name: &str,
    image: Option<Picture>,
    key: &str,
    is_group: bool,
    size: f32,
    hide_avatars: bool,
    p: &M3Palette,
) -> AnyElement {
    let radius = if is_group { size * 0.30 } else { size / 2.0 };
    let frame = || div().size(px(size)).flex_none().rounded(px(radius)).overflow_hidden();
    if hide_avatars {
        let icon = if is_group { ICON_PEOPLE } else { ICON_PERSON };
        return frame()
            .bg(p.surface_container_high)
            .flex()
            .items_center()
            .justify_center()
            .child(svg_icon(icon, size * 0.5, p.on_surface_variant))
            .into_any_element();
    }
    if let Some(image) = image {
        return img(ImageSource::Render(image))
            .size(px(size))
            .flex_none()
            .rounded(px(radius))
            .object_fit(ObjectFit::Cover)
            .into_any_element();
    }
    let colors = avatar_colors_for_theme(key, p.dark);
    let inner: AnyElement = if is_group && name.trim().is_empty() {
        svg_icon(ICON_PEOPLE, size * 0.5, colors.content).into_any_element()
    } else {
        ty::styled(initial(name), (size * 0.40).max(11.0), ty::SEMIBOLD, (size * 0.5).max(14.0))
            .text_color(colors.content)
            .into_any_element()
    };
    frame()
        .bg(colors.container)
        .flex()
        .items_center()
        .justify_center()
        .child(inner)
        .into_any_element()
}

/// A picture cropped to fill `width x height` with rounded corners (avatars, album tiles).
pub fn rounded_image(image: Picture, width: f32, height: f32, radius: Radius) -> AnyElement {
    with_radius(img(ImageSource::Render(image)), radius)
        .w(px(width))
        .h(px(height))
        .flex_none()
        .object_fit(ObjectFit::Cover)
        .into_any_element()
}

/// A picture fitted inside `width x height` without cropping, clipped only to `radius`.
pub fn rounded_image_contain(image: Picture, width: f32, height: f32, radius: Radius) -> AnyElement {
    with_radius(img(ImageSource::Render(image)), radius)
        .w(px(width))
        .h(px(height))
        .flex_none()
        .object_fit(ObjectFit::Contain)
        .into_any_element()
}

// ============================================================================
// Progress & loading
// ============================================================================

/// M3 Expressive `LoadingIndicator`: a morphing, rotating shape (alternating the 9-sided cookie
/// and the soft burst) in a `primaryContainer` circle. Driven per frame by GPUI.
pub fn loading_indicator(id: impl Into<ElementId>, size: f32, p: &M3Palette) -> AnyElement {
    let p = *p;
    let inner = size * 0.62;
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .bg(p.primary_container)
        .flex()
        .items_center()
        .justify_center()
        .with_animation(
            id,
            gpui_kit::Animation::new(Duration::from_millis(1600)).repeat(),
            move |el, t| {
                // Two shapes per cycle; each spins 3/8 turn and breathes slightly.
                let half = if t < 0.5 { t * 2.0 } else { (t - 0.5) * 2.0 };
                let eased = crate::ui::motion::cubic_bezier(0.4, 0.0, 0.2, 1.0)(half);
                let turns = t * 1.0 + eased * 0.125;
                let breathe = 0.86 + 0.14 * (std::f32::consts::PI * half).sin();
                let source = if t < 0.5 {
                    crate::ui::icons::cookie_9_sided_svg(hex(0x000000))
                } else {
                    soft_burst_svg(hex(0x000000))
                };
                el.child(
                    svg_shape(source, inner, inner, p.on_primary_container).with_transformation(
                        gpui_kit::Transformation::rotate(gpui_kit::Radians(
                            turns * std::f32::consts::TAU,
                        ))
                        .with_scaling(gpui_kit::size(breathe, breathe)),
                    ),
                )
            },
        )
        .into_any_element()
}

/// M3 Expressive wavy linear progress: the active part is a travelling sine wave, the rest a flat
/// track. `progress` is 0..=1; the wave moves continuously while shown.
pub fn wavy_progress(id: impl Into<ElementId>, progress: f32, p: &M3Palette) -> AnyElement {
    let p = *p;
    let progress = progress.clamp(0.0, 1.0);
    div()
        .w_full()
        .h(px(14.0))
        .with_animation(
            id,
            gpui_kit::Animation::new(Duration::from_millis(1400)).repeat(),
            move |el, phase| {
                el.child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            let w = f32::from(bounds.size.width);
                            let h = f32::from(bounds.size.height);
                            let ox = bounds.origin.x;
                            let oy = bounds.origin.y;
                            let cy = h / 2.0;
                            let active_w = w * progress;
                            // Track
                            let mut track = PathBuilder::stroke(px(3.5));
                            track.move_to(point(ox + px((active_w + 4.0).min(w)), oy + px(cy)));
                            track.line_to(point(ox + px(w), oy + px(cy)));
                            if let Ok(path) = track.build() {
                                window.paint_path(path, p.surface_container_highest.to_hsla());
                            }
                            if active_w > 2.0 {
                                let amp = 2.6_f32;
                                let wavelength = 26.0_f32;
                                let shift = phase * std::f32::consts::TAU;
                                let steps = (active_w / 2.0).ceil().max(4.0) as usize;
                                let mut wave = PathBuilder::stroke(px(3.8));
                                for i in 0..=steps {
                                    let x = active_w * (i as f32 / steps as f32);
                                    let y = cy
                                        + amp
                                            * (x / wavelength * std::f32::consts::TAU - shift).sin();
                                    let pt = point(ox + px(x), oy + px(y));
                                    if i == 0 {
                                        wave.move_to(pt);
                                    } else {
                                        wave.line_to(pt);
                                    }
                                }
                                if let Ok(path) = wave.build() {
                                    window.paint_path(path, p.primary.to_hsla());
                                }
                            }
                        },
                    )
                    .size_full(),
                )
            },
        )
        .into_any_element()
}

// ============================================================================
// Overlays: dialog, sheet, menu, snackbar
// ============================================================================

/// Full-window scrim (fades with `progress`) that dismisses on click and blocks
/// mouse/hover/scroll events from bleeding into layers underneath.
fn scrim(id: &str, progress: f32, message: Message, cx: &Context<ZaloApp>) -> Stateful<Div> {
    div()
        .id(SharedString::from(id.to_string()))
        .occlude()
        .absolute()
        .inset_0()
        .bg(SCRIM.alpha(SCRIM.a * progress))
        .on_click(ZaloApp::on_click(message, cx))
}

/// An M3 dialog: scrim plus a centered elevated surface that fades in and rises 24px into place
/// (and reverses on exit). `content` is the dialog body; `progress` comes from a presence.
pub fn dialog(
    content: impl IntoElement,
    max_width: f32,
    p: &M3Palette,
    progress: f32,
    on_dismiss: Message,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let t = progress.clamp(0.0, 1.0);
    div()
        .absolute()
        .inset_0()
        .child(scrim("dialog-scrim", t, on_dismiss, cx))
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(24.0))
                .child(
                    div()
                        .id("dialog-surface")
                        .occlude()
                        .w_full()
                        .max_w(px(max_width))
                        .max_h_full()
                        .flex()
                        .flex_col()
                        .relative()
                        .top(px((1.0 - t) * 24.0))
                        .opacity(t)
                        .child(
                            // Scrolls when the window is too low for it: the buttons are at the end.
                            elevated_card(p, 28.0)
                                .id("dialog-card")
                                .w_full()
                                .min_h(px(0.0))
                                .overflow_x_hidden()
                                .overflow_y_scroll()
                                .child(content),
                        ),
                ),
        )
        .into_any_element()
}

/// `ModalBottomSheet`: scrim plus a sheet anchored to the bottom edge (28px top corners, drag
/// handle, `surfaceContainerLow`) that slides up on the spatial curve and back down on exit.
pub fn bottom_sheet(
    content: impl IntoElement,
    p: &M3Palette,
    progress: f32,
    on_dismiss: Message,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let t = progress.clamp(0.0, 1.0);
    let handle = div()
        .w(px(32.0))
        .h(px(4.0))
        .rounded_full()
        .bg(p.on_surface_variant.alpha(0.4));
    div()
        .absolute()
        .inset_0()
        .child(scrim("sheet-scrim", t, on_dismiss, cx))
        .child(
            div().absolute().inset_0().flex().flex_col().justify_end().items_center().child(
                div()
                    .id("sheet-surface")
                    .occlude()
                    .w_full()
                    .max_w(px(640.0))
                    .relative()
                    .top(px((1.0 - t) * 320.0))
                    .rounded_tl(px(28.0))
                    .rounded_tr(px(28.0))
                    .bg(p.surface_container_low)
                    .text_color(p.on_surface)
                    .shadow(elevation_shadow(p, 2))
                    .pb(px(20.0))
                    .child(row().w_full().justify_center().py(px(22.0)).child(handle))
                    .child(content),
            ),
        )
        .into_any_element()
}

/// A `DropdownMenu` anchored to the top-end corner `top` px below the window top: a click-away
/// layer plus a `surfaceContainer` card that fades and drops 8px into place.
/// Each item is `(label, enabled, message)`.
pub fn dropdown_menu(
    id: &str,
    items: Vec<(SharedString, bool, Message)>,
    top: f32,
    p: &M3Palette,
    progress: f32,
    on_dismiss: Message,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let t = progress.clamp(0.0, 1.0);
    let mut menu = col().w(px(220.0)).max_w(px(280.0)).py(px(8.0));
    for (idx, (label, enabled, message)) in items.into_iter().enumerate() {
        let fg = if enabled { p.on_surface } else { p.on_surface.alpha(0.38) };
        menu = menu.child(
            pressable(SharedString::from(format!("{id}-item-{idx}")), fg)
                .w_full()
                .h(px(48.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .disabled(!enabled)
                .on_click_msg(message, cx)
                .child(
                    ty::label_large(label)
                        .font_weight(ty::REGULAR)
                        .text_color(fg)
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate(),
                ),
        );
    }
    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .id(SharedString::from(format!("{id}-away")))
                .occlude()
                .absolute()
                .inset_0()
                .on_click(ZaloApp::on_click(on_dismiss, cx)),
        )
        .child(
            div()
                .id(SharedString::from(format!("{id}-card")))
                .occlude()
                .absolute()
                .top(px(top - (1.0 - t) * 8.0))
                .right(px(8.0))
                .max_w(px(360.0))
                .overflow_hidden()
                .opacity(t)
                .bg(p.surface_container)
                .text_color(p.on_surface)
                .rounded(px(4.0))
                .shadow(elevation_shadow(p, 2))
                .child(menu),
        )
        .into_any_element()
}

/// M3 snackbar above the composer: inverse surface, rises 24px and fades with `progress`.
pub fn snackbar(text: SharedString, p: &M3Palette, progress: f32) -> AnyElement {
    let t = progress.clamp(0.0, 1.0);
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(px(84.0 - (1.0 - t) * 24.0))
        .flex()
        .justify_center()
        .px(px(16.0))
        .opacity(t)
        .child(
            div()
                .max_w(px(560.0))
                .px(px(16.0))
                .py(px(14.0))
                .rounded(px(8.0))
                .bg(inverse_surface(p))
                .text_color(inverse_on_surface(p))
                .shadow(elevation_shadow(p, 3))
                .child(ty::body_medium(text)),
        )
        .into_any_element()
}

// ============================================================================
// Misc
// ============================================================================

/// Empty-list placeholder (`EmptyChats`): a 72px SoftBurst in `primaryContainer` with an icon,
/// a `titleMedium` title, a `bodyMedium` subtitle and an optional text action.
pub fn empty_state(
    icon: &'static str,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    action: Option<(SharedString, Message)>,
    p: &M3Palette,
    cx: &Context<ZaloApp>,
) -> Div {
    let burst = div()
        .size(px(72.0))
        .relative()
        .child(svg_shape(soft_burst_svg(hex(0x000000)), 72.0, 72.0, p.primary_container))
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(svg_icon(icon, 32.0, p.on_primary_container)),
        );
    let mut c = col()
        .w_full()
        .items_center()
        .gap(px(8.0))
        .pt(px(88.0))
        .child(burst)
        .child(div().h(px(4.0)))
        .child(ty::title_medium(title).text_color(p.on_surface))
        .child(
            ty::body_medium(subtitle)
                .text_color(p.on_surface_variant)
                .text_center()
                .px(px(32.0)),
        );
    if let Some((label, message)) = action {
        c = c.child(button("empty-action", label, ButtonKind::Text, p, message, cx));
    }
    c
}

/// Salmon-pink M3E SoftBurst badge for the "4x faster!" Easter egg.
pub fn four_x_badge(size: f32, compact: bool) -> AnyElement {
    let label = if compact { "4x!" } else { "4x faster!" };
    let text_size = if compact { (size * 0.26).max(10.0) } else { (size * 0.20).max(13.0) };
    div()
        .size(px(size))
        .relative()
        .flex_none()
        .child(svg_shape(soft_burst_svg(hex(0x000000)), size, size, hex(0xFF9EA8)))
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .text_center()
                .child(ty::styled(label, text_size, ty::BOLD, text_size * 1.15).text_color(hex(0x1F1114))),
        )
        .into_any_element()
}
