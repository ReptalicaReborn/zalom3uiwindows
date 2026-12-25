//! Settings keeps navigation visible beside the active page on wide windows.
//! Subpages: Appearance (live preview, 4x Easter egg, accents, theme mode…), Privacy (app lock PIN,
//! screen privacy), Notifications & calls (device pickers), Chats (storage), Extras (every optional
//! feature), Connection (core mode, Android relay with scannable QR, desktop integration), Account
//! and Developer (perf overlay, replay mode, debug logs).

use gpui_kit::component::input::InputState;
use gpui_kit::{
    div, px, AnimationExt as _, AnyElement, Context, Div, ElementId, Entity,
    IntoElement, ParentElement as _, SharedString, SpringAnimation, Styled as _, Window,
};

use crate::models::{ChatAccent, ConcealedChats, ThemeMode};
use crate::ui::icons::{
    svg_icon, svg_raw, ICON_BACK, ICON_CHAT, ICON_CHECK, ICON_CHEVRON_RIGHT, ICON_CLOUD, ICON_CODE,
    ICON_COMPUTER, ICON_COPY, ICON_DELETE, ICON_DOWNLOAD, ICON_EXTRAS, ICON_LOCK, ICON_PALETTE,
    ICON_PEOPLE, ICON_QR_CODE, ICON_SHIELD, ICON_SYNC, ICON_UNMUTE, ICON_UPGRADE,
};
use crate::ui::motion::{self, Enter};
use crate::ui::runtime::InputOptions;
use crate::ui::theme::{accent_swatch_color, hex, lerp_color, Color, M3Palette};
use crate::ui::typography as ty;
use crate::ui::widgets::{
    self, bare_input, col, connected_button_group, device_select, four_x_badge, group_row, icon_button,
    m3_slider, m3_switch, pill_chip, pressable, row, scroll_area, section_header, settings_group,
    spacer, ButtonKind,
};
use crate::ui::{Message, SettingsPage, ZaloApp};
use crate::utils::{format_bytes, format_when, now_ms};


// Platform wording for OS-integration settings.
#[cfg(windows)]
mod os_text {
    pub const SYSTEM_ACCENT_SHORT: &str = "Windows accent";
    pub const SYSTEM_ACCENT_TITLE: &str = "Windows System Accent";
    pub const SYSTEM_ACCENT_USE: &str = "Use your Windows DWM accent color";
    pub const SYSTEM_ACCENT_MATCH: &str = "Match your Windows system accent color";
    pub const NOTIFICATIONS_SUB: &str =
        "Show native Windows toast notifications for incoming messages & calls";
    pub const AUTOSTART_TITLE: &str = "Start with Windows";
    pub const AUTOSTART_SUB: &str = "Launch Zalỏ automatically when you sign in to Windows";
}
#[cfg(not(windows))]
mod os_text {
    pub const SYSTEM_ACCENT_SHORT: &str = "System accent";
    pub const SYSTEM_ACCENT_TITLE: &str = "System Accent Color";
    pub const SYSTEM_ACCENT_USE: &str = "Use your desktop's accent color";
    pub const SYSTEM_ACCENT_MATCH: &str = "Match your desktop's accent color (when it provides one)";
    pub const NOTIFICATIONS_SUB: &str =
        "Show native desktop notifications for incoming messages & calls";
    pub const AUTOSTART_TITLE: &str = "Start at login";
    pub const AUTOSTART_SUB: &str = "Launch Zalỏ automatically when you log in";
}
use os_text::*;

fn page_title(page: SettingsPage) -> &'static str {
    match page {
        SettingsPage::Top => "Settings",
        SettingsPage::Appearance => "Appearance",
        SettingsPage::Privacy => "Privacy & security",
        SettingsPage::Notifications => "Notifications & calls",
        SettingsPage::Chats => "Chats",
        SettingsPage::Extras => "Extras",
        SettingsPage::Connection => "Connection",
        SettingsPage::Account => "Account",
        SettingsPage::Developer => "Developer",
    }
}

fn page_key(page: SettingsPage) -> &'static str {
    match page {
        SettingsPage::Top => "top",
        SettingsPage::Appearance => "appearance",
        SettingsPage::Privacy => "privacy",
        SettingsPage::Notifications => "notifications",
        SettingsPage::Chats => "chats",
        SettingsPage::Extras => "extras",
        SettingsPage::Connection => "connection",
        SettingsPage::Account => "account",
        SettingsPage::Developer => "developer",
    }
}

/// Width needed for the category rail and a usable detail pane.
pub(super) const SPLIT_WIDTH: f32 = 920.0;

const NAV_WIDTH: f32 = 308.0;
const WIDE_CONNECTION: f32 = 1280.0;

pub fn view_settings(
    app: &ZaloApp,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let split = app.window_width >= SPLIT_WIDTH;
    let page = match app.settings_page {
        SettingsPage::Top if split => SettingsPage::Appearance,
        page => page,
    };
    let motion = app.motion();

    let back = if split || page == SettingsPage::Top {
        Message::OpenSettings(false)
    } else {
        Message::SelectSettingsPage(SettingsPage::Top)
    };
    let mut title = row()
        .px(px(4.0))
        .child(icon_button("settings-back", ICON_BACK, p.on_surface, p, back, cx).motion(motion))
        .child(ty::headline_small(if split { "Settings" } else { page_title(page) })
            .text_color(p.on_surface));
    let mut action_row = row().h(px(60.0)).w_full().flex_none();
    if split {
        title = title.w(px(NAV_WIDTH)).flex_none();
        action_row = action_row.child(title)
            .child(ty::headline_small(page_title(page)).pl(px(17.0)).text_color(p.on_surface));
    } else {
        action_row = action_row.child(title);
    }
    action_row = action_row.child(spacer());
    if p.ultra_expressive {
        action_row = action_row.child(div().px(px(12.0)).child(four_x_badge(42.0, true)));
    }

    let body: AnyElement = match page {
        SettingsPage::Top => view_top_page(app, p, cx),
        SettingsPage::Appearance => view_appearance_page(app, p, window, cx),
        SettingsPage::Privacy => view_privacy_page(app, p, window, cx),
        SettingsPage::Notifications => view_notifications_page(app, p, cx),
        SettingsPage::Chats => view_chats_page(app, p, cx),
        SettingsPage::Extras => view_extras_page(app, p, window, cx),
        SettingsPage::Connection => view_connection_page(app, p, window, cx),
        SettingsPage::Account => view_account_page(app, p, cx),
        SettingsPage::Developer => view_developer_page(app, p, cx),
    };

    // Shared axis X: subpages come in from the end edge, the category list from the start edge.
    let dx = if page == SettingsPage::Top { -40.0 } else { 40.0 };
    let key = page_key(page);
    let page_content = div().w_full().px(px(16.0)).pt(px(8.0)).pb(px(32.0)).child(body);
    let animated = motion::enter(page_content, format!("settings-page-{key}"), Enter::Slide(dx), motion);

    let scroll = scroll_area(format!("settings-scroll-{key}"))
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .child(animated);

    let mut content = row().w_full().flex_1().min_h(px(0.0));
    if split {
        let nav = scroll_area("settings-categories").w(px(NAV_WIDTH)).h_full().flex_none()
            .px(px(12.0)).py(px(8.0)).child(view_top_page(app, p, cx));
        content = content.child(nav).child(div().w(px(1.0)).h_full().bg(p.outline_variant));
    }
    content = content.child(col().flex_1().min_w(px(0.0)).h_full().child(scroll));
    row().size_full().bg(p.background).justify_center()
        .child(col().size_full().max_w(px(if split { 1440.0 } else { 720.0 }))
            .child(action_row).child(content))
        .into_any_element()
}

// ============================================================================
// Building blocks
// ============================================================================

/// One row of a settings group.
enum Item {
    Toggle {
        key: &'static str,
        title: &'static str,
        sub: SharedString,
        on: bool,
        msg: Message,
    },
    Nav {
        key: &'static str,
        icon: &'static str,
        title: &'static str,
        sub: SharedString,
        page: SettingsPage,
    },
    Body(AnyElement),
}

