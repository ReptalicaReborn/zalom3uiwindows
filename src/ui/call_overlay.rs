//! Native 1:1 Voice & Video Call Overlay:
//! Incoming banner/card (Answer Voice / Answer Video / Decline), outgoing ringing state,
//! connected call view with live timer, live OpenH264 RGBA remote video frame,
//! Mute, Toggle Camera, Audio input/output pickers, Call Recording indicator, and Hang up.

use crate::ui::typography::text;
use iced::widget::{button, column, container, image, pick_list, row};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::ui::icons::{
    svg_icon, ICON_CALL, ICON_HANGUP, ICON_MIC, ICON_MIC_OFF, ICON_RECORD, ICON_VIDEOCAM,
    ICON_VIDEOCAM_OFF,
};
use crate::ui::theme::{
    card_style, danger_pill_button_style, elevated_card_style, hex, m3_pick_list_style,
    pill_button_style, tonal_button_style, M3Palette,
};
use crate::ui::widgets::{avatar_widget, m3_modal_backdrop};
use crate::ui::{Message, ZaloApp};
use crate::utils::{format_duration_secs, now_ms};

pub fn view_call_overlay<'a>(app: &'a ZaloApp, palette: M3Palette) -> Option<Element<'a, Message>> {
    let call = app.active_call.as_ref()?;
    let p = palette;

    let caller_name = if call.caller_name.is_empty() {
        format!("User {}", call.caller_id)
    } else {
        call.caller_name.clone()
    };

    let elapsed_secs = call
        .connected_at
        .map(|t| ((now_ms() - t).max(0) / 1000) as u64)
        .unwrap_or(0);

    let status_text = match call.state.as_str() {
        "incoming" => {
            if call.video {
                "Incoming video call…".to_string()
            } else {
                "Incoming voice call…".to_string()
            }
        }
        "calling" | "ringing" => "Ringing…".to_string(),
        "connecting" => "Connecting…".to_string(),
        "connected" => format_duration_secs(elapsed_secs),
        other => other.to_string(),
    };

    let avatar_bytes = app
        .threads
        .iter()
        .find(|t| t.id == call.caller_id)
        .and_then(|t| app.image_cache.get(&t.avatar).map(Vec::as_slice));

    let mut content = column![].spacing(16).align_x(Alignment::Center);

    // Video frame or large Avatar hero
    if call.video && call.state == "connected" {
        if let Some((w, h, rgba)) = &app.call_video_frame {
            let handle = crate::ui::widgets::video_frame_image(*w, *h, rgba);
            content = content.push(
                container(
                    image::Image::new(handle)
                        .width(Length::Fixed(480.0))
                        .height(Length::Fixed(320.0))
                        .content_fit(iced::ContentFit::Contain),
                )
                .width(Length::Fixed(480.0))
                .height(Length::Fixed(320.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .clip(true)
                .style(|_| card_style(hex(0x0B0B0D), 22.0)),
            );
        } else {
            content = content.push(
                container(
                    column![
                        avatar_widget(
                            &caller_name,
                            avatar_bytes,
                            &format!("user:{}", call.caller_id),
                            false,
                            88.0,
                            app.settings.hide_avatars,
                            &p,
                        ),
                        text("Waiting for remote video…")
                            .size(13)
                            .color(p.on_surface_variant),
                    ]
                    .spacing(10)
                    .align_x(Alignment::Center),
                )
                .width(Length::Fixed(420.0))
                .height(Length::Fixed(220.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_| card_style(p.surface_container_high, 22.0)),
            );
        }
    } else {
        content = content.push(avatar_widget(
            &caller_name,
            avatar_bytes,
            &format!("user:{}", call.caller_id),
            false,
            96.0,
            app.settings.hide_avatars,
            &p,
        ));
    }

    content = content
        .push(text(caller_name).size(22).color(p.on_surface))
        .push(text(status_text).size(14).color(p.primary));

    // Peer state & recording badges
    let mut badges = row![].spacing(8).align_y(Alignment::Center);
    if app.settings.call_recording_enabled && call.state == "connected" {
        badges = badges.push(
            container(
                row![
                    svg_icon(ICON_RECORD, 12.0, hex(0xFFFFFF)),
                    text("REC").size(11).color(hex(0xFFFFFF)),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .padding([4, 10])
            .style(|_| card_style(hex(0xC93B4B), 999.0)),
        );
    }
    if call.peer_muted {
        badges = badges.push(
            container(text("Peer muted").size(11).color(p.on_secondary_container))
                .padding([4, 10])
                .style(move |_| card_style(p.secondary_container, 999.0)),
        );
    }
    content = content.push(badges);

    // Controls
    if call.state == "incoming" {
        let call_id_voice = call.call_id.clone();
        let call_id_video = call.call_id.clone();
        let call_id_decline = call.call_id.clone();
        let actions = row![
            button(
                row![
                    svg_icon(ICON_HANGUP, 18.0, p.on_error),
                    text("Decline").size(14),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([12, 20])
            .on_press(Message::DeclineCall(call_id_decline))
            .style(danger_pill_button_style(p)),
            button(
                row![
                    svg_icon(ICON_CALL, 18.0, p.on_primary),
                    text("Answer").size(14),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([12, 20])
            .on_press(Message::AnswerCall {
                call_id: call_id_voice,
                video: false,
            })
            .style(pill_button_style(p)),
            button(
                row![
                    svg_icon(ICON_VIDEOCAM, 18.0, p.on_primary_container),
                    text("Video").size(14),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([12, 18])
            .on_press(Message::AnswerCall {
                call_id: call_id_video,
                video: true,
            })
            .style(tonal_button_style(p, true)),
        ]
        .spacing(12);
        content = content.push(actions);
    } else {
        let mute_icon = if app.call_muted { ICON_MIC_OFF } else { ICON_MIC };
        let cam_icon = if app.call_camera_on {
            ICON_VIDEOCAM
        } else {
            ICON_VIDEOCAM_OFF
        };
        let controls = row![
            button(
                row![
                    svg_icon(
                        mute_icon,
                        18.0,
                        if app.call_muted {
                            p.on_primary_container
                        } else {
                            p.on_secondary_container
                        }
                    ),
                    text(if app.call_muted { "Unmute" } else { "Mute" }).size(13),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([11, 18])
            .on_press(Message::ToggleCallMute)
            .style(tonal_button_style(p, app.call_muted)),
            button(
                row![
                    svg_icon(
                        cam_icon,
                        18.0,
                        if app.call_camera_on {
                            p.on_primary_container
                        } else {
                            p.on_secondary_container
                        }
                    ),
                    text(if app.call_camera_on { "Camera on" } else { "Camera off" }).size(13),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([11, 18])
            .on_press(Message::ToggleCallCamera)
            .style(tonal_button_style(p, app.call_camera_on)),
            button(
                row![
                    svg_icon(ICON_HANGUP, 18.0, p.on_error),
                    text("Hang up").size(13),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([11, 20])
            .on_press(Message::HangUpCall)
            .style(danger_pill_button_style(p)),
        ]
        .spacing(12);
        content = content.push(controls);

        // Audio device pickers
        if !app.input_devices.is_empty() || !app.output_devices.is_empty() {
            let devices_row = row![
                column![
                    text("Microphone").size(11).color(p.on_surface_variant),
                    pick_list(
                        app.input_devices.as_slice(),
                        app.selected_input_device.as_ref(),
                        Message::SelectInputDevice,
                    )
                    .placeholder("Default mic")
                    .width(Length::Fixed(200.0))
                    .style(m3_pick_list_style(p)),
                ]
                .spacing(4),
                column![
                    text("Speaker").size(11).color(p.on_surface_variant),
                    pick_list(
                        app.output_devices.as_slice(),
                        app.selected_output_device.as_ref(),
                        Message::SelectOutputDevice,
                    )
                    .placeholder("Default speaker")
                    .width(Length::Fixed(200.0))
                    .style(m3_pick_list_style(p)),
                ]
                .spacing(4),
            ]
            .spacing(12);
            content = content.push(devices_row);
        }
    }

    let card = container(content)
        .padding(Padding::from([28, 32]))
        .max_width(560)
        .style(move |_| {
            let mut st = elevated_card_style(&p, 32.0);
            st.background = Some(iced::Background::Color(p.surface_container_low));
            st.border.color = Color::from_rgba(p.primary.r, p.primary.g, p.primary.b, 0.30);
            st
        });

    // Clicking backdrop during active call doesn't accidentally hang up
    Some(m3_modal_backdrop(card.into(), Message::Noop, p))
}
