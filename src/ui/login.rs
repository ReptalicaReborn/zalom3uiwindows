//! Material 3 Expressive Login Screen with `Cookie9Sided` hero, crisp `260px` white QR card,
//! live "Scanned by ..." status, expandable "How to log in" guide, and logged-out banners.

use base64::Engine as _;
use iced::widget::{
    button, column, container, horizontal_space, image, row, scrollable, stack, Column,
};
use iced::{Alignment, Element, Length, Padding};

use crate::ui::icons::{
    cookie_9_sided_svg, svg_icon, svg_raw, ICON_HELP, ICON_QR_CODE, ICON_SETTINGS,
};
use crate::ui::theme::{
    card_style, hex, m3_scrollable_style, menu_item_button_style, outlined_button_style,
    pill_button_style, M3Palette,
};
use crate::ui::typography as ty;
use crate::ui::widgets::{cached_image, icon_btn, m3_loading_spinner};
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

/// A full-width, 54px pill action at the bottom of the login screen (`Button` / `OutlinedButton`).
fn big_action<'a>(label: &'a str, filled: bool, msg: Message, p: M3Palette) -> Element<'a, Message> {
    let fg = if filled { p.on_primary } else { p.primary };
    button(
        container(ty::label_large(label).font(ty::SEMIBOLD).color(fg))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fixed(54.0))
    .padding(0)
    .on_press(msg)
    .style(if filled {
        Box::new(pill_button_style(p)) as Box<dyn Fn(&iced::Theme, button::Status) -> button::Style>
    } else {
        Box::new(outlined_button_style(p))
    })
    .into()
}