fn toggle(
    key: &'static str,
    title: &'static str,
    sub: impl Into<SharedString>,
    on: bool,
    msg: impl Fn(bool) -> Message,
) -> Item {
    Item::Toggle { key, title, sub: sub.into(), on, msg: msg(!on) }
}

/// Turns items into one stacked group card (M3E 24/6 corners, 4px gaps).
fn group(items: Vec<Item>, app: &ZaloApp, p: &M3Palette, cx: &mut Context<ZaloApp>) -> AnyElement {
    let count = items.len();
    let motion = app.motion();
    let mut out: Vec<AnyElement> = Vec::with_capacity(count);
    for (idx, item) in items.into_iter().enumerate() {
        out.push(match item {
            Item::Toggle { key, title, sub, on, msg } => {
                group_row(format!("set-{key}"), idx, count, p, msg, cx)
                    .motion(motion)
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(px(2.0))
                            .child(ty::body_large(title).text_color(p.on_surface))
                            .child(ty::body_medium(sub).text_color(p.on_surface_variant)),
                    )
                    // The row itself toggles; the switch only mirrors the state.
                    .child(m3_switch(format!("set-{key}-sw"), on, p, motion, Message::Noop, cx))
                    .into_any_element()
            }
            Item::Nav { key, icon, title, sub, page } => {
                let selected = app.window_width >= SPLIT_WIDTH && (app.settings_page == page
                    || (app.settings_page == SettingsPage::Top && page == SettingsPage::Appearance));
                let mut nav = group_row(format!("set-nav-{key}"), idx, count, p, Message::SelectSettingsPage(page), cx);
                if selected {
                    nav = nav.surface(p.primary_container);
                }
                if app.window_width >= SPLIT_WIDTH {
                    let fg = if selected { p.on_primary_container } else { p.on_surface };
                    nav.motion(motion).min_h(px(48.0)).py(px(8.0))
                        .child(svg_icon(icon, 22.0, fg))
                        .child(ty::body_large(title).text_color(fg))
                        .into_any_element()
                } else {
                    nav
                        .motion(motion)
                        .child(svg_icon(icon, 24.0, p.on_surface_variant))
                        .child(
                            col()
                                .flex_1()
                                .min_w(px(0.0))
                                .gap(px(2.0))
                                .child(ty::body_large(title).text_color(p.on_surface))
                                .child(ty::body_medium(sub).text_color(p.on_surface_variant).truncate()),
                        )
                        .child(svg_icon(ICON_CHEVRON_RIGHT, 24.0, p.on_surface_variant))
                        .into_any_element()
                }
            }
            Item::Body(el) => el,
        });
    }
    settings_group(out, p).into_any_element()
}

/// Padded static content row.
fn body(py: f32) -> Div {
    col().w_full().px(px(16.0)).py(px(py)).gap(px(8.0))
}

fn header(title: &'static str, p: &M3Palette) -> AnyElement {
    section_header(title, p).px(px(4.0)).pt(px(4.0)).pb(px(0.0)).into_any_element()
}

fn page_col(children: Vec<AnyElement>) -> AnyElement {
    col().w_full().gap(px(8.0)).children(children).into_any_element()
}

/// Title + subtitle column that fills the row.
fn label(title: &'static str, sub: impl Into<SharedString>, p: &M3Palette) -> Div {
    col()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(2.0))
        .child(ty::body_large(title).text_color(p.on_surface))
        .child(ty::body_medium(sub).text_color(p.on_surface_variant))
}

