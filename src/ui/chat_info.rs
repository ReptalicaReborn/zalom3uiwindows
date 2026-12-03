//! Chat info drawer (`320px`), matching `ChatInfoScreen.kt` on Android:
//! 92px hero avatar with a bold name and presence/members line, the private note, a connected row of tonal
//! quick actions (Search, Mute, Pin, Unread / VIP), then rounded `InfoSectionCard`s: shared media, invite link,
//! members, contact settings, chat color, wallpaper, labels, group settings, export, and the danger zone.

use iced::border::Radius;
use iced::widget::text::Wrapping;
use iced::widget::{
    button, column, container, horizontal_space, image, row, scrollable, text_input, Column,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::models::{ChatAccent, ThreadSummary};
use crate::ui::icons::{
    svg_icon, ICON_BACK, ICON_BLOCK, ICON_CHECK, ICON_COPY, ICON_DELETE, ICON_DRAFTS, ICON_EDIT,
    ICON_EXPORT, ICON_LABEL, ICON_LINK, ICON_LOGOUT, ICON_MARK_UNREAD, ICON_MUTE, ICON_PALETTE,
    ICON_PERSON_REMOVE, ICON_PHOTO, ICON_PIN, ICON_PIN_OUTLINED, ICON_SEARCH, ICON_STAR,
    ICON_TIMER, ICON_UNMUTE,
};
use crate::ui::theme::{
    accent_swatch_color, bare_input_style, card_style, lerp_color, m3_scrollable_style,
    menu_item_button_style, with_alpha, M3Palette,
};
use crate::ui::typography::{self as ty, BOLD, MEDIUM, SEMIBOLD};
use crate::ui::widgets::{avatar_widget, icon_btn, pill_chip, rounded_image};
use crate::ui::{Message, ZaloApp};

const DRAWER_WIDTH: f32 = 320.0;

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

    let top_bar = row![
        icon_btn(ICON_BACK, p.on_surface, Message::ToggleChatInfo, p),
        ty::title_large("Chat info").color(p.on_surface),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .height(Length::Fixed(64.0))
    .padding([0, 4]);

    let mut body: Column<'a, Message> = column![].spacing(16).width(Length::Fill);

    // Hero: 92px avatar, `headlineSmall` Bold name, presence / members.
    let avatar_bytes = app.image_cache.get(&thread.avatar).map(Vec::as_slice);
    let display_name = if app.settings.hide_names {
        if is_group { "Group chat" } else { "Contact" }.to_string()
    } else if thread.name.is_empty() {
        thread.id.clone()
    } else {
        thread.name.clone()
    };
    let subtitle = if is_group {
        let count = info.map(|i| i.members.len()).unwrap_or(0);
        Some(if count > 0 {
            format!("{count} members")
        } else {
            "Group conversation".to_string()
        })
    } else {
        info.and_then(|i| i.last_online)
            .filter(|&t| t > 0)
            .map(|t| presence(t, crate::utils::now_ms()))
    };
    let mut hero = column![
        avatar_widget(
            &thread.name,
            avatar_bytes,
            &key,
            is_group,
            92.0,
            app.settings.hide_avatars,
            &p,
        ),
        container(horizontal_space()).height(Length::Fixed(6.0)),
        ty::headline_small(display_name)
            .font(BOLD)
            .color(p.on_surface)
            .align_x(iced::alignment::Horizontal::Center),
    ]
    .spacing(0)
    .align_x(Alignment::Center)
    .width(Length::Fill);
    if let Some(s) = subtitle {
        hero = hero.push(ty::body_medium(s).color(p.on_surface_variant));
    }
    if thread.is_muted() {
        hero = hero.push(ty::label_medium("Muted").color(p.on_surface_variant));
    }
    body = body.push(container(hero).padding([4, 24]));

    // Private note (`ChatNoteCard`).
    let current_note = app.settings.chat_notes.get(&key).cloned().unwrap_or_default();
    let key_for_note = key.clone();
    body = body.push(info_card(
        column![
            card_title("Private note", Some("Only you can see this".to_string()), p),
            container(
                text_input("Add a note about this chat…", &current_note)
                    .on_input(move |val| Message::UpdateChatNote {
                        thread_key: key_for_note.clone(),
                        note: val,
                    })
                    .size(14)
                    .padding([10, 14])
                    .style(move |t, s| {
                        let mut st = bare_input_style(p)(t, s);
                        st.background = Background::Color(p.surface_container_high);
                        st.border.radius = 16.0.into();
                        st
                    }),
            )
            .padding(Padding {
                top: 0.0,
                right: 16.0,
                bottom: 16.0,
                left: 16.0,
            }),
        ],
        p,
    ));

    // Connected tonal quick actions.
    let muted = thread.is_muted();
    let mut actions: Vec<(&'static str, &'a str, bool, Message)> = vec![
        (ICON_SEARCH, "Search", false, Message::ToggleInChatSearch),
        (
            if muted { ICON_MUTE } else { ICON_UNMUTE },
            if muted { "Unmute" } else { "Mute" },
            muted,
            if muted {
                Message::MuteThread {
                    tref: tref.clone(),
                    duration: "off".to_string(),
                }
            } else {
                Message::OpenMuteModal(tref.clone())
            },
        ),
        (
            if thread.pinned { ICON_PIN } else { ICON_PIN_OUTLINED },
            if thread.pinned { "Unpin" } else { "Pin" },
            thread.pinned,
            Message::TogglePinThread {
                tref: tref.clone(),
                pinned: !thread.pinned,
            },
        ),
    ];
    if thread.unread > 0 {
        actions.push((ICON_DRAFTS, "Read", false, Message::MarkThreadRead(tref.clone())));
    } else {
        actions.push((
            ICON_MARK_UNREAD,
            "Unread",
            false,
            Message::MarkThreadUnread(tref.clone()),
        ));
    }
    let is_vip = app.settings.vip_chats.contains(&key);
    actions.push((ICON_STAR, "VIP", is_vip, Message::ToggleVipChat(key.clone())));
    let count = actions.len();
    let mut quick = row![].spacing(2).width(Length::Fill);
    for (idx, (icon, label, checked, msg)) in actions.into_iter().enumerate() {
        quick = quick.push(quick_action(icon, label, checked, idx, count, msg, p));
    }
    body = body.push(container(quick).padding([0, 16]));

    // Shared media.
    let media: Vec<(String, String)> = app
        .messages_by_thread
        .get(&key)
        .map(|msgs| {
            msgs.iter()
                .rev()
                .filter_map(|m| {
                    let att = m.attachment.as_ref()?;
                    if matches!(att.kind.as_deref(), Some("photo" | "gif" | "video")) {
                        let thumb = att.display_image_url()?.to_string();
                        let full = att.remote_href().unwrap_or(&thumb).to_string();
                        Some((thumb, full))
                    } else {
                        None
                    }
                })
                .take(20)
                .collect()
        })
        .unwrap_or_default();
    let mut media_card = column![card_title(
        "Shared media",
        (!media.is_empty()).then(|| media.len().to_string()),
        p
    )];
    if media.is_empty() {
        media_card = media_card.push(
            container(ty::body_medium("No shared photos or videos yet").color(p.on_surface_variant))
                .padding(Padding {
                    top: 0.0,
                    right: 18.0,
                    bottom: 16.0,
                    left: 18.0,
                }),
        );
    } else {
        let mut strip = row![].spacing(8);
        for (thumb, full) in media {
            let tile: Element<'a, Message> = match app
                .image_cache
                .get(&thumb)
                .and_then(|b| rounded_image(b, 88.0, Some(88.0), 88.0, [14.0; 4]))
            {
                Some((handle, _)) => image::Image::new(handle)
                    .width(Length::Fixed(88.0))
                    .height(Length::Fixed(88.0))
                    .into(),
                None => container(svg_icon(ICON_PHOTO, 24.0, p.on_surface_variant))
                    .width(Length::Fixed(88.0))
                    .height(Length::Fixed(88.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .into(),
            };
            strip = strip.push(
                button(
                    container(tile)
                        .clip(true)
                        .style(move |_| card_style(p.surface_container_highest, 14.0)),
                )
                .padding(0)
                .on_press(Message::OpenLightbox {
                    url: full,
                    title: thread.name.clone(),
                })
                .style(|_theme, _status| button::Style::default()),
            );
        }
        media_card = media_card.push(
            scrollable(container(strip).padding(Padding {
                top: 0.0,
                right: 16.0,
                bottom: 16.0,
                left: 16.0,
            }))
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(3).scroller_width(3),
            ))
            .style(m3_scrollable_style(p)),
        );
    }
    body = body.push(info_card(media_card, p));

    let current_ttl = info.map(|i| i.ttl_ms).unwrap_or(0);
    let ttl_chips = || {
        let mut r = row![].spacing(6);
        for (lbl, ms) in [
            ("Off", 0u64),
            ("1 day", 86_400_000),
            ("7 days", 604_800_000),
            ("30 days", 2_592_000_000),
        ] {
            r = r.push(pill_chip(
                lbl.to_string(),
                current_ttl == ms,
                Message::SetThreadTtl {
                    tref: tref.clone(),
                    ttl_ms: ms,
                },
                p,
            ));
        }
        container(r).padding(Padding {
            top: 0.0,
            right: 16.0,
            bottom: 14.0,
            left: 52.0,
        })
    };
    let ttl_label = match current_ttl {
        0 => "Off",
        86_400_000 => "1 day",
        604_800_000 => "7 days",
        2_592_000_000 => "30 days",
        _ => "On",
    };

    if is_group {
        // Invite link (`GroupInviteLinkCard`).
        let link_info = info.and_then(|i| i.group_link.as_ref());
        let link_enabled = link_info.is_some_and(|l| l.enabled);
        let link_url = link_info.and_then(|l| l.link.clone()).unwrap_or_default();
        let mut link_card = column![info_row(
            ICON_LINK,
            "Invite link",
            Some(if link_enabled { "On" } else { "Off" }.to_string()),
            false,
            Some(Message::ToggleGroupLink {
                group_id: thread.id.clone(),
                enable: !link_enabled,
            }),
            p,
        )];
        if link_enabled && !link_url.is_empty() {
            link_card = link_card.push(
                container(
                    row![
                        container(
                            ty::body_medium(link_url.clone())
                                .color(p.primary)
                                .wrapping(Wrapping::None),
                        )
                        .width(Length::Fill)
                        .clip(true),
                        icon_btn(ICON_COPY, p.on_surface_variant, Message::CopyText(link_url), p),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center),
                )
                .padding(Padding {
                    top: 0.0,
                    right: 8.0,
                    bottom: 10.0,
                    left: 18.0,
                }),
            );
        }
        body = body.push(info_card(link_card, p));

        // Members.
        if let Some(info) = info {
            if !info.members.is_empty() {
                let mut members = column![container(
                    ty::title_small(format!("{} members", info.members.len()))
                        .font(SEMIBOLD)
                        .color(p.on_surface)
                )
                .padding(Padding {
                    top: 16.0,
                    right: 18.0,
                    bottom: 8.0,
                    left: 18.0,
                })];
                for m in info.members.iter().take(30) {
                    let is_dep = info.deputies.contains(&m.id);
                    let mut name_col =
                        column![ty::one_line(ty::body_large(m.name.as_str()).color(p.on_surface))];
                    if is_dep {
                        name_col = name_col.push(ty::label_small("Deputy").color(p.primary));
                    }
                    members = members.push(
                        container(
                            row![
                                avatar_widget(
                                    &m.name,
                                    None,
                                    &m.id,
                                    false,
                                    36.0,
                                    app.settings.hide_avatars,
                                    &p,
                                ),
                                container(name_col).width(Length::Fill).clip(true),
                                button(
                                    ty::label_medium(if is_dep { "Remove deputy" } else { "Make deputy" })
                                        .color(p.primary),
                                )
                                .padding([6, 8])
                                .on_press(Message::ToggleGroupDeputy {
                                    group_id: thread.id.clone(),
                                    user_id: m.id.clone(),
                                    add: !is_dep,
                                })
                                .style(menu_item_button_style(p, 999.0)),
                            ]
                            .spacing(12)
                            .align_y(Alignment::Center),
                        )
                        .padding(Padding {
                            top: 8.0,
                            right: 6.0,
                            bottom: 8.0,
                            left: 16.0,
                        }),
                    );
                }
                body = body.push(info_card(members, p));
            }
        }
    } else {
        // Contact settings: nickname and disappearing messages.
        let alias = container(
            row![
                svg_icon(ICON_EDIT, 22.0, p.on_surface),
                text_input("Edit nickname", &app.alias_input)
                    .on_input(Message::AliasInputChanged)
                    .on_submit(Message::SaveFriendAlias(thread.id.clone()))
                    .size(15.5)
                    .padding(0)
                    .style(bare_input_style(p)),
                button(ty::label_large("Save").color(p.primary))
                    .padding([6, 10])
                    .on_press(Message::SaveFriendAlias(thread.id.clone()))
                    .style(menu_item_button_style(p, 999.0)),
            ]
            .spacing(14)
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 10.0,
            right: 8.0,
            bottom: 10.0,
            left: 18.0,
        });
        body = body.push(info_card(
            column![
                alias,
                divider(p),
                info_row(ICON_TIMER, "Disappearing messages", Some(ttl_label.to_string()), false, None, p),
                ttl_chips(),
            ],
            p,
        ));
    }

    // Chat color (`ChatAccentCard`).
    let current_override = app.settings.chat_accents.get(&key).copied();
    let mut swatches = row![accent_default_chip(current_override.is_none(), key.clone(), p)]
        .spacing(12)
        .align_y(Alignment::Center);
    for accent in ChatAccent::ALL {
        swatches = swatches.push(accent_swatch(
            accent,
            current_override == Some(accent),
            key.clone(),
        ));
    }
    body = body.push(info_card(
        column![
            container(
                column![
                    ty::title_small("Chat color").font(SEMIBOLD).color(p.on_surface),
                    ty::body_small(
                        current_override
                            .map(|a| a.label())
                            .unwrap_or("Using app default")
                    )
                    .color(p.on_surface_variant),
                ]
                .spacing(2),
            )
            .padding(Padding {
                top: 16.0,
                right: 18.0,
                bottom: 12.0,
                left: 18.0,
            }),
            scrollable(container(swatches).padding(Padding {
                top: 0.0,
                right: 16.0,
                bottom: 16.0,
                left: 16.0,
            }))
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(3).scroller_width(3),
            ))
            .style(m3_scrollable_style(p)),
        ],
        p,
    ));

    // Wallpaper and labels (Windows extras), in the same card style.
    let has_chat_wp = app.settings.per_chat_wallpapers.contains_key(&key);
    let mut look = column![info_row(
        ICON_PALETTE,
        "Chat wallpaper",
        Some(if has_chat_wp { "Custom" } else { "Default" }.to_string()),
        false,
        Some(Message::PickChatWallpaper(Some(key.clone()))),
        p,
    )];
    if has_chat_wp {
        look = look.push(divider(p)).push(info_row(
            ICON_DELETE,
            "Remove wallpaper",
            None,
            false,
            Some(Message::ClearChatWallpaper(Some(key.clone()))),
            p,
        ));
    }
    if app.settings.labels_enabled && !app.labels.is_empty() {
        let mut chips = row![].spacing(6);
        for lbl in &app.labels {
            let assigned = lbl.conversations.contains(&thread.id) || lbl.conversations.contains(&key);
            chips = chips.push(pill_chip(
                format!("{} {}", lbl.emoji, lbl.text).trim().to_string(),
                assigned,
                Message::ToggleThreadLabel {
                    label_id: lbl.id,
                    thread_id: thread.id.clone(),
                },
                p,
            ));
        }
        look = look
            .push(divider(p))
            .push(info_row(ICON_LABEL, "Labels", None, false, None, p))
            .push(
                scrollable(container(chips).padding(Padding {
                    top: 0.0,
                    right: 16.0,
                    bottom: 14.0,
                    left: 52.0,
                }))
                .direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::new().width(3).scroller_width(3),
                )),
            );
    }
    body = body.push(info_card(look, p));

    if is_group {
        // Group settings: pinned notes, disappearing messages, rename, leave.
        let mut notes = column![
            info_row(
                ICON_PIN_OUTLINED,
                "Pinned notes",
                Some(match info.map(|i| i.board_notes.len()).unwrap_or(0) {
                    0 => "None".to_string(),
                    n => n.to_string(),
                }),
                false,
                None,
                p,
            ),
            inline_input(
                "Pin a note for the group…",
                &app.group_note_input,
                Message::GroupNoteInputChanged,
                Message::CreateGroupNote(thread.id.clone()),
                "Pin",
                p,
            ),
        ];
        if let Some(info) = info {
            for note in info.board_notes.iter().take(5) {
                notes = notes.push(
                    container(
                        container(ty::body_medium(note.title.as_str()).color(p.on_surface))
                            .padding([8, 12])
                            .width(Length::Fill)
                            .style(move |_| card_style(p.surface_container_high, 12.0)),
                    )
                    .padding(Padding {
                        top: 0.0,
                        right: 16.0,
                        bottom: 6.0,
                        left: 52.0,
                    }),
                );
            }
        }
        body = body.push(info_card(
            column![
                notes,
                divider(p),
                info_row(ICON_TIMER, "Disappearing messages", Some(ttl_label.to_string()), false, None, p),
                ttl_chips(),
                divider(p),
                info_row(ICON_EDIT, "Rename group", None, false, None, p),
                inline_input(
                    "New group name",
                    &app.group_rename_input,
                    Message::GroupRenameInputChanged,
                    Message::RenameGroup(thread.id.clone()),
                    "Rename",
                    p,
                ),
                divider(p),
                info_row(
                    ICON_LOGOUT,
                    "Leave group",
                    None,
                    true,
                    Some(Message::LeaveGroup {
                        group_id: thread.id.clone(),
                        silent: false,
                    }),
                    p,
                ),
                divider(p),
                info_row(
                    ICON_LOGOUT,
                    "Leave silently",
                    None,
                    true,
                    Some(Message::LeaveGroup {
                        group_id: thread.id.clone(),
                        silent: true,
                    }),
                    p,
                ),
            ],
            p,
        ));
    }

    // Export.
    body = body.push(info_card(
        column![
            info_row(
                ICON_EXPORT,
                "Export as text",
                Some(".txt".to_string()),
                false,
                Some(Message::ExportChat {
                    tref: tref.clone(),
                    thread_name: thread.name.clone(),
                    format: "txt".to_string(),
                }),
                p,
            ),
            divider(p),
            info_row(
                ICON_EXPORT,
                "Export with photos",
                Some(".zip".to_string()),
                false,
                Some(Message::ExportChat {
                    tref: tref.clone(),
                    thread_name: thread.name.clone(),
                    format: "zip".to_string(),
                }),
                p,
            ),
        ],
        p,
    ));

    // Danger zone.
    let mut danger = column![];
    if !is_group {
        danger = danger
            .push(info_row(
                ICON_BLOCK,
                "Block user",
                None,
                true,
                Some(Message::BlockUser {
                    user_id: thread.id.clone(),
                    block: true,
                }),
                p,
            ))
            .push(divider(p))
            .push(info_row(
                ICON_PERSON_REMOVE,
                "Unfriend",
                None,
                true,
                Some(Message::RemoveFriend(thread.id.clone())),
                p,
            ))
            .push(divider(p));
    }
    danger = danger.push(info_row(
        ICON_DELETE,
        "Delete conversation",
        None,
        true,
        Some(Message::OpenDeleteModal(tref.clone())),
        p,
    ));
    body = body.push(info_card(danger, p));

    let scroll = scrollable(container(body).padding(Padding {
        top: 4.0,
        right: 0.0,
        bottom: 28.0,
        left: 0.0,
    }))
    .height(Length::Fill)
    .style(m3_scrollable_style(p));

    container(column![top_bar, scroll])
        .width(Length::Fixed(DRAWER_WIDTH))
        .height(Length::Fill)
        .style(move |_| card_style(p.background, 0.0))
        .into()
}

