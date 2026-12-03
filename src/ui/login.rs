//! Material 3 Expressive login screen (`LoginScreen.kt`): `Cookie9Sided` hero that slowly turns
//! and breathes, a white QR card that fades in when the code arrives, live "Scanned by ..."
//! status, an expandable "How to log in" guide and logged-out banners.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Duration;

use base64::Engine as _;
use gpui_kit::{
    div, img, px, size, Animation, AnimationExt as _, AnyElement, Context, ImageSource, IntoElement,
    ObjectFit, ParentElement as _, Radians, Styled as _, StyledImage as _, Transformation, Window,
};

use crate::ui::icons::{
    cookie_9_sided_svg, svg_icon, svg_icon_rotated, svg_shape, ICON_EXPAND_MORE, ICON_HELP,
    ICON_QR_CODE, ICON_SETTINGS,
};
use crate::ui::motion::{self, Enter};
use crate::ui::pictures::{self, Picture};
use crate::ui::theme::{hex, M3Palette};
use crate::ui::typography as ty;
use crate::ui::widgets::{self, col, icon_button, loading_indicator, pressable, row, scroll_area};
use crate::ui::{Message, ZaloApp};

/// Decodes a `data:image/png;base64,...` (or raw base64) QR data URL into image bytes.
pub fn decode_qr_data_url(data_url: &str) -> Option<Vec<u8>> {
    let b64 = match data_url.split_once(",") {
        Some((_, rest)) => rest.trim(),
        None => data_url.trim(),
    };
    if b64.is_empty() {
        return None;
    }
    base64::engine::general_purpose::STANDARD.decode(b64).ok()
}

thread_local! {
    /// The last decoded QR picture, keyed by its data URL (so it is not rebuilt every frame).
    static QR_CACHE: RefCell<Option<(u64, Option<Picture>)>> = const { RefCell::new(None) };
}

/// Drops any cached decoded QR image (called when hiding to Eco Tray).
pub fn clear_qr_cache() {
    QR_CACHE.with(|cache| {
        *cache.borrow_mut() = None;
    });
}

fn url_key(url: &str) -> u64 {
    let mut h = DefaultHasher::new();
    url.hash(&mut h);
    h.finish()
}

/// The QR picture for `data_url`, decoded once; the previous code's texture is freed when it changes.
fn qr_image(data_url: &str, window: &mut Window) -> (u64, Option<Picture>) {
    let key = url_key(data_url);
    let (image, old) = QR_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((k, image)) = cache.as_ref() {
            if *k == key {
                return (image.clone(), None);
            }
        }
        let image = decode_qr_data_url(data_url)
            .and_then(|bytes| pictures::decode(&bytes, pictures::MAX_SIDE))
            .map(|d| d.picture);
        let old = cache.replace((key, image.clone())).and_then(|(_, old)| old);
        (image, old)
    });
    if let Some(old) = old {
        let _ = window.drop_image(old);
    }
    (key, image)
}

fn gap(h: f32) -> gpui_kit::Div {
    div().h(px(h)).w_full().flex_none()
}

/// A full-width, 54px pill action at the bottom of the login screen (`Button` / `OutlinedButton`).
fn big_action(
    id: &'static str,
    label: &'static str,
    filled: bool,
    message: Message,
    app: &ZaloApp,
    p: &M3Palette,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let fg = if filled { p.on_primary } else { p.primary };
    let mut b = pressable(id, fg)
        .radius(27.0)
        .pressed_radius(16.0)
        .motion(app.motion())
        .w_full()
        .h(px(54.0))
        .flex()
        .items_center()
        .justify_center()
        .on_click_msg(message, cx)
        .child(ty::label_large(label).font_weight(ty::SEMIBOLD).text_color(fg));
    if filled {
        b = b.surface(p.primary);
    } else {
        b = b.border_1().border_color(p.outline);
    }
    b.into_any_element()
}

