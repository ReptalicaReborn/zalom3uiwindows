//! Collapsible right Chat Info drawer (`320px`):
//! Profile header, quick actions (Search, Mute, Pin, Unread), shared media thumbnails,
//! per-chat Accent swatch picker, per-chat Wallpaper picker, Private Chat Note editor,
//! Disappearing TTL selector, Zalo Labels toggles, 1:1 alias/block/remove friend,
//! Group rename / members / deputies / invite link / board notes / leave group.

use iced::widget::{
    button, column, container, horizontal_rule, horizontal_space, image, row, scrollable, text,
    text_input,
};
use iced::{Alignment, Border, Color, Element, Length, Padding};

use crate::models::{ChatAccent, ThreadSummary};
use crate::ui::icons::{
    svg_icon, ICON_CLOSE, ICON_COPY, ICON_DELETE, ICON_MUTE, ICON_PIN, ICON_SEARCH, ICON_STAR,
    ICON_UNMUTE,
};
use crate::ui::theme::{
    accent_swatch_color, card_style, danger_pill_button_style, icon_button_style,
    m3_scrollable_style, outlined_button_style, pill_button_style, pill_input_style,
    tonal_button_style, M3Palette,
};
use crate::ui::widgets::{avatar_widget, expressive_settings_group, pill_chip, section_header};
use crate::ui::{Message, ZaloApp};