fn presence(last_online: i64, now: i64) -> String {
    let ms = if last_online < 100_000_000_000 {
        last_online * 1000
    } else {
        last_online
    };
    let mins = (now - ms).max(0) / 60_000;
    match mins {
        0..=4 => "Active now".to_string(),
        5..=59 => format!("Active {mins}m ago"),
        60..=1439 => format!("Active {}h ago", mins / 60),
        _ => format!("Active {}d ago", mins / 1440),
    }
}

/// `InfoSectionCard`: 24px rounded `surfaceContainerLow`, 16px from the drawer edges.
fn info_card<'a>(content: Column<'a, Message>, p: M3Palette) -> Element<'a, Message> {
    container(
        container(content.width(Length::Fill))
            .width(Length::Fill)
            .clip(true)
            .style(move |_| card_style(p.surface_container_low, 24.0)),
    )
    .padding([0, 16])
    .into()
}

/// Card heading: `titleSmall` SemiBold with an optional trailing count or hint.
fn card_title<'a>(title: &'a str, trailing: Option<String>, p: M3Palette) -> Element<'a, Message> {
    let mut r = row![container(ty::title_small(title).font(SEMIBOLD).color(p.on_surface))
        .width(Length::Fill)]
    .align_y(Alignment::Center);
    if let Some(t) = trailing {
        r = r.push(ty::label_large(t).font(ty::ROBOTO).color(p.on_surface_variant));
    }
    container(r)
        .padding(Padding {
            top: 16.0,
            right: 18.0,
            bottom: 10.0,
            left: 18.0,
        })
        .into()
}