/// A compact button for dense rows (32px tall), optionally with a leading icon.
#[allow(clippy::too_many_arguments)]
fn small_button(
    id: impl Into<ElementId>,
    icon: Option<&'static str>,
    text: impl Into<SharedString>,
    kind: ButtonKind,
    p: &M3Palette,
    app: &ZaloApp,
    msg: Message,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let (bg, fg, border) = match kind {
        ButtonKind::Filled => (Some(p.primary), p.on_primary, None),
        ButtonKind::Tonal => (Some(p.secondary_container), p.on_secondary_container, None),
        ButtonKind::Outlined => (None, p.primary, Some(p.outline)),
        ButtonKind::Text => (None, p.primary, None),
        ButtonKind::Danger => (Some(p.error), p.on_error, None),
    };
    let mut b = pressable(id, fg)
        .radius(16.0)
        .pressed_radius(10.0)
        .motion(app.motion())
        .h(px(32.0))
        .px(px(14.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .flex_none()
        .text_color(fg)
        .on_click_msg(msg, cx);
    if let Some(bg) = bg {
        b = b.surface(bg);
    }
    if let Some(border) = border {
        b = b.border_1().border_color(border);
    }
    if let Some(icon) = icon {
        b = b.child(svg_icon(icon, 16.0, fg));
    }
    b.child(ty::label_large(text).whitespace_nowrap()).into_any_element()
}

/// Pill-shaped text input (controlled by app state).
#[allow(clippy::too_many_arguments)]
fn field(
    app: &ZaloApp,
    key: &'static str,
    value: &str,
    placeholder: &'static str,
    masked: bool,
    on_change: impl Fn(String) -> Message + 'static,
    submit: Option<Message>,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> Div {
    let mut opts = InputOptions::placeholder(placeholder);
    if masked {
        opts = opts.masked();
    }
    let input: Entity<InputState> = app.text_input(key, value, opts, on_change, submit, window, cx);
    row()
        .min_h(px(40.0))
        .px(px(14.0))
        .rounded(px(10.0))
        .bg(p.surface_container_highest)
        .child(bare_input(&input))
}

// ============================================================================
// Top page
// ============================================================================

fn view_top_page(app: &ZaloApp, p: &M3Palette, cx: &mut Context<ZaloApp>) -> AnyElement {
    let ap = &app.settings.appearance;
    let mut out: Vec<AnyElement> = Vec::new();

    if app.status.is_logged_in() {
        let name = app.status.own_name.clone().unwrap_or_else(|| "Zalo account".to_string());
        let image = app.status.own_avatar.as_deref().and_then(|u| app.avatar_image(u));
        let key = app.status.own_id.clone().unwrap_or_else(|| "me".to_string());
        out.push(
            row()
                .w_full()
                .p(px(16.0))
                .gap(px(16.0))
                .rounded(px(18.0))
                .bg(p.surface_container_low)
                .child(widgets::avatar(&name, image, &key, false, 64.0, app.settings.hide_avatars, p))
                .child(
                    col()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(ty::title_large(name).text_color(p.on_surface).truncate())
                        .child(ty::body_medium("Logged in to Zalo").text_color(p.on_surface_variant)),
                )
                .into_any_element(),
        );
    }

    let mut parts = vec![ap.theme_mode.label().to_string()];
    parts.push(if ap.dynamic_color { SYSTEM_ACCENT_SHORT.to_string() } else { ap.accent.label().to_string() });
    if ap.amoled_black {
        parts.push("Pure black".to_string());
    }
    let nav = |key, icon, title, sub: &str, page| Item::Nav { key, icon, title, sub: sub.to_string().into(), page };
    let categories = vec![
        nav("appearance", ICON_PALETTE, "Appearance", &parts.join(" · "), SettingsPage::Appearance),
        nav(
            "privacy",
            ICON_LOCK,
            "Privacy & security",
            if app.settings.app_lock_enabled { "App lock on" } else { "App lock off" },
            SettingsPage::Privacy,
        ),
        nav(
            "notifications",
            ICON_UNMUTE,
            "Notifications & calls",
            if app.settings.notifications_enabled {
                "Desktop notifications, audio devices"
            } else {
                "Desktop notifications off"
            },
            SettingsPage::Notifications,
        ),
        nav(
            "chats",
            ICON_CHAT,
            "Chats",
            if app.settings.hide_official_accounts {
                "Official accounts hidden · Storage & cache"
            } else {
                "Official accounts shown · Storage & cache"
            },
            SettingsPage::Chats,
        ),
        nav("extras", ICON_EXTRAS, "Extras", "Optional features, all off at first", SettingsPage::Extras),
        nav("connection", ICON_CLOUD, "Connection", "This PC, remote server, relay to Android", SettingsPage::Connection),
        nav("account", ICON_PEOPLE, "Account", "Sync, restart, log out", SettingsPage::Account),
    ];
    out.push(group(categories, app, p, cx));
    out.push(group(
        vec![nav("developer", ICON_CODE, "Developer", "Logs and debugging", SettingsPage::Developer)],
        app,
        p,
        cx,
    ));
    col().w_full().gap(px(16.0)).children(out).into_any_element()
}

// ============================================================================
// 1. Appearance
// ============================================================================

/// The preview's three colors crossfade on the effects spring whenever they change. Returns the
/// colors to fade from and to, plus a generation counter that restarts the spring.
fn crossfade_colors(
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
    targets: [Color; 3],
) -> ([Color; 3], [Color; 3], u32) {
    let state = window.use_keyed_state("settings-preview-colors", cx, |_, _| (targets, targets, 0u32));
    let (prev, cur, gen) = *state.read(cx);
    if cur != targets {
        state.update(cx, |s, _| *s = (cur, targets, gen + 1));
        return (cur, targets, gen + 1);
    }
    (prev, cur, gen)
}

fn view_appearance_page(
    app: &ZaloApp,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let ap = &app.settings.appearance;
    let motion = app.motion();

    let (prev, cur, gen) = crossfade_colors(window, cx, [p.chat.chat_bg, p.chat.incoming, p.chat.outgoing]);
    let fade = |el: Div, which: usize, id: &str| -> AnyElement {
        let (a, b) = (prev[which], cur[which]);
        el.with_spring(
            SharedString::from(format!("{id}-{gen}")),
            SpringAnimation::new(motion.effects()).to(1.0_f32).from(0.0_f32),
            move |el, t: f32| el.bg(lerp_color(a, b, t)),
        )
        .into_any_element()
    };

    let badge: AnyElement = if ap.ultra_expressive {
        // Pops in on a spring.
        motion::enter(div().child(four_x_badge(48.0, true)), "settings-4x-badge", Enter::Rise(10.0), motion)
            .into_any_element()
    } else {
        ty::label_medium("M3 Expressive").text_color(p.primary).into_any_element()
    };
    let bubble = || div().px(px(13.0)).py(px(9.0)).rounded(px(18.0)).max_w_full();
    let in_bubble = fade(
        bubble().child(ty::body_medium("Hey! Loving the new native M3E theme ✨").text_color(p.chat.on_incoming)),
        1,
        "preview-in",
    );
    let out_bubble = fade(
        bubble().child(ty::body_medium("Zero WebView2, instant startup!").text_color(p.chat.on_outgoing)),
        2,
        "preview-out",
    );
    let card = fade(
        div()
            .w_full()
            .p(px(16.0))
            .rounded(px(18.0))
            .border_1()
            .border_color(p.outline_variant)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                row()
                    .w_full()
                    .child(ty::label_medium("Live chat preview").text_color(p.on_surface_variant))
                    .child(spacer())
                    .child(badge),
            )
            .child(row().w_full().child(in_bubble))
            .child(row().w_full().justify_end().child(out_bubble)),
        0,
        "preview-bg",
    );
    // Tapping the preview 5 times unlocks the "4x faster" Easter egg.
    let preview = pressable("settings-preview", p.on_surface)
        .radius(24.0)
        .motion(motion)
        .w_full()
        .on_click_msg(Message::TapAppearancePreview, cx)
        .child(card);

    // 7 accent swatches with a selection ring that springs in. Using a uniform 76px tile width
    // gives a balanced 4+3 grid on 420px narrow panes (no orphan single swatch) and 1 row when wide.
    let mut swatches = row().flex_wrap().gap(px(8.0)).w_full();
    for accent in ChatAccent::ALL {
        let color = accent_swatch_color(accent);
        let selected = !ap.dynamic_color && ap.accent == accent;
        let is_fallback = ap.dynamic_color && ap.accent == accent;
        let ring = if is_fallback { p.outline } else { p.on_surface };
        let check_fg = if accent == ChatAccent::Gold { hex(0x1A1206) } else { hex(0xFFFFFF) };
        let mut dot = div()
            .size(px(34.0))
            .rounded_full()
            .bg(color)
            .flex()
            .items_center()
            .justify_center();
        if is_fallback {
            dot = dot.border_2().border_color(ring);
        }
        let circle = motion::spring_value(
            dot,
            format!("swatch-ring-{}", accent.label()),
            if selected { 1.0 } else { 0.0 },
            motion.fast_spatial(),
            move |el, v: f32| {
                let v = v.clamp(0.0, 1.2);
                if v > 0.01 {
                    el.border(px(2.5 * v))
                        .border_color(ring)
                        .child(svg_icon(ICON_CHECK, 16.0, check_fg).opacity(v.min(1.0)))
                } else {
                    el
                }
            },
        );
        swatches = swatches.child(
            pressable(format!("swatch-{}", accent.label()), p.on_surface)
                .radius(14.0)
                .motion(motion)
                .w(px(76.0))
                .py(px(6.0))
                .px(px(4.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.0))
                .on_click_msg(Message::SetAccent(accent), cx)
                .child(circle)
                .child(ty::label_small(accent.label()).text_color(p.on_surface_variant)),
        );
    }

    let mode_bar = connected_button_group(
        "settings-theme-mode",
        vec![
            ("System".into(), ap.theme_mode == ThemeMode::System, Message::SetThemeMode(ThemeMode::System)),
            ("Light".into(), ap.theme_mode == ThemeMode::Light, Message::SetThemeMode(ThemeMode::Light)),
            ("Dark".into(), ap.theme_mode == ThemeMode::Dark, Message::SetThemeMode(ThemeMode::Dark)),
        ],
        p,
        motion,
        cx,
    );

    let sys_sub = match &app.system_accent_hex {
        Some(h) => format!("{SYSTEM_ACCENT_USE} ({h})"),
        None => SYSTEM_ACCENT_MATCH.to_string(),
    };

    let mut items = vec![
        Item::Body(
            body(14.0)
                .gap(px(10.0))
                .child(ty::body_large("Accent color").text_color(p.on_surface))
                .child(swatches)
                .into_any_element(),
        ),
        toggle("dynamic", SYSTEM_ACCENT_TITLE, sys_sub, ap.dynamic_color, Message::SetDynamicColor),
        Item::Body(
            body(14.0)
                .gap(px(10.0))
                .child(ty::body_large("Dark mode").text_color(p.on_surface))
                .child(mode_bar)
                .into_any_element(),
        ),
        toggle(
            "tinted",
            "Tinted chat background",
            "Subtle tint of your accent color behind messages",
            ap.tinted_background,
            Message::SetTintedBackground,
        ),
        toggle(
            "amoled",
            "Pure black (AMOLED)",
            "True #000000 surfaces in dark mode with elevated card ladder",
            ap.amoled_black,
            Message::SetAmoledBlack,
        ),
        toggle(
            "reduced",
            "Reduced motion",
            "Minimize animations and subtle waves",
            app.settings.reduced_motion,
            Message::SetReducedMotion,
        ),
    ];
    if ap.ultra_expressive {
        items.push(toggle(
            "4x",
            "4x faster mode",
            "Oversized SoftBurst M3 Expressive controls (Easter egg)",
            ap.ultra_expressive,
            Message::SetUltraExpressive,
        ));
    }

    col()
        .w_full()
        .gap(px(12.0))
        .child(preview)
        .child(group(items, app, p, cx))
        .into_any_element()
}

// ============================================================================
// 2. Privacy & security
// ============================================================================

fn view_privacy_page(
    app: &ZaloApp,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let s = &app.settings;
    let pin = field(
        app, "settings-pin", &app.pin_setup_input, "Set / update 4+ digit PIN…", true,
        Message::PinSetupInputChanged, Some(Message::SaveAppLockPin), p, window, cx,
    )
    .flex_1()
    .min_w(px(120.0));
    let mut pin_row = row()
        .w_full()
        .flex_wrap()
        .gap(px(8.0))
        .child(pin)
        .child(small_button("settings-pin-save", None, "Save PIN", ButtonKind::Filled, p, app, Message::SaveAppLockPin, cx));
    if s.app_lock_enabled {
        pin_row = pin_row.child(small_button("settings-lock-now", None, "Lock now", ButtonKind::Tonal, p, app, Message::LockNow, cx));
    }

    let slider = body(12.0)
        .child(
            row()
                .w_full()
                .child(ty::body_large("Auto-lock timeout").text_color(p.on_surface))
                .child(spacer())
                .child(ty::label_large(format!("{}s", s.app_lock_timeout_secs)).text_color(p.primary)),
        )
        .child(m3_slider(
            "settings-lock-timeout",
            s.app_lock_timeout_secs as f32,
            15.0..=600.0,
            p,
            |v| Message::SetAppLockTimeout(v as u64),
            cx,
        ));

    use crate::ui::HelloAvailability;
    let hello_sub = match app.hello_availability {
        Some(HelloAvailability::Available) => "Open Zalỏ with your face, fingerprint or Windows PIN",
        Some(HelloAvailability::NotSetUp) => {
            "Set up Windows Hello first: Windows Settings → Accounts → Sign-in options"
        }
        Some(HelloAvailability::Unsupported) => {
            "No Windows Hello sign-in: add one in Windows Settings → Accounts → Sign-in options"
        }
        None => "Checking Windows Hello…",
    };
    let mut lock_items = vec![toggle(
        "applock",
        "App lock",
        if cfg!(windows) {
            "Require a PIN or Windows Hello when opening or returning to Zalỏ"
        } else {
            "Require a PIN when opening or returning to Zalỏ"
        },
        s.app_lock_enabled,
        Message::ToggleAppLock,
    )];
    // Windows Hello only exists on Windows; elsewhere the lock is PIN-only.
    if cfg!(windows) {
        lock_items.push(toggle(
            "applock-hello",
            "Unlock with Windows Hello",
            hello_sub,
            s.app_lock_windows_hello,
            Message::SetAppLockWindowsHello,
        ));
    }
    lock_items.push(Item::Body(body(12.0).child(pin_row).into_any_element()));
    lock_items.push(Item::Body(slider.into_any_element()));
    let privacy_items = vec![
        toggle("prev", "Hide chat previews", "Mask message snippets in the conversation list", s.hide_previews, Message::SetHidePreviews),
        toggle("msgs", "Obscure messages", "Blur/mask message bubbles until you click to peek", s.hide_messages, Message::SetHideMessages),
        toggle("avatars", "Hide avatars", "Replace profile photos and initials with generic icons", s.hide_avatars, Message::SetHideAvatars),
        toggle("names", "Hide contact names", "Replace display names with generic labels", s.hide_names, Message::SetHideNames),
    ];
    let hidden_chats = match app.concealed {
        ConcealedChats::Known(_) => {
            "Chats you hide in the Zalo app stay out of sight here too. Type their PIN in the search to see them."
        }
        ConcealedChats::Unknown => "Asking Zalo which chats you hid…",
        ConcealedChats::Unavailable if s.server.on_device => {
            "Zalo didn't say which chats you hid, so they may show up in the list."
        }
        ConcealedChats::Unavailable => {
            "With a remote server, chats you hid in the Zalo app show up in the list."
        }
    };
    page_col(vec![
        header("App Lock", p),
        group(lock_items, app, p, cx),
        header("Screen Privacy", p),
        group(privacy_items, app, p, cx),
        header("Hidden chats", p),
        group(
            vec![Item::Body(
                body(14.0)
                    .child(ty::body_medium(hidden_chats).text_color(p.on_surface_variant))
                    .into_any_element(),
            )],
            app, p, cx,
        ),
    ])
}

// ============================================================================
// 3. Notifications & calls
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn device_row(
    key: &'static str,
    title: &'static str,
    sub: &'static str,
    devices: &[String],
    selected: &Option<String>,
    make: fn(Option<String>) -> Message,
    p: &M3Palette,
    cx: &Context<ZaloApp>,
) -> Item {
    Item::Body(
        body(13.0)
            .gap(px(10.0))
            .child(label(title, sub, p).flex_none().w_full())
            .child(div().w_full().child(device_select(
                key,
                "System default",
                devices,
                selected.as_deref(),
                make,
                p,
                cx,
            )))
            .into_any_element(),
    )
}

fn view_notifications_page(app: &ZaloApp, p: &M3Palette, cx: &mut Context<ZaloApp>) -> AnyElement {
    let s = &app.settings;
    let notif = vec![
        toggle(
            "notif",
            "Desktop notifications",
            NOTIFICATIONS_SUB,
            s.notifications_enabled,
            Message::SetNotificationsEnabled,
        ),
        toggle(
            "notif-sound",
            "Notification sound",
            "Play a subtle chime when new messages arrive",
            s.notification_sound,
            Message::SetNotificationSound,
        ),
        toggle(
            "notif-hide",
            "Hide notification preview",
            "Only show sender name without message text in toasts",
            s.hide_notification_previews,
            Message::SetHideNotifPreviews,
        ),
    ];
    let calls = vec![
        device_row(
            "settings-mic", "Microphone (Input)",
            "Audio input device used for 1:1 calls and voice messages",
            &app.input_devices, &s.input_device, Message::SelectInputDevice, p, cx,
        ),
        device_row(
            "settings-speaker", "Speaker (Output)",
            "Audio output device used for 1:1 call playback",
            &app.output_devices, &s.output_device, Message::SelectOutputDevice, p, cx,
        ),
        Item::Body(
            row()
                .w_full()
                .px(px(16.0))
                .py(px(10.0))
                .child(ty::body_medium("Refresh audio devices").text_color(p.on_surface_variant))
                .child(spacer())
                .child(small_button("settings-refresh-audio", None, "Refresh", ButtonKind::Tonal, p, app, Message::RefreshAudioDevices, cx))
                .into_any_element(),
        ),
    ];
    page_col(vec![
        header("Notifications", p),
        group(notif, app, p, cx),
        header("Calls & Audio Devices", p),
        group(calls, app, p, cx),
    ])
}

// ============================================================================
// 4. Chats
// ============================================================================

fn stat_row(title: &'static str, sub: String, value: String, emphasize: bool, p: &M3Palette) -> Item {
    let val = if emphasize {
        ty::title_small(value).font_weight(ty::SEMIBOLD).text_color(p.primary)
    } else {
        ty::body_medium(value).font_weight(ty::MEDIUM).text_color(p.on_surface_variant)
    };
    Item::Body(
        row()
            .w_full()
            .px(px(16.0))
            .py(px(12.0))
            .gap(px(16.0))
            .child(label(title, sub, p))
            .child(val.flex_none())
            .into_any_element(),
    )
}

fn view_chats_page(app: &ZaloApp, p: &M3Palette, cx: &mut Context<ZaloApp>) -> AnyElement {
    let top = vec![toggle(
        "official",
        "Hide official accounts",
        "Move Zalo Official Account conversations into the collapsible hidden section",
        app.settings.hide_official_accounts,
        Message::SetHideOfficialAccounts,
    )];
    let st = &app.storage_breakdown;
    let files = if st.media_cache_files == 1 {
        "1 file cached on disk".to_string()
    } else {
        format!("{} files cached on disk", st.media_cache_files)
    };
    let clear = Item::Body(
        row()
            .w_full()
            .px(px(16.0))
            .py(px(12.0))
            .gap(px(16.0))
            .child(label(
                "Clear media cache",
                "Remove cached photos, stickers, and decoded thumbnails from disk and memory",
                p,
            ))
            .child(small_button(
                "settings-clear-cache", Some(ICON_DELETE), "Clear", ButtonKind::Tonal, p, app,
                Message::ClearMediaCache, cx,
            ))
            .into_any_element(),
    );
    let storage = vec![
        stat_row("Cached messages", "Local conversation history & store".into(), format_bytes(st.messages_bytes as i64), false, p),
        stat_row("Media cache", files, format_bytes(st.media_cache_bytes as i64), false, p),
        stat_row("Logs & diagnostics", "Startup, socket, and call trace logs".into(), format_bytes(st.logs_bytes as i64), false, p),
        stat_row("Total app data", "All locally stored Zalỏ files".into(), format_bytes(st.total_bytes() as i64), true, p),
        clear,
    ];
    page_col(vec![
        group(top, app, p, cx),
        header("Storage & cache", p),
        group(storage, app, p, cx),
    ])
}

// ============================================================================
// 5. Extras
// ============================================================================

/// The heading of a list that has to wait while its switch is off.
fn waiting(title: &str, count: usize, on: bool) -> String {
    let paused = if on || count == 0 { "" } else { ", paused while this is off" };
    format!("{title} ({count}{paused})")
}

/// A list entry with a trailing outlined action; it rises in when it first appears.
fn list_line(
    id: String,
    text: String,
    action: &'static str,
    msg: Message,
    p: &M3Palette,
    app: &ZaloApp,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    motion::enter(
        row()
            .w_full()
            .gap(px(8.0))
            .child(ty::body_medium(text).text_color(p.on_surface).flex_1().min_w(px(0.0)))
            .child(small_button(format!("{id}-btn"), None, action, ButtonKind::Outlined, p, app, msg, cx)),
        id,
        Enter::Rise(8.0),
        app.motion(),
    )
    .into_any_element()
}

fn view_extras_page(
    app: &ZaloApp,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let s = &app.settings;
    let mut sections: Vec<AnyElement> = Vec::new();

    sections.push(header("Privacy (Core)", p));
    sections.push(group(
        vec![
            toggle("keep-recalled", "Keep recalled messages", "Preserve original content locally when someone recalls a message", app.core_prefs.keep_recalled, Message::SetKeepRecalled),
            toggle("read-receipts", "Send read receipts", "Let others know when you have seen their messages", app.core_prefs.read_receipts, Message::SetReadReceipts),
            toggle("send-typing", "Send typing indicators", "Show 'typing…' to others while you compose", app.core_prefs.send_typing, Message::SetSendTyping),
        ],
        app, p, cx,
    ));

    sections.push(header("Hide on screen", p));
    sections.push(group(
        vec![
            toggle("x-prev", "Hide chat previews", "Hide message previews in the left pane", s.hide_previews, Message::SetHidePreviews),
            toggle("x-msgs", "Obscure messages until clicked", "Keep message text hidden until you click to peek", s.hide_messages, Message::SetHideMessages),
        ],
        app, p, cx,
    ));

    sections.push(header("Messages", p));
    sections.push(group(
        vec![
            toggle("dbl-react", "Double-click to react", "Quickly send a ❤️ reaction on double-click", s.double_click_react, Message::SetDoubleClickReact),
            toggle("custom-react", "Custom reactions", "Allow typing any custom emoji/text in the reaction bar", s.custom_reactions, Message::SetCustomReactions),
            toggle("saved", "Saved messages", "Bookmark important messages into a personal Saved drawer", s.saved_messages_enabled, Message::SetSavedMessagesEnabled),
        ],
        app, p, cx,
    ));

    sections.push(header("Labels", p));
    sections.push(group(
        vec![toggle("labels", "Zalo Labels", "Show label filter chips in the thread list and tag chats in Chat Info", s.labels_enabled, Message::SetLabelsEnabled)],
        app, p, cx,
    ));

    // Quick replies editor.
    let shortcut = field(
        app, "settings-qr-shortcut", &app.new_quick_reply_shortcut, "shortcut", false,
        Message::QuickReplyShortcutChanged, None, p, window, cx,
    )
    .w(px(120.0))
    .flex_none();
    let template = field(
        app, "settings-qr-text", &app.new_quick_reply_text, "Template text…", false,
        Message::QuickReplyTextChanged, Some(Message::AddQuickReply), p, window, cx,
    )
    .flex_1()
    .min_w(px(120.0));
    let mut qr_list = col().w_full().gap(px(6.0));
    for tpl in &s.quick_replies {
        qr_list = qr_list.child(list_line(
            format!("qr-{}", tpl.id),
            format!("/{}  {}", tpl.shortcut, tpl.text),
            "Remove",
            Message::RemoveQuickReply(tpl.id.clone()),
            p, app, cx,
        ));
    }
    sections.push(header("Quick replies", p));
    sections.push(group(
        vec![
            toggle("qr", "Quick replies (/shortcut)", "Type / in a chat to insert one. {name}, {me}, {date} and {time} in it are filled in", s.quick_replies_enabled, Message::SetQuickRepliesEnabled),
            Item::Body(
                body(12.0)
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(shortcut)
                            .child(template)
                            .child(small_button("settings-qr-add", None, "Add", ButtonKind::Filled, p, app, Message::AddQuickReply, cx)),
                    )
                    .child(qr_list)
                    .into_any_element(),
            ),
        ],
        app, p, cx,
    ));

    // Notes & reminders.
    let reminders = app.reminders_in_sight();
    let active_reminders = waiting("Active reminders", reminders.len(), s.notes_reminders_enabled);
    let mut rem_list = col().w_full().gap(px(4.0));
    for r in reminders {
        rem_list = rem_list.child(list_line(
            format!("rem-{}", r.id),
            format!("{} · {} ({})", r.thread_name, r.text, format_when(r.remind_at, now_ms())),
            "Cancel",
            Message::RemoveReminder(r.id.clone()),
            p, app, cx,
        ));
    }
    sections.push(header("Notes & Reminders", p));
    sections.push(group(
        vec![
            toggle("notes", "Private notes & message reminders", "Store private per-chat notes and desktop reminders", s.notes_reminders_enabled, Message::SetNotesRemindersEnabled),
            Item::Body(
                body(10.0)
                    .child(ty::body_small(active_reminders).text_color(p.on_surface_variant))
                    .child(rem_list)
                    .into_any_element(),
            ),
        ],
        app, p, cx,
    ));

    // Translation.
    let endpoint = field(
        app, "settings-translate-endpoint", &s.translation_endpoint,
        "LibreTranslate endpoint (optional, default public API)…", false,
        Message::SetTranslationEndpoint, None, p, window, cx,
    );
    sections.push(header("Translation", p));
    sections.push(group(
        vec![
            toggle("translate", "Message translation", "Translate incoming messages inline from the message menu", s.translation_enabled, Message::SetTranslationEnabled),
            Item::Body(body(10.0).child(endpoint).into_any_element()),
        ],
        app, p, cx,
    ));

    // Alert keywords.
    let kw_input = field(
        app, "settings-alert-keyword", &app.new_alert_keyword, "Add keyword…", false,
        Message::AlertKeywordInputChanged, Some(Message::AddAlertKeyword), p, window, cx,
    )
    .flex_1()
    .min_w(px(120.0));
    let mut kws = row().w_full().flex_wrap().gap(px(6.0));
    for kw in &s.alert_keywords {
        kws = kws.child(
            div().child(motion::enter(
                div().child(
                    pill_chip(format!("kw-{kw}"), format!("{kw} ×"), true, p, Message::RemoveAlertKeyword(kw.clone()), cx)
                        .motion(app.motion()),
                ),
                format!("kw-enter-{kw}"),
                Enter::Rise(6.0),
                app.motion(),
            )),
        );
    }
    sections.push(header("Keyword Alerts", p));
    sections.push(group(
        vec![
            toggle("alerts", "Keyword alerts", "Always notify when you are mentioned or a message contains one of your keywords", s.alerts_enabled, Message::SetAlertsEnabled),
            Item::Body(
                body(10.0)
                    .child(
                        row()
                            .w_full()
                            .gap(px(6.0))
                            .child(kw_input)
                            .child(small_button("settings-kw-add", None, "Add", ButtonKind::Tonal, p, app, Message::AddAlertKeyword, cx)),
                    )
                    .child(kws)
                    .into_any_element(),
            ),
        ],
        app, p, cx,
    ));

    sections.push(header("Quiet Hours & Message Requests", p));
    sections.push(group(
        vec![
            toggle("quiet", "Quiet hours", "Silence non-VIP notifications between 22:00 and 07:00", s.quiet_hours_enabled, Message::SetQuietHoursEnabled),
            toggle("requests", "Message requests folder", "Separate messages from non-friends into a collapsible folder", s.message_requests_enabled, Message::SetMessageRequestsEnabled),
        ],
        app, p, cx,
    ));

    // Stickers & scheduled.
    let scheduled = app.scheduled_in_sight();
    let queue = waiting("Scheduled queue", scheduled.len(), s.scheduled_enabled);
    let mut sched = col().w_full().gap(px(4.0));
    for item in scheduled {
        sched = sched.child(list_line(
            format!("sched-{}", item.id),
            format!("{}: {} ({})", item.thread_name, item.text, item.status()),
            if item.failed { "Remove" } else { "Cancel" },
            Message::RemoveScheduledMessage(item.id.clone()),
            p, app, cx,
        ));
    }
    sections.push(header("Stickers & Scheduled Messages", p));
    sections.push(group(
        vec![
            toggle("stickers", "Sticker favorites & My Stickers", "Right-click a sticker to star it, and keep your own pictures as stickers", s.sticker_extras_enabled, Message::SetStickerExtrasEnabled),
            toggle("scheduled", "Scheduled messages", "Queue messages to be delivered automatically at a future time", s.scheduled_enabled, Message::SetScheduledEnabled),
            Item::Body(
                body(10.0)
                    .child(ty::body_small(queue).text_color(p.on_surface_variant))
                    .child(sched)
                    .into_any_element(),
            ),
        ],
        app, p, cx,
    ));

    // Calls, wallpaper, data saver.
    let mut wall = row().flex_none().gap(px(8.0)).child(small_button(
        "settings-wall-pick", None, "Pick image", ButtonKind::Tonal, p, app, Message::PickChatWallpaper(None), cx,
    ));
    if s.wallpaper_path.is_some() {
        wall = wall.child(small_button(
            "settings-wall-clear", None, "Clear", ButtonKind::Outlined, p, app, Message::ClearChatWallpaper(None), cx,
        ));
    }
    sections.push(header("Calls, Wallpaper & Data Saver", p));
    sections.push(group(
        vec![
            toggle("rec", "Call recording", "Record 1:1 call audio locally to WAV files", s.call_recording_enabled, Message::SetCallRecordingEnabled),
            toggle("beep", "Call recording consent beep", "Play periodic audio tone while recording calls", s.call_recording_beep, Message::SetCallRecordingBeep),
            Item::Body(
                row()
                    .w_full()
                    .px(px(16.0))
                    .py(px(12.0))
                    .gap(px(12.0))
                    .child(label(
                        "Global chat wallpaper",
                        s.wallpaper_path.clone().unwrap_or_else(|| "No global wallpaper selected".to_string()),
                        p,
                    ))
                    .child(wall)
                    .into_any_element(),
            ),
            toggle("datasaver", "Data saver", "Defer automatic media downloads until clicked", s.data_saver, Message::SetDataSaver),
        ],
        app, p, cx,
    ));

    // Encrypted backup.
    let pw = field(
        app, "settings-backup-password", &app.backup_password, "Backup password…", true,
        Message::BackupPasswordChanged, None, p, window, cx,
    );
    sections.push(header("Encrypted Backup & Restore", p));
    sections.push(group(
        vec![Item::Body(
            body(14.0)
                .gap(px(10.0))
                .child(
                    row()
                        .gap(px(8.0))
                        .child(svg_icon(ICON_SHIELD, 18.0, p.primary))
                        .child(ty::body_large("Encrypted .zalobak Backup & Restore").text_color(p.on_surface)),
                )
                .child(
                    ty::body_medium("AES-256-GCM + PBKDF2 archive containing your Zalo store, settings, and schedules.")
                        .text_color(p.on_surface_variant),
                )
                .child(pw)
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(10.0))
                        .child(small_button("settings-backup-export", None, "Export .zalobak", ButtonKind::Filled, p, app, Message::ExportBackup, cx))
                        .child(small_button("settings-backup-restore", None, "Restore .zalobak", ButtonKind::Outlined, p, app, Message::RestoreBackup, cx)),
                )
                .into_any_element(),
        )],
        app, p, cx,
    ));

    page_col(sections)
}

