//! Material 3 Expressive Login Screen with `Cookie9Sided` hero, crisp `260px` white QR card,
//! live "Scanned by ..." status, expandable "How to log in" guide, and logged-out banners.

use base64::Engine as _;
use iced::widget::{button, column, container, horizontal_space, image, row, scrollable, stack, text};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::ui::icons::{cookie_9_sided_svg, svg_icon, svg_raw, ICON_CHAT, ICON_QR_CODE, ICON_SETTINGS};
use crate::ui::theme::{
    bordered_card_style, card_style, hex, icon_button_style, m3_scrollable_style,
    outlined_button_style, pill_button_style, tonal_button_style, M3Palette,
};
use crate::ui::widgets::m3_loading_spinner;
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

pub fn view_login<'a>(app: &'a ZaloApp, palette: M3Palette) -> Element<'a, Message> {
    let status = &app.status;
    let p = palette;

    // Top bar with Settings button
    let top_bar = row![
        horizontal_space(),
        button(
            row![
                svg_icon(ICON_SETTINGS, 18.0, p.on_surface_variant),
                text("Settings").size(13).color(p.on_surface_variant),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
        )
        .padding([8, 14])
        .on_press(Message::OpenSettings(true))
        .style(icon_button_style(p, Some(p.surface_container_low)))
    ]
    .padding(Padding::from([16, 20]))
    .width(Length::Fill);

    // Cookie9Sided hero badge
    let hero_badge = stack![
        svg_raw(cookie_9_sided_svg(p.primary_container), 84.0, 84.0),
        container(svg_icon(ICON_CHAT, 36.0, p.on_primary_container))
            .width(Length::Fixed(84.0))
            .height(Length::Fixed(84.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    ]
    .width(Length::Fixed(84.0))
    .height(Length::Fixed(84.0));

    let mut center_col = column![
        hero_badge,
        text("Zalỏ").size(30).color(p.on_surface),
        text("Chat with Zalo, your way")
            .size(16)
            .color(p.on_surface_variant),
    ]
    .spacing(8)
    .align_x(Alignment::Center)
    .max_width(460);

    // Logged-out reason banner (`elsewhere` / `expired`)
    if let Some(reason) = status.logged_out_reason.as_deref() {
        let msg = match reason {
            "elsewhere" => "You were signed out because Zalo Web was opened on another device.",
            "expired" => "Your saved session expired. Scan a fresh QR code to reconnect.",
            other => other,
        };
        center_col = center_col.push(
            container(text(msg).size(13).color(p.on_error_container))
                .padding([12, 16])
                .width(Length::Fill)
                .style(move |_| card_style(p.error_container, 18.0)),
        );
    }

    // Error banner
    if let Some(err) = status.error.as_deref().or(app.core_error.as_deref()) {
        if !err.is_empty() {
            center_col = center_col.push(
                container(text(err).size(13).color(p.on_error_container))
                    .padding([10, 14])
                    .width(Length::Fill)
                    .style(move |_| card_style(p.error_container, 16.0)),
            );
        }
    }

    // QR Card or Connecting/Idle state
    if status.connecting_with_saved_session() {
        center_col = center_col.push(
            container(
                column![
                    m3_loading_spinner(app.anim_phase, p),
                    text("Reconnecting your saved session…")
                        .size(14)
                        .color(p.on_surface_variant),
                    button(text("Retry now").size(13))
                        .padding([9, 18])
                        .on_press(Message::RetryConnection)
                        .style(tonal_button_style(p, true)),
                ]
                .spacing(14)
                .align_x(Alignment::Center),
            )
            .padding(28)
            .width(Length::Fixed(300.0))
            .align_x(Alignment::Center)
            .style(move |_| card_style(p.surface_container_low, 28.0)),
        );
    } else if let Some(qr_url) = status.qr_image.as_deref() {
        if let Some(bytes) = decode_qr_data_url(qr_url) {
            let qr_img = image::Image::new(image::Handle::from_bytes(bytes))
                .width(Length::Fixed(228.0))
                .height(Length::Fixed(228.0))
                .content_fit(iced::ContentFit::Contain);

            let qr_card = container(qr_img)
                .width(Length::Fixed(260.0))
                .height(Length::Fixed(260.0))
                .padding(16)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_| {
                    bordered_card_style(hex(0xFFFFFF), p.outline_variant, 1.0, 28.0)
                });

            center_col = center_col.push(qr_card);

            if let Some(scanned) = status.scanned_by.as_deref().filter(|s| !s.is_empty()) {
                center_col = center_col.push(
                    container(
                        row![
                            m3_loading_spinner(app.anim_phase, p),
                            column![
                                text(format!("Scanned by {scanned}"))
                                    .size(15)
                                    .color(p.on_primary_container),
                                text("Confirm sign-in on your phone")
                                    .size(12)
                                    .color(p.on_primary_container),
                            ]
                            .spacing(2),
                        ]
                        .spacing(12)
                        .align_y(Alignment::Center),
                    )
                    .padding([12, 18])
                    .style(move |_| card_style(p.primary_container, 20.0)),
                );
            } else {
                center_col = center_col.push(
                    text("Open Zalo on your phone → scan this QR code")
                        .size(13)
                        .color(p.on_surface_variant),
                );
            }

            center_col = center_col.push(
                row![
                    button(text("Refresh QR").size(13))
                        .padding([9, 18])
                        .on_press(Message::StartQrLogin)
                        .style(tonal_button_style(p, false)),
                    button(text("Retry now").size(13))
                        .padding([9, 18])
                        .on_press(Message::RetryConnection)
                        .style(outlined_button_style(p)),
                ]
                .spacing(10),
            );
        }
    } else {
        let starting = status.state.is_empty() || status.state == "starting" || status.state == "logging_in";
        let card_body: Element<'_, Message> = if starting {
            column![
                m3_loading_spinner(app.anim_phase, p),
                text(if status.state == "logging_in" {
                    "Generating QR code…"
                } else {
                    "Starting Zalỏ core…"
                })
                .size(14)
                .color(p.on_surface_variant),
                row![
                    button(text("Get QR code").size(13))
                        .padding([9, 18])
                        .on_press(Message::StartQrLogin)
                        .style(pill_button_style(p)),
                    button(text("Retry now").size(13))
                        .padding([9, 18])
                        .on_press(Message::RetryConnection)
                        .style(outlined_button_style(p)),
                ]
                .spacing(10),
            ]
            .spacing(14)
            .align_x(Alignment::Center)
            .into()
        } else {
            column![
                svg_icon(ICON_QR_CODE, 48.0, p.primary),
                text("Sign in with Zalo QR")
                    .size(16)
                    .color(p.on_surface),
                button(text("Get QR code").size(14))
                    .padding([11, 24])
                    .on_press(Message::StartQrLogin)
                    .style(pill_button_style(p)),
            ]
            .spacing(14)
            .align_x(Alignment::Center)
            .into()
        };

        center_col = center_col.push(
            container(card_body)
                .padding(28)
                .width(Length::Fixed(300.0))
                .align_x(Alignment::Center)
                .style(move |_| card_style(p.surface_container_low, 28.0)),
        );
    }

    // Expandable "How to log in" help card
    let help_toggle = button(
        row![
            text("How to log in").size(13).color(p.on_surface),
            horizontal_space(),
            text(if app.login_help_expanded { "▲" } else { "▼" })
                .size(11)
                .color(p.on_surface_variant),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill),
    )
    .padding([12, 16])
    .width(Length::Fill)
    .on_press(Message::ToggleLoginHelp)
    .style(icon_button_style(p, Some(Color::TRANSPARENT)));

    let mut help_col = column![help_toggle].spacing(4);
    if app.login_help_expanded {
        help_col = help_col.push(
            container(
                column![
                    text("1. Open Zalo on your phone.").size(13).color(p.on_surface_variant),
                    text("2. Tap the QR scanner icon in the top-right search bar.")
                        .size(13)
                        .color(p.on_surface_variant),
                    text("3. Point your camera at the QR code above and tap Log in.")
                        .size(13)
                        .color(p.on_surface_variant),
                    text("Tip: You can also connect to an existing zalom3ui server in Settings → Connection.")
                        .size(12)
                        .color(p.primary),
                ]
                .spacing(6),
            )
            .padding(Padding {
                top: 0.0,
                right: 16.0,
                bottom: 14.0,
                left: 16.0,
            }),
        );
    }

    center_col = center_col.push(
        container(help_col)
            .width(Length::Fixed(360.0))
            .style(move |_| card_style(p.surface_container_low, 20.0)),
    );

    let body = scrollable(
        container(center_col)
            .width(Length::Fill)
            .padding(Padding::from([16, 24]))
            .align_x(Alignment::Center),
    )
    .height(Length::Fill)
    .style(m3_scrollable_style(p));

    container(column![top_bar, body].width(Length::Fill).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| card_style(p.background, 0.0))
        .into()
}