/// `InfoActionRow`: 22px icon, `bodyLarge` Medium label, optional trailing value.
fn info_row<'a>(
    icon: &'static str,
    label: &'a str,
    trailing: Option<String>,
    destructive: bool,
    on_press: Option<Message>,
    p: M3Palette,
) -> Element<'a, Message> {
    let tint = if destructive { p.error } else { p.on_surface };
    let mut r = row![
        svg_icon(icon, 22.0, tint),
        container(ty::body_large(label).font(MEDIUM).color(tint)).width(Length::Fill),
    ]
    .spacing(14)
    .align_y(Alignment::Center);
    if let Some(t) = trailing {
        r = r.push(ty::body_medium(t).color(p.on_surface_variant));
    }
    let mut b = button(r)
        .width(Length::Fill)
        .padding([16, 18])
        .style(menu_item_button_style(p, 0.0));
    if let Some(msg) = on_press {
        b = b.on_press(msg);
    }
    b.into()
}

/// A text field with an action, indented under an `InfoActionRow`.
fn inline_input<'a>(
    placeholder: &'a str,
    value: &'a str,
    on_input: fn(String) -> Message,
    on_submit: Message,
    action: &'a str,
    p: M3Palette,
) -> Element<'a, Message> {
    container(
        row![
            container(
                text_input(placeholder, value)
                    .on_input(on_input)
                    .on_submit(on_submit.clone())
                    .size(14)
                    .padding(0)
                    .style(bare_input_style(p)),
            )
            .width(Length::Fill)
            .height(Length::Fixed(40.0))
            .padding([0, 12])
            .align_y(Alignment::Center)
            .style(move |_| card_style(p.surface_container_high, 999.0)),
            button(ty::label_large(action).color(p.primary))
                .padding([8, 10])
                .on_press(on_submit)
                .style(menu_item_button_style(p, 999.0)),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .padding(Padding {
        top: 0.0,
        right: 10.0,
        bottom: 12.0,
        left: 52.0,
    })
    .into()
}

fn divider<'a>(p: M3Palette) -> Element<'a, Message> {
    container(
        container(horizontal_space())
            .width(Length::Fill)
            .height(Length::Fixed(1.0))
            .style(move |_| card_style(with_alpha(p.outline_variant, 0.5), 0.0)),
    )
    .padding([0, 16])
    .into()
}

/// `QuickActionButton`: a `TonalToggleButton` in a connected group (icon over `labelSmall`).
fn quick_action<'a>(
    icon: &'static str,
    label: &'a str,
    checked: bool,
    index: usize,
    count: usize,
    msg: Message,
    p: M3Palette,
) -> Element<'a, Message> {
    let (bg, fg) = if checked {
        (p.secondary, p.on_secondary)
    } else {
        (p.secondary_container, p.on_secondary_container)
    };
    let radius = if checked || count <= 1 {
        Radius::from(999.0)
    } else if index == 0 {
        Radius {
            top_left: 999.0,
            bottom_left: 999.0,
            top_right: 8.0,
            bottom_right: 8.0,
        }
    } else if index + 1 == count {
        Radius {
            top_left: 8.0,
            bottom_left: 8.0,
            top_right: 999.0,
            bottom_right: 999.0,
        }
    } else {
        Radius::from(8.0)
    };
    button(
        column![
            svg_icon(icon, 20.0, fg),
            ty::label_small(label).color(fg).wrapping(Wrapping::None),
        ]
        .spacing(4)
        .align_x(Alignment::Center)
        .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding([10, 4])
    .on_press(msg)
    .style(move |_theme, status| button::Style {
        background: Some(Background::Color(match status {
            button::Status::Hovered => lerp_color(bg, fg, 0.08),
            button::Status::Pressed => lerp_color(bg, fg, 0.14),
            _ => bg,
        })),
        text_color: fg,
        border: Border {
            radius,
            width: 0.0,
            color: Color::TRANSPARENT,
        },
        ..Default::default()
    })
    .into()
}