// ============================================================================
// 6. Connection & Android relay
// ============================================================================

fn view_connection_page(
    app: &ZaloApp,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    // What is being filled in, or else what is in use.
    let srv = app.server_form.as_ref().unwrap_or(&app.settings.server);
    let motion = app.motion();

    let mode = connected_button_group(
        "settings-core-mode",
        vec![
            ("This PC".into(), srv.on_device, Message::SetServerOnDevice(true)),
            ("Remote server".into(), !srv.on_device, Message::SetServerOnDevice(false)),
        ],
        p,
        motion,
        cx,
    );
    let mut conn: Vec<Item> = vec![Item::Body(
        body(14.0)
            .gap(px(10.0))
            .child(
                row()
                    .gap(px(8.0))
                    .child(svg_icon(if srv.on_device { ICON_COMPUTER } else { ICON_CLOUD }, 18.0, p.primary))
                    .child(ty::body_large("Connect through").text_color(p.on_surface)),
            )
            .child(mode)
            .into_any_element(),
    )];
    if !srv.on_device {
        let url = field(
            app, "settings-server-url", &srv.server_url, "Server URL (e.g. http://192.168.1.10:3000)", false,
            Message::SetRemoteServerUrl, None, p, window, cx,
        );
        let token = field(
            app, "settings-server-token", &srv.token, "Bearer token", true,
            Message::SetRemoteServerToken, None, p, window, cx,
        );
        conn.push(Item::Body(
            motion::enter(
                body(14.0)
                    .gap(px(10.0))
                    .child(url)
                    .child(token)
                    .child(row().w_full().child(spacer()).child(small_button(
                        "settings-server-apply", None, "Connect to server", ButtonKind::Filled, p, app,
                        Message::ApplyServerSettings, cx,
                    ))),
                "settings-remote-fields",
                Enter::Rise(10.0),
                motion,
            )
            .into_any_element(),
        ));
    }

    // Keep labels visible after the user fills the fields.
    let labeled = |title: &'static str, input: Div| {
        col().gap(px(5.0))
            .child(ty::label_medium(title).text_color(p.on_surface_variant))
            .child(input.w_full())
    };
    // Android relay.
    let relay = app.relay_status.as_ref();
    let relay_enabled = relay.is_some_and(|r| r.enabled);
    let relay_running = relay.is_some_and(|r| r.running);
    let clients = relay.map(|r| r.connected_clients).unwrap_or(0);

    let host = field(
        app, "settings-relay-host", &app.relay_host_input, "0.0.0.0", false,
        Message::RelayHostChanged, None, p, window, cx,
    );
    let port = field(
        app, "settings-relay-port", &app.relay_port_input, "3000", false,
        Message::RelayPortChanged, None, p, window, cx,
    );
    let custom = field(
        app, "settings-relay-url", &app.relay_custom_url_input, "https://example.com", false,
        Message::RelayCustomUrlChanged, None, p, window, cx,
    );

    let mut rb = body(14.0)
        .gap(px(12.0))
        .child(
            pressable("settings-relay-toggle", p.on_surface)
                .radius(10.0)
                .py(px(6.0))
                .px(px(6.0))
                .motion(motion)
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .on_click_msg(Message::ToggleRelay(!relay_enabled), cx)
                .child(svg_icon(ICON_QR_CODE, 20.0, p.primary))
                .child(
                    col()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(ty::title_small("Relay to Android").text_color(p.on_surface))
                        .child(
                            ty::body_small(if relay_running {
                                format!("Running · {clients} Android client(s) connected")
                            } else {
                                "Share this session with your Android app over LAN or Tailscale".to_string()
                            })
                            .text_color(if relay_running { p.primary } else { p.on_surface_variant }),
                        ),
                )
                .child(m3_switch("settings-relay-sw", relay_enabled, p, motion, Message::Noop, cx)),
        )
        .child(row().w_full().gap(px(12.0))
            .child(labeled("Bind address", host).flex_1().min_w(px(0.0)))
            .child(labeled("Port", port).w(px(104.0)).flex_none()))
        .child(labeled("Public URL (optional)", custom).w_full())
        .child(row().w_full().justify_end().child(small_button(
            "settings-relay-apply", None, "Apply changes", ButtonKind::Tonal, p, app,
            Message::ApplyRelayConfig { regenerate_token: false }, cx,
        )));

    if let Some(r) = relay {
        if let Some(err) = &r.error {
            rb = rb.child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(12.0))
                    .bg(p.error_container)
                    .child(ty::body_small(err.clone()).text_color(p.on_error_container)),
            );
        }
        if r.enabled && !r.urls.is_empty() {
            let mut chips = row().w_full().flex_wrap().gap(px(6.0));
            for (i, u) in r.urls.iter().enumerate() {
                chips = chips.child(
                    pill_chip(
                        format!("relay-url-{i}"),
                        format!("{}: {}", u.label, u.url),
                        u.url == r.selected_url,
                        p,
                        Message::SelectRelayUrl(u.url.clone()),
                        cx,
                    )
                    .motion(motion),
                );
            }
            rb = rb.child(chips);
        }
        if r.enabled && !r.qr_svg.is_empty() {
            // The relay hands over the QR as an SVG of the pairing URL; it is rasterized crisply.
            let qr = div()
                .p(px(12.0))
                .rounded(px(20.0))
                .bg(hex(0xFFFFFF))
                .flex_none()
                .child(svg_raw(r.qr_svg.clone(), 196.0, 196.0));
            let info = col()
                .flex_1()
                .min_w(px(200.0))
                .gap(px(8.0))
                .child(ty::body_medium("Scan with Zalỏ Android → Settings → Connection").text_color(p.on_surface))
                .child(ty::body_small(format!("Endpoint: {}", r.selected_url)).text_color(p.primary))
                .child(ty::label_small(format!("Token: {}", r.token)).text_color(p.on_surface_variant))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(small_button(
                            "settings-copy-uri", Some(ICON_COPY), "Copy pairing URI", ButtonKind::Tonal, p, app,
                            Message::CopyText(r.pairing_uri.clone()), cx,
                        ))
                        .child(small_button("settings-copy-token", None, "Copy token", ButtonKind::Outlined, p, app, Message::CopyText(r.token.clone()), cx))
                        .child(small_button(
                            "settings-regen-token", None, "Regenerate token", ButtonKind::Outlined, p, app,
                            Message::ApplyRelayConfig { regenerate_token: true }, cx,
                        )),
                );
            rb = rb.child(motion::enter(
                row().w_full().flex_wrap().gap(px(16.0)).child(qr).child(info),
                "settings-relay-qr",
                Enter::Rise(12.0),
                motion,
            ));
        }
    }

    let paused = app.status.is_paused();
    let desktop = vec![
        toggle(
            "eco",
            "Keep running when closed",
            "Hide Zalỏ in the system tray and keep receiving messages",
            app.settings.eco_tray_mode,
            Message::SetEcoTrayMode,
        ),
        toggle(
            "autostart",
            AUTOSTART_TITLE,
            AUTOSTART_SUB,
            app.settings.autostart,
            Message::SetAutostart,
        ),
        toggle(
            "start-minimized",
            "Start minimized to tray",
            "Start Zalỏ in the background without opening a window",
            app.settings.start_minimized,
            Message::SetStartMinimized,
        ),
        Item::Body(
            row()
                .w_full()
                .px(px(16.0))
                .py(px(12.0))
                .gap(px(12.0))
                .child(label(
                    "Live updates",
                    if paused { "Paused — messages and calls are on hold" } else { "Active — receiving messages and calls" },
                    p,
                ))
                .child(small_button(
                    "settings-listener",
                    None,
                    if paused { "Resume" } else { "Pause" },
                    if paused { ButtonKind::Filled } else { ButtonKind::Tonal },
                    p,
                    app,
                    if paused { Message::ResumeListener } else { Message::PauseListener },
                    cx,
                ))
                .into_any_element(),
        ),
    ];

    let network = col().w_full().gap(px(8.0))
        .child(header("Server", p))
        .child(group(conn, app, p, cx))
        .child(header("Android relay", p))
        .child(group(vec![Item::Body(rb.into_any_element())], app, p, cx));
    let desktop = col().w_full().gap(px(8.0))
        .child(header("Desktop integration", p))
        .child(group(desktop, app, p, cx));
    if app.window_width >= WIDE_CONNECTION {
        row().w_full().items_start().gap(px(20.0))
            .child(network.flex_1().min_w(px(0.0)))
            .child(desktop.flex_1().min_w(px(0.0)))
            .into_any_element()
    } else {
        col().w_full().gap(px(12.0)).child(network).child(desktop).into_any_element()
    }
}