/// The cookie hero: turns once per ~12s and breathes gently.
fn hero(app: &ZaloApp, p: &M3Palette) -> AnyElement {
    let shape = svg_shape(cookie_9_sided_svg(p.primary_container), 132.0, 132.0, p.primary_container);
    let shape: AnyElement = if app.motion().reduced {
        shape.into_any_element()
    } else {
        shape
            .with_animation(
                "login-hero",
                Animation::new(Duration::from_secs(12)).repeat(),
                |el, t| {
                    let breathe = 1.0 + 0.035 * (t * std::f32::consts::TAU * 6.0).sin();
                    el.with_transformation(
                        Transformation::rotate(Radians(t * std::f32::consts::TAU))
                            .with_scaling(size(breathe, breathe)),
                    )
                },
            )
            .into_any_element()
    };
    div()
        .relative()
        .size(px(132.0))
        .flex_none()
        .child(shape)
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(svg_icon(ICON_QR_CODE, 64.0, p.on_primary_container)),
        )
        .into_any_element()
}

/// Login, laid out like Android's `LoginScreen`: help and settings in the top bar, a centered hero (or QR),
/// headline and explanation, and full-width actions at the bottom.
pub fn view_login(
    app: &ZaloApp,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let motion = app.motion();
    let status = &app.status;
    let help = motion::presence(
        "login-help",
        app.login_help_expanded,
        motion::duration::MEDIUM2,
        window,
        cx,
    );
    let cx: &Context<ZaloApp> = cx;

    let top_bar = row()
        .h(px(64.0))
        .w_full()
        .px(px(4.0))
        .gap(px(4.0))
        .flex_none()
        .justify_end()
        .child(icon_button("login-help-btn", ICON_HELP, p.on_surface_variant, p, Message::ToggleLoginHelp, cx))
        .child(icon_button("login-settings-btn", ICON_SETTINGS, p.on_surface_variant, p, Message::OpenSettings(true), cx));

    let qr = status.qr_image.as_deref().map(|url| qr_image(url, window));
    let reconnecting = status.connecting_with_saved_session();
    let starting = status.state.is_empty() || status.state == "starting" || status.state == "logging_in";

    let mut center = col().w_full().items_center();
    if let Some((key, image)) = qr {
        let scanned = status.scanned_by.as_deref().filter(|s| !s.is_empty());
        let body_text = match scanned {
            Some(who) => format!("Scanned by {who}. Tap \u{201C}Log in\u{201D} on the phone to finish."),
            None => "Scan this code live with the QR scanner in the Zalo app (the QR icon next to \
                     search). Zalo doesn't accept a saved picture of it."
                .to_string(),
        };
        let picture: AnyElement = match image {
            Some(image) => img(ImageSource::Render(image))
                .size(px(228.0))
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => div().size(px(228.0)).into_any_element(),
        };
        let card = div()
            .size(px(260.0))
            .flex_none()
            .p(px(16.0))
            .rounded(px(28.0))
            .bg(hex(0xFFFFFF))
            .child(picture);
        center = center
            .child(gap(8.0))
            .child(ty::headline_medium("Scan to log in").text_color(p.on_surface).font_weight(ty::REGULAR))
            .child(gap(8.0))
            .child(ty::body_large(body_text).text_color(p.on_surface_variant).text_center())
            .child(gap(24.0))
            .child(motion::enter(card, format!("login-qr-{key:x}"), Enter::Rise(16.0), motion));
    } else if reconnecting || starting {
        center = center
            .child(gap(96.0))
            .child(loading_indicator("login-loading", 64.0, p))
            .child(gap(24.0))
            .child(
                ty::title_large(if reconnecting {
                    "Reconnecting your saved session\u{2026}"
                } else if status.state == "logging_in" {
                    "Logging in\u{2026}"
                } else {
                    "Starting Zal\u{1ECF}\u{2026}"
                })
                .text_color(p.on_surface)
                .text_center(),
            );
    } else {
        center = center
            .child(gap(48.0))
            .child(hero(app, p))
            .child(gap(32.0))
            .child(
                ty::headline_medium("Chat with Zalo, your way")
                    .font_weight(ty::REGULAR)
                    .text_color(p.on_surface)
                    .text_center(),
            )
            .child(gap(12.0))
            .child(
                ty::body_large(
                    "Log in like Zalo on a computer: get a QR code here and confirm it in the Zalo app.",
                )
                .text_color(p.on_surface_variant)
                .text_center(),
            );
    }

    // Why the session ended (`elsewhere` / `expired`), else the core's error in an error card.
    if let Some(reason) = status.logged_out_reason.as_deref() {
        let note = match reason {
            "elsewhere" => "You were logged out because Zalo Web was opened somewhere else.",
            "expired" => "Your saved session expired. Get a new QR code to log in again.",
            other => other,
        };
        center = center
            .child(gap(20.0))
            .child(ty::body_large(note.to_string()).text_color(p.error).text_center());
    } else if let Some(err) = status
        .error
        .as_deref()
        .or(app.core_error.as_deref())
        .filter(|e| !e.is_empty())
    {
        center = center.child(gap(20.0)).child(motion::enter(
            div()
                .w_full()
                .p(px(16.0))
                .rounded(px(24.0))
                .bg(p.error_container)
                .child(ty::body_medium(err.to_string()).text_color(p.on_error_container)),
            format!("login-error-{:x}", url_key(err)),
            Enter::Rise(12.0),
            motion,
        ));
    }

    // Expandable guide: fades and rises with presence.
    if help.should_render() {
        let t = help.progress.clamp(0.0, 1.0);
        let step = |n: &'static str, s: &'static str| {
            row()
                .gap(px(8.0))
                .items_start()
                .child(ty::body_medium(n).font_weight(ty::SEMIBOLD).text_color(p.primary))
                .child(div().flex_1().child(ty::body_medium(s).text_color(p.on_surface_variant)))
        };
        center = center.child(gap(20.0)).child(
            div().w_full().opacity(t).relative().top(px((1.0 - t) * -10.0)).child(
                col()
                    .w_full()
                    .p(px(18.0))
                    .gap(px(4.0))
                    .rounded(px(24.0))
                    .bg(p.surface_container_low)
                    .child(ty::title_medium("How to log in").text_color(p.on_surface))
                    .child(gap(4.0))
                    .child(step("1.", "Open Zalo on your phone."))
                    .child(step("2.", "Tap the QR scanner icon next to the search bar."))
                    .child(step("3.", "Point the camera at the code here and tap Log in."))
                    .child(step("\u{B7}", "Already run a zalom3ui server? Use Settings \u{2192} Connection."))
                    .child(
                        row().w_full().justify_end().child(
                            widgets::button("login-help-ok", "Got it", widgets::ButtonKind::Text, p, Message::ToggleLoginHelp, cx),
                        ),
                    ),
            ),
        );
    }

    // Bottom actions, full width.
    let mut actions: Vec<AnyElement> = Vec::new();
    if status.qr_image.is_some() {
        actions.push(big_action("login-new-qr", "Get a new QR code", true, Message::StartQrLogin, app, p, cx));
        actions.push(big_action("login-retry", "Retry now", false, Message::RetryConnection, app, p, cx));
    } else if reconnecting {
        actions.push(big_action("login-retry", "Retry now", true, Message::RetryConnection, app, p, cx));
        actions.push(big_action("login-use-qr", "Use a QR code instead", false, Message::StartQrLogin, app, p, cx));
    } else if starting {
        actions.push(big_action("login-get-qr", "Get QR code", true, Message::StartQrLogin, app, p, cx));
        actions.push(big_action("login-retry", "Retry now", false, Message::RetryConnection, app, p, cx));
    } else {
        actions.push(big_action("login-get-qr", "Get QR code", true, Message::StartQrLogin, app, p, cx));
        actions.push(
            pressable("login-how", p.primary)
                .radius(999.0)
                .motion(motion)
                .w_full()
                .py(px(12.0))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(4.0))
                .on_click_msg(Message::ToggleLoginHelp, cx)
                .child(ty::label_large("How does this work?").text_color(p.primary))
                .child(svg_icon_rotated(ICON_EXPAND_MORE, 20.0, p.primary, 0.5 * help.progress.clamp(0.0, 1.0)))
                .into_any_element(),
        );
    }

    let body = col()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .child(
            scroll_area("login-scroll")
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .items_center()
                .child(div().w_full().max_w(px(480.0)).px(px(24.0)).child(center)),
        )
        .child(
            col().w_full().items_center().flex_none().pt(px(8.0)).pb(px(16.0)).px(px(24.0)).child(
                col().w_full().max_w(px(480.0)).gap(px(10.0)).children(actions),
            ),
        );

    col()
        .size_full()
        .bg(p.background)
        .text_color(p.on_surface)
        .child(top_bar)
        .child(body)
        .into_any_element()
}