/// The "Default" choice of `ChatAccentCard`: 44px tall, check when selected.
fn accent_default_chip<'a>(selected: bool, key: String, p: M3Palette) -> Element<'a, Message> {
    let (bg, fg, border_w, border_c) = if selected {
        (p.primary_container, p.on_primary_container, 1.5, p.primary)
    } else {
        (p.surface_container_high, p.on_surface_variant, 1.0, p.outline_variant)
    };
    let mut content = row![].spacing(6).align_y(Alignment::Center);
    if selected {
        content = content.push(svg_icon(ICON_CHECK, 18.0, fg));
    }
    content = content.push(ty::label_large("Default").color(fg));
    button(content)
        .height(Length::Fixed(44.0))
        .padding([12, 14])
        .on_press(Message::SetChatAccent {
            thread_key: key,
            accent: None,
        })
        .style(move |_theme, _status| button::Style {
            background: Some(Background::Color(bg)),
            text_color: fg,
            border: Border {
                radius: if selected { 14.0 } else { 22.0 }.into(),
                width: border_w,
                color: border_c,
            },
            ..Default::default()
        })
        .into()
}

/// A 44px accent swatch: a circle, or a 14px-rounded square with a check when selected.
fn accent_swatch<'a>(accent: ChatAccent, selected: bool, key: String) -> Element<'a, Message> {
    let swatch = accent_swatch_color(accent);
    let check = if accent == ChatAccent::Gold {
        Color::from_rgb8(0x1A, 0x12, 0x06)
    } else {
        Color::WHITE
    };
    let inner: Element<'a, Message> = if selected {
        svg_icon(ICON_CHECK, 22.0, check).into()
    } else {
        horizontal_space().into()
    };
    button(
        container(inner)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(Length::Fixed(44.0))
    .height(Length::Fixed(44.0))
    .padding(0)
    .on_press(Message::SetChatAccent {
        thread_key: key,
        accent: if selected { None } else { Some(accent) },
    })
    .style(move |_theme, _status| button::Style {
        background: Some(Background::Color(swatch)),
        border: Border {
            radius: if selected { 14.0 } else { 22.0 }.into(),
            width: 0.0,
            color: Color::TRANSPARENT,
        },
        ..Default::default()
    })
    .into()
}