// ============================================================================
// 7. Account
// ============================================================================

fn action_row(
    title: &'static str,
    sub: &'static str,
    title_color: Color,
    button: AnyElement,
    p: &M3Palette,
) -> Item {
    Item::Body(
        row()
            .w_full()
            .px(px(16.0))
            .py(px(12.0))
            .gap(px(12.0))
            .child(
                col()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(px(2.0))
                    .child(ty::body_large(title).text_color(title_color))
                    .child(ty::body_medium(sub).text_color(p.on_surface_variant)),
            )
            .child(button)
            .into_any_element(),
    )
}

fn view_account_page(app: &ZaloApp, p: &M3Palette, cx: &mut Context<ZaloApp>) -> AnyElement {
    use crate::backend::updater::{is_portable_install, InstallMethod, UpdateState, CURRENT_VERSION};

    let name = app.status.own_name.clone().unwrap_or_else(|| "Not signed in".to_string());
    let id = app.status.own_id.clone().unwrap_or_else(|| "—".to_string());
    let log_out = Message::ask(
        "Log out?",
        "You'll need to scan a QR code with the Zalo app to log in again.",
        "Log out",
        Message::Logout,
    );
    let items = vec![
        Item::Body(
            body(14.0)
                .gap(px(3.0))
                .child(ty::title_medium(name).text_color(p.on_surface))
                .child(ty::body_medium(format!("Account ID: {id} · State: {}", app.status.state)).text_color(p.on_surface_variant))
                .into_any_element(),
        ),
        action_row(
            "Sync messages from phone",
            "Pull historical conversations from the Zalo mobile app",
            p.on_surface,
            small_button("settings-sync", Some(ICON_SYNC), "Sync", ButtonKind::Tonal, p, app, Message::OpenHistorySyncModal, cx),
            p,
        ),
        action_row(
            "Restart embedded core",
            "Cleanly restart the local Rust Zalo engine",
            p.on_surface,
            small_button("settings-restart", None, "Restart core", ButtonKind::Outlined, p, app, Message::RestartCore, cx),
            p,
        ),
        action_row(
            "Log out",
            "Clear session credentials and return to QR login",
            p.error,
            small_button("settings-logout", None, "Log out", ButtonKind::Danger, p, app, log_out, cx),
            p,
        ),
    ];

    let mode_tag = if cfg!(target_os = "linux") { "Linux" } else if is_portable_install() { "Portable" } else { "Installer" };
    let (status_line, notes_opt, update_actions) = match &app.update_state {
        UpdateState::Idle => (
            if app.settings.auto_update {
                format!("Zalỏ v{CURRENT_VERSION} ({mode_tag}) · Checks for updates automatically")
            } else {
                format!("Zalỏ v{CURRENT_VERSION} ({mode_tag}) · Checks stable GitHub releases")
            },
            None,
            row().gap(px(8.0)).child(small_button(
                "settings-update-check",
                Some(ICON_SYNC),
                "Check for updates",
                ButtonKind::Tonal,
                p,
                app,
                Message::CheckForUpdates,
                cx,
            )),
        ),
        UpdateState::Checking => (
            format!("Zalỏ v{CURRENT_VERSION} ({mode_tag}) · Checking GitHub Releases…"),
            None,
            row().gap(px(8.0)).child(
                small_button(
                    "settings-update-checking",
                    Some(ICON_SYNC),
                    "Checking…",
                    ButtonKind::Outlined,
                    p,
                    app,
                    Message::Noop,
                    cx,
                ),
            ),
        ),
        UpdateState::UpToDate { latest_version } => (
            format!("Up to date — Zalỏ v{CURRENT_VERSION} (latest v{latest_version})"),
            None,
            row().gap(px(8.0)).child(small_button(
                "settings-update-recheck",
                Some(ICON_SYNC),
                "Check again",
                ButtonKind::Outlined,
                p,
                app,
                Message::CheckForUpdates,
                cx,
            )),
        ),
        UpdateState::Available(info) => {
            let sha_note = if info.expected_sha256.is_some() {
                "SHA-256 available"
            } else {
                "GitHub Releases"
            };
            let mut btns = row().flex_wrap().gap(px(8.0));
            if info.download_url.is_some() {
                btns = btns.child(small_button(
                    "settings-update-download",
                    Some(ICON_DOWNLOAD),
                    "Download",
                    ButtonKind::Filled,
                    p,
                    app,
                    Message::DownloadUpdate,
                    cx,
                ));
            }
            btns = btns.child(small_button(
                "settings-update-notes",
                None,
                "Release page",
                ButtonKind::Outlined,
                p,
                app,
                Message::OpenExternalUrl(info.html_url.clone()),
                cx,
            ));
            (
                format!("Update available: v{} ({sha_note})", info.version),
                (!info.notes.trim().is_empty()).then(|| info.notes.clone()),
                btns,
            )
        }
        UpdateState::Downloading { version } => (
            format!("Downloading v{version}…"),
            None,
            row().gap(px(8.0)).child(small_button(
                "settings-update-dl-busy",
                Some(ICON_DOWNLOAD),
                "Downloading…",
                ButtonKind::Outlined,
                p,
                app,
                Message::Noop,
                cx,
            )),
        ),
        UpdateState::ReadyToInstall { version, update } => {
            let (line, label) = match &update.method {
                InstallMethod::Manual { reason } => {
                    let label = if cfg!(windows) && !update.is_portable {
                        "Run installer"
                    } else {
                        "Open folder"
                    };
                    (format!("v{version} downloaded · {reason}"), label)
                }
                _ => (
                    format!("v{version} is ready (SHA-256 verified) · Restart Zalỏ to finish"),
                    "Restart to update",
                ),
            };
            (
                line,
                None,
                row().gap(px(8.0)).child(small_button(
                    "settings-update-launch",
                    Some(ICON_UPGRADE),
                    label,
                    ButtonKind::Filled,
                    p,
                    app,
                    Message::LaunchUpdate,
                    cx,
                )),
            )
        }
        UpdateState::Installing { version } => (
            format!("Installing v{version}…"),
            None,
            row().gap(px(8.0)).child(small_button(
                "settings-update-installing",
                Some(ICON_UPGRADE),
                "Installing…",
                ButtonKind::Outlined,
                p,
                app,
                Message::Noop,
                cx,
            )),
        ),
        UpdateState::Error(err) => (
            err.clone(),
            None,
            row().gap(px(8.0)).child(small_button(
                "settings-update-retry",
                Some(ICON_SYNC),
                "Retry",
                ButtonKind::Tonal,
                p,
                app,
                Message::CheckForUpdates,
                cx,
            )),
        ),
    };

    let mut update_card = body(14.0)
        .gap(px(8.0))
        .child(
            row()
                .w_full()
                .gap(px(12.0))
                .child(
                    col()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(ty::body_large("App updates").text_color(p.on_surface))
                        .child(ty::body_medium(status_line).text_color(p.on_surface_variant)),
                )
                .child(update_actions),
        );
    if let Some(notes) = notes_opt {
        update_card = update_card.child(
            div()
                .w_full()
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(12.0))
                .bg(p.surface_container_highest)
                .child(ty::body_small(notes).text_color(p.on_surface_variant)),
        );
    }

    page_col(vec![
        header("Account", p),
        group(items, app, p, cx),
        header("Updates", p),
        group(
            vec![
                Item::Body(update_card.into_any_element()),
                toggle(
                    "auto-update",
                    "Download updates automatically",
                    "Check GitHub in the background and get new versions ready to install",
                    app.settings.auto_update,
                    Message::SetAutoUpdate,
                ),
            ],
            app,
            p,
            cx,
        ),
    ])
}