/// Login, laid out like Android's `LoginScreen`: help and settings in the top bar, a centered hero (or QR),
/// headline and explanation, and full-width actions at the bottom.
pub fn view_login<'a>(app: &'a ZaloApp, palette: M3Palette) -> Element<'a, Message> {
    let status = &app.status;
    let p = palette;
    let centered_text = iced::alignment::Horizontal::Center;

    let top_bar = row![
        horizontal_space(),
        icon_btn(ICON_HELP, p.on_surface_variant, Message::ToggleLoginHelp, p),
        icon_btn(ICON_SETTINGS, p.on_surface_variant, Message::OpenSettings(true), p),
    ]
    .spacing(4)
    .align_y(Alignment::Center)
    .height(Length::Fixed(64.0))
    .padding([0, 4])
    .width(Length::Fill);

    let qr_bytes = status.qr_image.as_deref().and_then(decode_qr_data_url);
    let reconnecting = status.connecting_with_saved_session();
    let starting = status.state.is_empty() || status.state == "starting" || status.state == "logging_in";

    let mut center = column![].align_x(Alignment::Center).width(Length::Fill);
    if let Some(bytes) = qr_bytes {
        let scanned = status.scanned_by.as_deref().filter(|s| !s.is_empty());
        center = center
            .push(container(horizontal_space()).height(Length::Fixed(8.0)))
            .push(ty::headline_medium("Scan to log in").font(ty::ROBOTO).color(p.on_surface))
            .push(container(horizontal_space()).height(Length::Fixed(8.0)))
            .push(
                ty::body_large(match scanned {
                    Some(who) => format!("Scanned by {who}. Tap “Log in” on the phone to finish."),
                    None => "Scan this code live with the QR scanner in the Zalo app (the QR icon next to \
                             search). Zalo doesn't accept a saved picture of it."
                        .to_string(),
                })
                .color(p.on_surface_variant)
                .align_x(centered_text),
            )
            .push(container(horizontal_space()).height(Length::Fixed(24.0)))
            .push(
                container(
                    image::Image::new(cached_image(&bytes))
                        .width(Length::Fixed(228.0))
                        .height(Length::Fixed(228.0))
                        .content_fit(iced::ContentFit::Contain)
                        .filter_method(image::FilterMethod::Nearest),
                )
                .width(Length::Fixed(260.0))
                .height(Length::Fixed(260.0))
                .padding(16)
                .style(|_| card_style(hex(0xFFFFFF), 28.0)),
            );
    } else if reconnecting || starting {
        center = center
            .push(container(horizontal_space()).height(Length::Fixed(96.0)))
            .push(m3_loading_spinner(app.anim_phase, p))
            .push(container(horizontal_space()).height(Length::Fixed(24.0)))
            .push(
                ty::title_large(if reconnecting {
                    "Reconnecting your saved session…"
                } else if status.state == "logging_in" {
                    "Logging in…"
                } else {
                    "Starting Zalỏ…"
                })
                .color(p.on_surface)
                .align_x(centered_text),
            );
    } else {
        let hero = stack![
            svg_raw(cookie_9_sided_svg(p.primary_container), 132.0, 132.0),
            container(svg_icon(ICON_QR_CODE, 64.0, p.on_primary_container))
                .width(Length::Fixed(132.0))
                .height(Length::Fixed(132.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        ]
        .width(Length::Fixed(132.0))
        .height(Length::Fixed(132.0));
        center = center
            .push(container(horizontal_space()).height(Length::Fixed(48.0)))
            .push(hero)
            .push(container(horizontal_space()).height(Length::Fixed(32.0)))
            .push(
                ty::headline_medium("Chat with Zalo, your way")
                    .font(ty::ROBOTO)
                    .color(p.on_surface)
                    .align_x(centered_text),
            )
            .push(container(horizontal_space()).height(Length::Fixed(12.0)))
            .push(
                ty::body_large(
                    "Log in like Zalo on a computer: get a QR code here and confirm it in the Zalo app.",
                )
                .color(p.on_surface_variant)
                .align_x(centered_text),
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
            .push(container(horizontal_space()).height(Length::Fixed(20.0)))
            .push(ty::body_large(note).color(p.error).align_x(centered_text));
    } else if let Some(err) = status
        .error
        .as_deref()
        .or(app.core_error.as_deref())
        .filter(|e| !e.is_empty())
    {
        center = center
            .push(container(horizontal_space()).height(Length::Fixed(20.0)))
            .push(
                container(ty::body_medium(err).color(p.on_error_container))
                    .padding(16)
                    .width(Length::Fill)
                    .style(move |_| card_style(p.error_container, 24.0)),
            );
    }

    if app.login_help_expanded {
        let step = |n: &'static str, s: &'static str| {
            row![
                ty::body_medium(n).font(ty::SEMIBOLD).color(p.primary),
                ty::body_medium(s).color(p.on_surface_variant),
            ]
            .spacing(8)
        };
        center = center
            .push(container(horizontal_space()).height(Length::Fixed(20.0)))
            .push(
                container(
                    column![
                        ty::title_medium("How to log in").color(p.on_surface),
                        container(horizontal_space()).height(Length::Fixed(8.0)),
                        step("1.", "Open Zalo on your phone."),
                        step("2.", "Tap the QR scanner icon next to the search bar."),
                        step("3.", "Point the camera at the code here and tap Log in."),
                        step("·", "Already run a zalom3ui server? Use Settings → Connection."),
                        row![
                            horizontal_space(),
                            button(ty::label_large("Got it").color(p.primary))
                                .padding([10, 12])
                                .on_press(Message::ToggleLoginHelp)
                                .style(menu_item_button_style(p, 999.0)),
                        ],
                    ]
                    .spacing(4),
                )
                .padding(18)
                .width(Length::Fill)
                .style(move |_| card_style(p.surface_container_low, 24.0)),
            );
    }

    // Bottom actions, full width.
    let actions: Vec<Element<'a, Message>> = if status.qr_image.is_some() {
        vec![
            big_action("Get a new QR code", true, Message::StartQrLogin, p),
            big_action("Retry now", false, Message::RetryConnection, p),
        ]
    } else if reconnecting {
        vec![
            big_action("Retry now", true, Message::RetryConnection, p),
            big_action("Use a QR code instead", false, Message::StartQrLogin, p),
        ]
    } else if starting {
        vec![
            big_action("Get QR code", true, Message::StartQrLogin, p),
            big_action("Retry now", false, Message::RetryConnection, p),
        ]
    } else {
        vec![
            big_action("Get QR code", true, Message::StartQrLogin, p),
            button(
                container(ty::label_large("How does this work?").color(p.primary))
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([12, 12])
            .on_press(Message::ToggleLoginHelp)
            .style(menu_item_button_style(p, 999.0))
            .into(),
        ]
    };

    let body = column![
        scrollable(
            container(container(center).max_width(480))
                .width(Length::Fill)
                .padding([0, 24])
                .align_x(Alignment::Center),
        )
        .height(Length::Fill)
        .style(m3_scrollable_style(p)),
        container(
            container(Column::with_children(actions).spacing(10).width(Length::Fill)).max_width(480),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .padding(Padding {
            top: 8.0,
            right: 24.0,
            bottom: 16.0,
            left: 24.0,
        }),
    ];

    container(column![top_bar, body].width(Length::Fill).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| card_style(p.background, 0.0))
        .into()
}