pub fn view_chat_info<'a>(
    app: &'a ZaloApp,
    thread: &'a ThreadSummary,
    palette: M3Palette,
) -> Element<'a, Message> {
    let p = palette;
    let key = thread.key();
    let is_group = thread.kind == "group";
    let tref = thread.thread_ref();
    let info = app.thread_info.get(&key);

    let header = row![
        text("Chat info").size(16).color(p.on_surface),
        horizontal_space(),
        button(svg_icon(ICON_CLOSE, 18.0, p.on_surface_variant))
            .padding(6)
            .on_press(Message::ToggleChatInfo)
            .style(icon_button_style(p, None)),
    ]
    .align_y(Alignment::Center)
    .padding(Padding::from([14, 16]));

    let avatar_bytes = app.image_cache.get(&thread.avatar).map(Vec::as_slice);
    let display_name = if app.settings.hide_names {
        "Hidden chat".to_string()
    } else {
        thread.name.clone()
    };

    let subtitle = if is_group {
        let count = info.map(|i| i.members.len()).unwrap_or(0);
        if count > 0 {
            format!("Group · {count} members")
        } else {
            "Group conversation".to_string()
        }
    } else {
        format!("User ID {}", thread.id)
    };

    let profile_block = column![
        avatar_widget(
            &thread.name,
            avatar_bytes,
            &key,
            is_group,
            72.0,
            app.settings.hide_avatars,
            &p,
        ),
        text(display_name).size(17).color(p.on_surface),
        text(subtitle).size(12).color(p.on_surface_variant),
    ]
    .spacing(6)
    .align_x(Alignment::Center)
    .width(Length::Fill);

    // Quick action pills
    let mute_icon = if thread.is_muted() {
        ICON_UNMUTE
    } else {
        ICON_MUTE
    };
    let quick_actions = row![
        button(
            column![
                svg_icon(ICON_SEARCH, 18.0, p.on_secondary_container),
                text("Search").size(11),
            ]
            .spacing(3)
            .align_x(Alignment::Center)
        )
        .padding([8, 10])
        .width(Length::Fill)
        .on_press(Message::ToggleInChatSearch)
        .style(tonal_button_style(p, false)),
        button(
            column![
                svg_icon(mute_icon, 18.0, p.on_secondary_container),
                text(if thread.is_muted() { "Unmute" } else { "Mute" }).size(11),
            ]
            .spacing(3)
            .align_x(Alignment::Center)
        )
        .padding([8, 10])
        .width(Length::Fill)
        .on_press(if thread.is_muted() {
            Message::MuteThread {
                tref: tref.clone(),
                duration: "off".to_string(),
            }
        } else {
            Message::OpenMuteModal(tref.clone())
        })
        .style(tonal_button_style(p, thread.is_muted())),
        button(
            column![
                svg_icon(ICON_PIN, 18.0, p.on_secondary_container),
                text(if thread.pinned { "Unpin" } else { "Pin" }).size(11),
            ]
            .spacing(3)
            .align_x(Alignment::Center)
        )
        .padding([8, 10])
        .width(Length::Fill)
        .on_press(Message::TogglePinThread {
            tref: tref.clone(),
            pinned: !thread.pinned,
        })
        .style(tonal_button_style(p, thread.pinned)),
    ]
    .spacing(8)
    .padding(Padding::from([0, 14]));

    let mut body = column![profile_block, quick_actions].spacing(14);

    // VIP & Unread quick row
    let is_vip = app.settings.vip_chats.contains(&key);
    body = body.push(
        row![
            button(
                row![
                    svg_icon(ICON_STAR, 14.0, if is_vip { p.on_primary_container } else { p.on_surface_variant }),
                    text(if is_vip { "VIP chat" } else { "Mark VIP" }).size(12),
                ]
                .spacing(5)
                .align_y(Alignment::Center)
            )
            .padding([7, 12])
            .on_press(Message::ToggleVipChat(key.clone()))
            .style(tonal_button_style(p, is_vip)),
            button(text("Mark unread").size(12))
                .padding([7, 12])
                .on_press(Message::MarkThreadUnread(tref.clone()))
                .style(outlined_button_style(p)),
        ]
        .spacing(8)
        .padding(Padding::from([0, 14])),
    );

    // Shared media thumbnails (from currently loaded messages)
    let media_urls: Vec<String> = app
        .messages_by_thread
        .get(&key)
        .map(|msgs| {
            msgs.iter()
                .rev()
                .filter_map(|m| {
                    let att = m.attachment.as_ref()?;
                    if matches!(att.kind.as_deref(), Some("photo" | "gif" | "video")) {
                        att.display_image_url().map(str::to_string)
                    } else {
                        None
                    }
                })
                .take(8)
                .collect()
        })
        .unwrap_or_default();

    if !media_urls.is_empty() {
        body = body.push(section_header("Shared media", &p));
        let mut grid_rows = column![].spacing(6).padding(Padding::from([0, 14]));
        for chunk in media_urls.chunks(4) {
            let mut r = row![].spacing(6);
            for url in chunk {
                let thumb: Element<'_, Message> = if let Some(bytes) = app.image_cache.get(url) {
                    image::Image::new(image::Handle::from_bytes(bytes.clone()))
                        .width(Length::Fixed(64.0))
                        .height(Length::Fixed(64.0))
                        .content_fit(iced::ContentFit::Cover)
                        .into()
                } else {
                    container(text("…").size(11).color(p.on_surface_variant))
                        .width(Length::Fixed(64.0))
                        .height(Length::Fixed(64.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |_| card_style(p.surface_container_high, 10.0))
                        .into()
                };
                r = r.push(
                    button(thumb)
                        .padding(0)
                        .on_press(Message::OpenLightbox {
                            url: url.clone(),
                            title: thread.name.clone(),
                        })
                        .style(icon_button_style(p, None)),
                );
            }
            grid_rows = grid_rows.push(r);
        }
        body = body.push(grid_rows);
    }

    // Per-chat Accent Swatch Picker & Wallpaper
    body = body.push(section_header("Personalize this chat", &p));
    let current_override = app.settings.chat_accents.get(&key).copied();
    let mut swatches = row![].spacing(6).align_y(Alignment::Center);
    swatches = swatches.push(pill_chip(
        "Default".to_string(),
        current_override.is_none(),
        Message::SetChatAccent {
            thread_key: key.clone(),
            accent: None,
        },
        p,
    ));
    for accent in ChatAccent::ALL {
        let swatch = accent_swatch_color(accent);
        let selected = current_override == Some(accent);
        swatches = swatches.push(
            button(container(text("")).width(Length::Fixed(22.0)).height(Length::Fixed(22.0)))
                .padding(0)
                .on_press(Message::SetChatAccent {
                    thread_key: key.clone(),
                    accent: Some(accent),
                })
                .style(move |_theme, _status| button::Style {
                    background: Some(iced::Background::Color(swatch)),
                    border: Border {
                        radius: 999.0.into(),
                        width: if selected { 2.5 } else { 1.0 },
                        color: if selected { p.on_surface } else { Color::TRANSPARENT },
                    },
                    ..Default::default()
                }),
        );
    }

    let has_chat_wp = app.settings.per_chat_wallpapers.contains_key(&key);
    let personalize_group = expressive_settings_group(
        vec![
            container(
                column![
                    text("Chat accent").size(13).color(p.on_surface),
                    swatches,
                ]
                .spacing(8),
            )
            .padding([12, 14])
            .into(),
            container(
                row![
                    text("Chat wallpaper").size(13).color(p.on_surface),
                    horizontal_space(),
                    button(text("Pick").size(12))
                        .padding([5, 12])
                        .on_press(Message::PickChatWallpaper(Some(key.clone())))
                        .style(tonal_button_style(p, false)),
                    if has_chat_wp {
                        Element::from(
                            button(text("Clear").size(12))
                                .padding([5, 10])
                                .on_press(Message::ClearChatWallpaper(Some(key.clone())))
                                .style(outlined_button_style(p)),
                        )
                    } else {
                        horizontal_space().width(Length::Fixed(0.0)).into()
                    }
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([10, 14])
            .into(),
        ],
        p,
    );
    body = body.push(container(personalize_group).padding(Padding::from([0, 12])));

    // Private Chat Note (when Notes & reminders extra is enabled, or always handy)
    body = body.push(section_header("Private note", &p));
    let current_note = app.settings.chat_notes.get(&key).cloned().unwrap_or_default();
    let key_for_note = key.clone();
    body = body.push(
        container(
            text_input("Private note (only visible to you)…", &current_note)
                .on_input(move |val| Message::UpdateChatNote {
                    thread_key: key_for_note.clone(),
                    note: val,
                })
                .padding([10, 14])
                .size(13)
                .style(pill_input_style(p, 16.0)),
        )
        .padding(Padding::from([0, 14])),
    );

    // Zalo Labels toggles
    if app.settings.labels_enabled && !app.labels.is_empty() {
        body = body.push(section_header("Labels", &p));
        let mut label_row = column![].spacing(6).padding(Padding::from([0, 14]));
        for lbl in &app.labels {
            let assigned = lbl.conversations.contains(&thread.id) || lbl.conversations.contains(&key);
            label_row = label_row.push(pill_chip(
                format!(
                    "{} {}{}",
                    lbl.emoji,
                    lbl.text,
                    if assigned { " ✓" } else { "" }
                ),
                assigned,
                Message::ToggleThreadLabel {
                    label_id: lbl.id,
                    thread_id: thread.id.clone(),
                },
                p,
            ));
        }
        body = body.push(label_row);
    }

    // Disappearing messages TTL selector
    let current_ttl = info.map(|i| i.ttl_ms).unwrap_or(0);
    body = body.push(section_header("Disappearing messages", &p));
    let ttl_choices: [(&str, u64); 4] = [
        ("Off", 0),
        ("1 day", 86_400_000),
        ("7 days", 604_800_000),
        ("30 days", 2_592_000_000),
    ];
    let mut ttl_row = row![].spacing(6).padding(Padding::from([0, 14]));
    for (lbl, ms) in ttl_choices {
        ttl_row = ttl_row.push(pill_chip(
            lbl.to_string(),
            current_ttl == ms,
            Message::SetThreadTtl {
                tref: tref.clone(),
                ttl_ms: ms,
            },
            p,
        ));
    }
    body = body.push(ttl_row);

    // 1:1 Specific: Alias, Block, Remove Friend
    if !is_group {
        body = body.push(section_header("Contact controls", &p));
        let alias_card = column![
            row![
                text_input("Nickname / alias…", &app.alias_input)
                    .on_input(Message::AliasInputChanged)
                    .padding([8, 12])
                    .size(13)
                    .style(pill_input_style(p, 14.0)),
                button(text("Save").size(12))
                    .padding([8, 14])
                    .on_press(Message::SaveFriendAlias(thread.id.clone()))
                    .style(pill_button_style(p)),
            ]
            .spacing(6),
            row![
                button(text("Block user").size(12))
                    .padding([7, 12])
                    .on_press(Message::BlockUser {
                        user_id: thread.id.clone(),
                        block: true,
                    })
                    .style(outlined_button_style(p)),
                button(text("Remove friend").size(12))
                    .padding([7, 12])
                    .on_press(Message::RemoveFriend(thread.id.clone()))
                    .style(danger_pill_button_style(p)),
            ]
            .spacing(8),
        ]
        .spacing(10)
        .padding(Padding::from([0, 14]));
        body = body.push(alias_card);
    } else {
        // Group controls: Rename, Invite link, Board notes, Members, Leave
        body = body.push(section_header("Group settings", &p));
        body = body.push(
            row![
                text_input("Rename group…", &app.group_rename_input)
                    .on_input(Message::GroupRenameInputChanged)
                    .padding([8, 12])
                    .size(13)
                    .style(pill_input_style(p, 14.0)),
                button(text("Rename").size(12))
                    .padding([8, 14])
                    .on_press(Message::RenameGroup(thread.id.clone()))
                    .style(pill_button_style(p)),
            ]
            .spacing(6)
            .padding(Padding::from([0, 14])),
        );

        // Group Invite Link
        let link_info = info.and_then(|i| i.group_link.as_ref());
        let link_enabled = link_info.is_some_and(|l| l.enabled);
        let link_url = link_info.and_then(|l| l.link.clone()).unwrap_or_default();
        let mut link_col = column![
            row![
                text("Invite link").size(13).color(p.on_surface),
                horizontal_space(),
                button(text(if link_enabled { "Disable" } else { "Enable" }).size(12))
                    .padding([5, 12])
                    .on_press(Message::ToggleGroupLink {
                        group_id: thread.id.clone(),
                        enable: !link_enabled,
                    })
                    .style(tonal_button_style(p, link_enabled)),
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(6);
        if link_enabled && !link_url.is_empty() {
            link_col = link_col.push(
                row![
                    text(link_url.clone()).size(11).color(p.primary),
                    horizontal_space(),
                    button(svg_icon(ICON_COPY, 14.0, p.on_surface_variant))
                        .padding(4)
                        .on_press(Message::CopyText(link_url))
                        .style(icon_button_style(p, None)),
                ]
                .align_y(Alignment::Center),
            );
        }
        body = body.push(
            container(link_col)
                .padding([10, 14])
                .width(Length::Fill)
                .style(move |_| card_style(p.surface_container_low, 18.0)),
        );

        // Group Board Notes
        body = body.push(section_header("Pinned notes", &p));
        let mut notes_col = column![
            row![
                text_input("Add pinned group note…", &app.group_note_input)
                    .on_input(Message::GroupNoteInputChanged)
                    .padding([8, 12])
                    .size(13)
                    .style(pill_input_style(p, 14.0)),
                button(text("Pin").size(12))
                    .padding([8, 14])
                    .on_press(Message::CreateGroupNote(thread.id.clone()))
                    .style(tonal_button_style(p, true)),
            ]
            .spacing(6)
        ]
        .spacing(6)
        .padding(Padding::from([0, 14]));
        if let Some(info) = info {
            for note in info.board_notes.iter().take(5) {
                notes_col = notes_col.push(
                    container(text(&note.title).size(12).color(p.on_surface))
                        .padding([8, 10])
                        .width(Length::Fill)
                        .style(move |_| card_style(p.surface_container_low, 12.0)),
                );
            }
        }
        body = body.push(notes_col);

        // Members & Deputies
        if let Some(info) = info {
            if !info.members.is_empty() {
                body = body.push(section_header("Members", &p));
                let mut mcol = column![].spacing(4).padding(Padding::from([0, 14]));
                for m in info.members.iter().take(30) {
                    let is_dep = info.deputies.contains(&m.id);
                    mcol = mcol.push(
                        row![
                            avatar_widget(
                                &m.name,
                                None,
                                &format!("user:{}", m.id),
                                false,
                                28.0,
                                app.settings.hide_avatars,
                                &p,
                            ),
                            text(&m.name).size(13).color(p.on_surface),
                            horizontal_space(),
                            button(text(if is_dep { "Deputy ★" } else { "+Deputy" }).size(11))
                                .padding([3, 8])
                                .on_press(Message::ToggleGroupDeputy {
                                    group_id: thread.id.clone(),
                                    user_id: m.id.clone(),
                                    add: !is_dep,
                                })
                                .style(tonal_button_style(p, is_dep)),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    );
                }
                body = body.push(mcol);
            }
        }

        // Leave Group (normal + silent)
        body = body.push(
            row![
                button(text("Leave group").size(12))
                    .padding([8, 14])
                    .on_press(Message::LeaveGroup {
                        group_id: thread.id.clone(),
                        silent: false,
                    })
                    .style(danger_pill_button_style(p)),
                button(text("Leave silently").size(12))
                    .padding([8, 14])
                    .on_press(Message::LeaveGroup {
                        group_id: thread.id.clone(),
                        silent: true,
                    })
                    .style(outlined_button_style(p)),
            ]
            .spacing(8)
            .padding(Padding::from([8, 14])),
        );
    }

    // Export chat & Delete conversation
    body = body.push(section_header("Actions", &p));
    body = body.push(
        row![
            button(text("Export .txt").size(12))
                .padding([7, 12])
                .on_press(Message::ExportChat {
                    tref: tref.clone(),
                    thread_name: thread.name.clone(),
                    format: "txt".to_string(),
                })
                .style(tonal_button_style(p, false)),
            button(text("Export .zip").size(12))
                .padding([7, 12])
                .on_press(Message::ExportChat {
                    tref: tref.clone(),
                    thread_name: thread.name.clone(),
                    format: "zip".to_string(),
                })
                .style(tonal_button_style(p, false)),
            button(
                row![
                    svg_icon(ICON_DELETE, 14.0, p.on_error),
                    text("Delete").size(12),
                ]
                .spacing(4)
                .align_y(Alignment::Center)
            )
            .padding([7, 12])
            .on_press(Message::OpenDeleteModal(tref.clone()))
            .style(danger_pill_button_style(p)),
        ]
        .spacing(8)
        .padding(Padding::from([0, 14])),
    );

    let scroll = scrollable(container(body).padding(Padding {
        top: 6.0,
        right: 0.0,
        bottom: 24.0,
        left: 0.0,
    }))
    .height(Length::Fill)
    .style(m3_scrollable_style(p));

    container(column![header, horizontal_rule(1), scroll])
        .width(Length::Fixed(320.0))
        .height(Length::Fill)
        .style(move |_| card_style(p.surface, 0.0))
        .into()
}