// ============================================================================
// 8. Developer
// ============================================================================

fn view_developer_page(app: &ZaloApp, p: &M3Palette, cx: &mut Context<ZaloApp>) -> AnyElement {
    let modes = connected_button_group(
        "settings-replay-mode",
        ["null", "newest", "page"]
            .into_iter()
            .map(|m| (m.into(), app.replay_mode == m, Message::SetReplayMode(m.to_string())))
            .collect(),
        p,
        app.motion(),
        cx,
    );
    let log = |id: &'static str, text: &'static str, which: &str| {
        small_button(id, None, text, ButtonKind::Tonal, p, app, Message::FetchDebugLog(which.to_string()), cx)
    };
    let clear_kind = if app.debug_log_title.contains("Call") {
        Some("call")
    } else if app.debug_log_title.contains("Replay") {
        Some("replay")
    } else if app.debug_log_title.contains("Socket") {
        Some("socket")
    } else {
        None
    };
    let mut logs = row()
        .w_full()
        .flex_wrap()
        .gap(px(6.0))
        .child(log("settings-log-call", "Call log", "call"))
        .child(log("settings-log-replay", "Replay log", "replay"))
        .child(log("settings-log-socket", "Socket log", "socket"))
        .child(log("settings-log-startup", "Startup log", "startup"))
        .child(small_button(
            "settings-log-copy", None, "Copy", ButtonKind::Outlined, p, app,
            Message::CopyText(app.debug_log_text.clone()), cx,
        ));
    if let Some(kind) = clear_kind {
        logs = logs.child(small_button(
            "settings-log-clear", None, "Clear", ButtonKind::Outlined, p, app,
            Message::ClearDebugLog(kind.to_string()), cx,
        ));
    }
    let items = vec![
        toggle(
            "perf",
            "Performance overlay",
            "Show frame counter and cache stats pill",
            app.settings.perf_overlay,
            Message::SetPerfOverlay,
        ),
        Item::Body(
            body(12.0)
                .child(ty::body_large("Replay mode").text_color(p.on_surface))
                .child(modes)
                .into_any_element(),
        ),
        Item::Body(body(12.0).child(logs).into_any_element()),
    ];

    let mut out = vec![header("Developer & Diagnostics", p), group(items, app, p, cx)];
    if !app.debug_log_text.is_empty() || !app.debug_log_title.is_empty() {
        let text = if app.debug_log_text.is_empty() { "(empty)".to_string() } else { app.debug_log_text.clone() };
        out.push(
            motion::enter(
                col()
                    .w_full()
                    .p(px(14.0))
                    .gap(px(6.0))
                    .rounded(px(18.0))
                    .bg(p.surface_container_low)
                    .child(ty::title_small(app.debug_log_title.clone()).text_color(p.primary))
                    .child(
                        scroll_area("settings-debug-log")
                            .h(px(240.0))
                            .w_full()
                            .child(ty::label_small(text).text_color(p.on_surface_variant)),
                    ),
                "settings-debug-card",
                Enter::Rise(10.0),
                app.motion(),
            )
            .into_any_element(),
        );
    }
    page_col(out)
}
