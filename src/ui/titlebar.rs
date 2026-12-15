//! Client-side window decorations for Linux compositors that don't draw a title bar
//! themselves (GNOME/Mutter on Wayland, and some X11 setups).
//!
//! When GPUI reports [`Decorations::Client`], [`wrap`] puts an M3 title bar above the app (drag
//! to move, double-click to maximize, right-click for the compositor's window menu, plus
//! minimize / maximize / close) and invisible resize handles on the free window edges.
//! With server-side decorations (KDE, most X11 window managers, Windows) it returns the
//! content unchanged.

use gpui_kit::{
    div, px, AnyElement, ClickEvent, Context, CursorStyle, Decorations,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _,
    ResizeEdge, StatefulInteractiveElement as _, Styled as _, Window,
};

use super::icons::svg_icon;
use super::theme::M3Palette;
use super::typography as ty;
use super::{Message, ZaloApp};

/// Title bar height (matches libadwaita's compact header bar).
pub const TITLEBAR_HEIGHT: f32 = 36.0;
/// Width of the invisible resize grips along free window edges.
const GRIP: f32 = 6.0;
/// Thinner top grip so the 36px titlebar drag zone and 24px control buttons stay unobstructed.
const TOP_GRIP: f32 = 4.0;

const ICON_MINIMIZE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M6 17h12v2H6z"/></svg>"##;
const ICON_MAXIMIZE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M5 5h14v14H5V5zm2 2v10h10V7H7z"/></svg>"##;
const ICON_RESTORE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M8 4h12v12h-3v-2h1V6h-8v1H8V4zM4 8h12v12H4V8zm2 2v8h8v-8H6z"/></svg>"##;
const ICON_CLOSE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M18.3 5.71 16.89 4.3 12 9.17 7.11 4.3 5.7 5.71 10.59 10.6 5.7 15.49l1.41 1.41L12 12.01l4.89 4.89 1.41-1.41-4.89-4.89z"/></svg>"##;

/// Wraps `content` with a client-side title bar and resize grips when the compositor asks the
/// app to draw its own decorations; otherwise returns `content` as is.
pub fn wrap(
    content: AnyElement,
    title: &str,
    p: &M3Palette,
    window: &Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let Decorations::Client { tiling } = window.window_decorations() else {
        return content;
    };
    let maximized = window.is_maximized();
    let controls = window.window_controls();

    let drag_area = div()
        .id("csd-drag")
        .flex_1()
        .h_full()
        .flex()
        .items_center()
        .pl(px(16.0))
        .child(
            ty::title_small(title.to_string())
                .text_color(p.on_surface_variant)
                .whitespace_nowrap(),
        )
        .on_mouse_down(MouseButton::Left, |ev: &MouseDownEvent, window, _| {
            if ev.click_count >= 2 {
                window.zoom_window();
            } else {
                window.start_window_move();
            }
        })
        .on_mouse_down(MouseButton::Right, |ev: &MouseDownEvent, window, _| {
            window.show_window_menu(ev.position);
        });

    let mut buttons = div().flex().items_center().gap(px(6.0)).pr(px(8.0));
    if controls.minimize {
        buttons = buttons.child(control_button("csd-min", ICON_MINIMIZE, p, |_, window, _| {
            window.minimize_window();
        }));
    }
    if controls.maximize {
        let icon = if maximized { ICON_RESTORE } else { ICON_MAXIMIZE };
        buttons = buttons.child(control_button("csd-max", icon, p, |_, window, _| {
            window.zoom_window();
        }));
    }
    // Close goes through the controller, like the compositor's close request (tray or quit).
    let close_target = cx.weak_entity();
    buttons = buttons.child(control_button("csd-close", ICON_CLOSE, p, move |_, _, cx| {
        let _ = close_target.update(cx, |app, cx| app.dispatch(Message::WindowCloseRequested, cx));
    }));

    let bar = div()
        .flex_none()
        .h(px(TITLEBAR_HEIGHT))
        .w_full()
        .flex()
        .items_center()
        .bg(if p.amoled { p.background } else { p.surface_container })
        .border_b_1()
        .border_color(p.outline_variant)
        .child(drag_area)
        .child(buttons);

    let mut root = div()
        .size_full()
        .relative()
        .flex()
        .flex_col()
        .child(bar)
        .child(div().flex_1().min_h_0().relative().child(content));

    if !maximized {
        let (top, bottom, left, right) = (!tiling.top, !tiling.bottom, !tiling.left, !tiling.right);
        let grip = |id: &'static str, edge: ResizeEdge, cursor: CursorStyle| {
            div()
                .id(id)
                .occlude()
                .absolute()
                .cursor(cursor)
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    window.start_window_resize(edge);
                })
        };
        let g = px(GRIP);
        let tg = px(TOP_GRIP);
        if top {
            root = root.child(
                grip("csd-n", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                    .top_0()
                    .left(g)
                    .right(g)
                    .h(tg),
            );
        }
        if bottom {
            root = root.child(grip("csd-s", ResizeEdge::Bottom, CursorStyle::ResizeUpDown).bottom_0().left(g).right(g).h(g));
        }
        if left {
            root = root.child(grip("csd-w", ResizeEdge::Left, CursorStyle::ResizeLeftRight).left_0().top(tg).bottom(g).w(g));
        }
        if right {
            root = root.child(grip("csd-e", ResizeEdge::Right, CursorStyle::ResizeLeftRight).right_0().top(tg).bottom(g).w(g));
        }
        if top && left {
            root = root.child(grip("csd-nw", ResizeEdge::TopLeft, CursorStyle::ResizeUpLeftDownRight).top_0().left_0().w(g).h(tg));
        }
        if top && right {
            root = root.child(grip("csd-ne", ResizeEdge::TopRight, CursorStyle::ResizeUpRightDownLeft).top_0().right_0().w(g).h(tg));
        }
        if bottom && left {
            root = root.child(grip("csd-sw", ResizeEdge::BottomLeft, CursorStyle::ResizeUpRightDownLeft).bottom_0().left_0().size(g));
        }
        if bottom && right {
            root = root.child(grip("csd-se", ResizeEdge::BottomRight, CursorStyle::ResizeUpLeftDownRight).bottom_0().right_0().size(g));
        }
    }
    root.into_any_element()
}

/// A 24px round title-bar button (libadwaita style) with a hover tint.
fn control_button(
    id: &'static str,
    icon: &'static str,
    p: &M3Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> impl IntoElement {
    let hover = p.on_surface.alpha(0.10);
    div()
        .id(id)
        .size(px(24.0))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(p.on_surface.alpha(0.06))
        .hover(move |s| s.bg(hover))
        .cursor(CursorStyle::PointingHand)
        // Keep presses on the buttons from starting a window move.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
        .child(svg_icon(icon, 16.0, p.on_surface))
}
