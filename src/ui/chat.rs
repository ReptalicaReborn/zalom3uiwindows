//! Right Chat Pane:
//! - Header: Back (narrow mode), Avatar, name, status/members/typing, Voice & Video Call buttons (1:1),
//!   Search-in-chat (`Ctrl+F`), Chat Info drawer toggle.
//! - Pinned group board notes banner & in-chat search bar.
//! - Scrollable message list with day dividers, grouped bubbles (`20px`/`4px` corners within 5-min runs),
//!   sender names & avatars in groups, frameless photos/GIFs/stickers (clickable → Lightbox),
//!   voice bubble, file card, link card, OA/ZNS card with CTA + one-click OTP Copy button,
//!   contact card, location card, call log bubble, and interactive Group Poll cards (vote, add option, lock).
//! - Expandable message action bar: quick reactions + custom reaction input, Reply, Copy, Forward,
//!   Recall, Delete, Bookmark (Save), Translate, Set Reminder, Pin Note, Multi-select batch forward/delete.
//! - Screen privacy support (obscure messages until click-to-peek, hide avatars/names).
//! - Composer: reply quote preview, `@mention` autocomplete in groups, `/` quick replies popup,
//!   `+` attachment/contact/poll/sticker/emoji panels, Voice record toggle, Schedule Send, `Enter` sends.

use iced::widget::{
    button, column, container, horizontal_rule, horizontal_space, image, mouse_area, row,
    scrollable, text, text_input,
};
use iced::{Alignment, Border, Color, Element, Length, Padding};

use crate::models::{
    Attachment, ChatMessage, DeliveryState, PollDetail, ThreadSummary, QUICK_REACTIONS,
};
use crate::ui::icons::{
    delivery_icon_svg, svg_icon, svg_raw, ICON_ADD, ICON_ATTACH, ICON_BACK, ICON_BOOKMARK,
    ICON_CALL, ICON_CHAT, ICON_CLOSE, ICON_COPY, ICON_DELETE, ICON_EMOJI, ICON_FORWARD, ICON_INFO,
    ICON_MIC, ICON_PHOTO, ICON_PIN, ICON_POLL, ICON_REMINDER, ICON_REPLY, ICON_SCHEDULE,
    ICON_SEARCH, ICON_SEND, ICON_STICKER, ICON_UNDO, ICON_VIDEOCAM,
};
use crate::ui::theme::{
    bordered_card_style, card_style, danger_pill_button_style, grouped_bubble_radius, hex,
    icon_button_style, m3_scrollable_style, outlined_button_style, pill_button_style,
    pill_input_style, sender_name_color, tonal_button_style, with_alpha, M3Palette,
};
use crate::ui::widgets::{avatar_widget, pill_chip};
use crate::ui::{ComposerPanel, Message, ZaloApp};
use crate::utils::{
    compute_bubble_grouping, extract_otp_code, fold_for_search, format_bytes, format_clock,
    format_day_divider, format_duration_secs, now_ms,
};

const QUICK_EMOJIS: [&str; 24] = [
    "😀", "😂", "🥰", "😎", "🤔", "😭", "😡", "🙏", "👍", "👎", "❤️", "🔥", "🎉", "✨", "💯",
    "🤝", "👏", "🙌", "😴", "🤯", "🥳", "😅", "👀", "☕",
];

pub fn view_no_chat_selected<'a>(palette: M3Palette) -> Element<'a, Message> {
    let p = palette;
    container(
        container(
            row![
                svg_icon(ICON_CHAT, 22.0, p.on_primary_container),
                text("Select a conversation to start messaging")
                    .size(14)
                    .color(p.on_primary_container),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .padding([14, 24])
        .style(move |_| card_style(p.primary_container, 999.0)),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .style(move |_| card_style(p.chat.chat_bg, 0.0))
    .into()
}

pub fn view_chat_pane<'a>(
    app: &'a ZaloApp,
    thread: &'a ThreadSummary,
    palette: M3Palette,
    narrow: bool,
) -> Element<'a, Message> {
    let p = palette;
    let key = thread.key();
    let is_group = thread.kind == "group";
    let now = now_ms();
    let info = app.thread_info.get(&key);

    // Header
    let avatar_bytes = app.image_cache.get(&thread.avatar).map(Vec::as_slice);
    let display_name = if app.settings.hide_names {
        if is_group {
            "Group chat".to_string()
        } else {
            "Contact".to_string()
        }
    } else if thread.name.is_empty() {
        thread.id.clone()
    } else {
        thread.name.clone()
    };

    let subtitle = if let Some((who, ts)) = app.typing_by_thread.get(&key) {
        if now - *ts < 6_000 {
            if is_group && !who.is_empty() {
                format!("{who} is typing…")
            } else {
                "typing…".to_string()
            }
        } else {
            default_subtitle(is_group, info)
        }
    } else {
        default_subtitle(is_group, info)
    };

    let mut header_row = row![].spacing(10).align_y(Alignment::Center);
    if narrow {
        header_row = header_row.push(
            button(svg_icon(ICON_BACK, 20.0, p.on_surface))
                .padding(7)
                .on_press(Message::CloseActiveThread)
                .style(icon_button_style(p, None)),
        );
    }
    header_row = header_row
        .push(avatar_widget(
            &thread.name,
            avatar_bytes,
            &key,
            is_group,
            40.0,
            app.settings.hide_avatars,
            &p,
        ))
        .push(
            column![
                text(display_name).size(15).color(p.on_surface),
                text(subtitle).size(12).color(p.on_surface_variant),
            ]
            .spacing(1),
        )
        .push(horizontal_space());

    if !is_group {
        header_row = header_row
            .push(
                button(svg_icon(ICON_CALL, 19.0, p.on_surface))
                    .padding(8)
                    .on_press(Message::StartCall {
                        user_id: thread.id.clone(),
                        video: false,
                    })
                    .style(icon_button_style(p, None)),
            )
            .push(
                button(svg_icon(ICON_VIDEOCAM, 19.0, p.on_surface))
                    .padding(8)
                    .on_press(Message::StartCall {
                        user_id: thread.id.clone(),
                        video: true,
                    })
                    .style(icon_button_style(p, None)),
            );
    }

    header_row = header_row
        .push(
            button(svg_icon(ICON_SEARCH, 19.0, p.on_surface))
                .padding(8)
                .on_press(Message::ToggleInChatSearch)
                .style(icon_button_style(
                    p,
                    if app.in_chat_search_open {
                        Some(p.primary_container)
                    } else {
                        None
                    },
                )),
        )
        .push(
            button(svg_icon(ICON_INFO, 19.0, p.on_surface))
                .padding(8)
                .on_press(Message::ToggleChatInfo)
                .style(icon_button_style(
                    p,
                    if app.chat_info_open {
                        Some(p.primary_container)
                    } else {
                        None
                    },
                )),
        );

    let mut top_section = column![
        container(header_row)
            .padding(Padding::from([10, 16]))
            .width(Length::Fill)
            .style(move |_| card_style(p.surface, 0.0)),
        horizontal_rule(1),
    ];

    // Multi-select batch action bar
    if app.multi_select_mode {
        let count = app.selected_msg_ids.len();
        top_section = top_section.push(
            container(
                row![
                    text(format!("{count} selected"))
                        .size(13)
                        .color(p.on_primary_container),
                    horizontal_space(),
                    button(text("Forward").size(12))
                        .padding([6, 14])
                        .on_press(Message::BatchForwardSelected)
                        .style(pill_button_style(p)),
                    button(text("Delete").size(12))
                        .padding([6, 14])
                        .on_press(Message::BatchDeleteSelected)
                        .style(danger_pill_button_style(p)),
                    button(text("Cancel").size(12))
                        .padding([6, 12])
                        .on_press(Message::ExitMultiSelect)
                        .style(outlined_button_style(p)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([8, 16])
            .width(Length::Fill)
            .style(move |_| card_style(p.primary_container, 0.0)),
        );
    }

    // Pinned group board notes banner
    if let Some(note) = info.and_then(|i| i.board_notes.first()) {
        top_section = top_section.push(
            container(
                row![
                    svg_icon(ICON_PIN, 14.0, p.primary),
                    text(format!("Pinned: {}", note.title))
                        .size(12)
                        .color(p.on_surface),
                    horizontal_space(),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([7, 16])
            .width(Length::Fill)
            .style(move |_| card_style(p.surface_container_low, 0.0)),
        );
    }

    // In-chat search bar (`Ctrl+F`)
    if app.in_chat_search_open {
        top_section = top_section.push(
            container(
                row![
                    text_input("Find in this conversation…", &app.in_chat_search_query)
                        .on_input(Message::InChatSearchChanged)
                        .padding([8, 14])
                        .size(13)
                        .style(pill_input_style(p, 20.0)),
                    button(svg_icon(ICON_CLOSE, 18.0, p.on_surface_variant))
                        .padding(6)
                        .on_press(Message::ToggleInChatSearch)
                        .style(icon_button_style(p, None)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([8, 16])
            .width(Length::Fill)
            .style(move |_| card_style(p.surface_container_low, 0.0)),
        );
    }

    // Message List
    let messages = app
        .messages_by_thread
        .get(&key)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let flags = compute_bubble_grouping(messages);
    let search_q = fold_for_search(app.in_chat_search_query.trim());

    let mut msg_col = column![].spacing(3).padding(Padding::from([12, 16]));

    if !messages.is_empty() {
        msg_col = msg_col.push(
            container(
                button(text("Load older messages").size(12))
                    .padding([6, 14])
                    .on_press(Message::LoadOlderMessages(thread.thread_ref()))
                    .style(tonal_button_style(p, false)),
            )
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .padding(Padding {
                top: 0.0,
                right: 0.0,
                bottom: 8.0,
                left: 0.0,
            }),
        );
    }

    for (idx, msg) in messages.iter().enumerate() {
        if app.in_chat_search_open
            && !search_q.is_empty()
            && !fold_for_search(&msg.text).contains(&search_q)
        {
            continue;
        }
        let flag = flags[idx];
        if flag.show_day_divider {
            msg_col = msg_col.push(
                container(
                    container(
                        text(format_day_divider(msg.ts, now))
                            .size(11)
                            .color(p.on_surface_variant),
                    )
                    .padding([4, 12])
                    .style(move |_| card_style(p.surface_container_high, 999.0)),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center)
                .padding([10, 0]),
            );
        }

        msg_col = msg_col.push(view_message_item(
            app,
            thread,
            msg,
            flag.first_of_run,
            flag.last_of_run,
            p,
        ));
    }

    if messages.is_empty() {
        msg_col = msg_col.push(
            container(
                text("No messages yet. Say hello!")
                    .size(13)
                    .color(p.on_surface_variant),
            )
            .width(Length::Fill)
            .padding(40)
            .align_x(Alignment::Center),
        );
    }

    let messages_scroll = scrollable(msg_col)
        .height(Length::Fill)
        .width(Length::Fill)
        .style(m3_scrollable_style(p));

    // Composer area (quote preview, @mention / quick-reply popups, attachment/sticker/emoji panels, input bar)
    let composer = view_composer(app, thread, p);

    container(
        column![top_section, messages_scroll, composer]
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(move |_| card_style(p.chat.chat_bg, 0.0))
    .into()
}

fn default_subtitle(is_group: bool, info: Option<&crate::ui::ThreadInfoState>) -> String {
    if is_group {
        let count = info.map(|i| i.members.len()).unwrap_or(0);
        if count > 0 {
            format!("{count} members")
        } else {
            "Group".to_string()
        }
    } else if let Some(ts) = info.and_then(|i| i.last_online).filter(|&t| t > 0) {
        format!("Last seen {}", format_clock(ts))
    } else {
        "Direct message".to_string()
    }
}

fn view_message_item<'a>(
    app: &'a ZaloApp,
    thread: &'a ThreadSummary,
    msg: &'a ChatMessage,
    first_of_run: bool,
    last_of_run: bool,
    p: M3Palette,
) -> Element<'a, Message> {
    let is_group = thread.kind == "group";
    let is_self = msg.is_self;
    let is_expanded = app.expanded_msg_id.as_deref() == Some(msg.id.as_str());
    let is_selected = app.selected_msg_ids.contains(&msg.id);
    let obscured = app.settings.hide_messages && !app.peeked_msg_ids.contains(&msg.id);

    let bubble_bg = if is_self {
        p.chat.outgoing
    } else {
        p.chat.incoming
    };
    let bubble_fg = if is_self {
        p.chat.on_outgoing
    } else {
        p.chat.on_incoming
    };
    let bubble_radius = grouped_bubble_radius(is_self, first_of_run, last_of_run);

    let mut inner_col = column![].spacing(5);

    // Sender name inside group incoming bubbles (first of run)
    if is_group && !is_self && first_of_run {
        let sender_name = if app.settings.hide_names {
            "Member".to_string()
        } else if msg.from_name.is_empty() {
            msg.from_id.clone()
        } else {
            msg.from_name.clone()
        };
        inner_col = inner_col.push(
            text(sender_name)
                .size(12)
                .color(sender_name_color(&format!("user:{}", msg.from_id), p.chat.dark)),
        );
    }

    // Quoted reply block
    if let Some(q) = &msg.quote {
        let q_bg = if is_self {
            with_alpha(p.chat.on_outgoing, 0.14)
        } else {
            with_alpha(p.primary, 0.10)
        };
        inner_col = inner_col.push(
            container(
                column![
                    text(if q.from_name.is_empty() {
                        "Reply".to_string()
                    } else {
                        q.from_name.clone()
                    })
                    .size(11)
                    .color(if is_self { bubble_fg } else { p.primary }),
                    text(if q.text.is_empty() {
                        "[Attachment]".to_string()
                    } else {
                        q.text.clone()
                    })
                    .size(12)
                    .color(with_alpha(bubble_fg, 0.85)),
                ]
                .spacing(2),
            )
            .padding([6, 10])
            .style(move |_| bordered_card_style(q_bg, p.primary, 0.0, 12.0)),
        );
    }

    // Main message body (Screen privacy / Recalled / Attachment / Poll / Text)
    let is_frameless_media = !obscured
        && !msg.recalled
        && msg.text.trim().is_empty()
        && msg.quote.is_none()
        && msg
            .attachment
            .as_ref()
            .and_then(|a| a.kind.as_deref())
            .is_some_and(|k| matches!(k, "photo" | "gif" | "sticker"));

    if obscured {
        let msg_id_peek = msg.id.clone();
        inner_col = inner_col.push(
            button(
                text("●●●●●●  (click to peek)")
                    .size(13)
                    .color(with_alpha(bubble_fg, 0.78)),
            )
            .padding([2, 4])
            .on_press(Message::PeekMessage(msg_id_peek))
            .style(icon_button_style(p, None)),
        );
    } else if msg.recalled {
        let mut rcol = column![
            text("Message recalled")
                .size(13)
                .color(with_alpha(bubble_fg, 0.72)),
        ]
        .spacing(3);
        if let Some(orig) = msg.recalled_text.as_deref().filter(|s| !s.is_empty()) {
            rcol = rcol.push(
                text(format!("Original: {orig}"))
                    .size(12)
                    .color(with_alpha(bubble_fg, 0.85)),
            );
        }
        inner_col = inner_col.push(rcol);
    } else {
        // Attachment rendering
        if let Some(att) = &msg.attachment {
            inner_col = inner_col.push(view_attachment(app, att, msg, bubble_fg, p));
        }
        // Text body
        if !msg.text.is_empty() {
            inner_col = inner_col.push(text(&msg.text).size(14).color(bubble_fg));
        }
        // OTP copy button (if extracted by core or locally)
        let otp_code = msg
            .otp
            .clone()
            .or_else(|| msg.attachment.as_ref().and_then(|a| a.otp.clone()))
            .or_else(|| extract_otp_code(&msg.text));
        if let Some(otp) = otp_code {
            inner_col = inner_col.push(
                button(
                    row![
                        svg_icon(ICON_COPY, 14.0, p.on_primary_container),
                        text(format!("Copy code {otp}"))
                            .size(12)
                            .color(p.on_primary_container),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([6, 12])
                .on_press(Message::CopyText(otp))
                .style(tonal_button_style(p, true)),
            );
        }
        // Translation block if translated
        if let Some(translated) = app.translations.get(&msg.id) {
            inner_col = inner_col.push(
                container(
                    column![
                        text("Translation").size(10).color(with_alpha(bubble_fg, 0.7)),
                        text(translated).size(13).color(bubble_fg),
                    ]
                    .spacing(2),
                )
                .padding([6, 8])
                .style(move |_| card_style(with_alpha(bubble_fg, 0.12), 10.0)),
            );
        }
    }

    // Timestamp + Delivery Checkmark footer (shown on last_of_run or expanded)
    if last_of_run || is_expanded {
        let mut meta = row![
            text(format_clock(msg.ts))
                .size(10)
                .color(if is_frameless_media {
                    p.on_surface_variant
                } else {
                    with_alpha(bubble_fg, 0.72)
                }),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        if let Some(deliv) = DeliveryState::for_message(msg) {
            let tint = if is_frameless_media {
                p.primary
            } else {
                with_alpha(bubble_fg, 0.90)
            };
            let bg = if is_frameless_media {
                p.chat.chat_bg
            } else {
                bubble_bg
            };
            let w = if deliv == DeliveryState::Sent {
                12.0
            } else {
                18.0
            };
            meta = meta.push(svg_raw(delivery_icon_svg(deliv, tint, bg), w, 12.0));
        }
        inner_col = inner_col.push(
            container(meta)
                .width(Length::Shrink)
                .align_x(Alignment::End),
        );
    }

    let bubble: Element<'_, Message> = if is_frameless_media {
        container(inner_col).max_width(360).into()
    } else {
        container(inner_col)
            .padding([9, 13])
            .max_width(480)
            .style(move |_| {
                let mut st = card_style(bubble_bg, bubble_radius);
                if is_selected {
                    st.border.width = 2.0;
                    st.border.color = p.primary;
                }
                st
            })
            .into()
    };

    let msg_id_click = msg.id.clone();
    let clickable_bubble = mouse_area(bubble).on_press(if app.multi_select_mode {
        Message::ToggleSelectMessage(msg_id_click)
    } else {
        Message::ToggleMessageActions(msg_id_click)
    });

    // Reaction pills beneath bubble
    let mut bubble_stack = column![clickable_bubble].spacing(4);
    if !msg.reactions.is_empty() {
        let mut rrow = row![].spacing(4);
        for rx in &msg.reactions {
            let lbl = if rx.count > 1 {
                format!("{} {}", rx.emoji, rx.count)
            } else {
                rx.emoji.clone()
            };
            rrow = rrow.push(pill_chip(
                lbl,
                rx.mine,
                Message::SendReaction {
                    tref: thread.thread_ref(),
                    msg_id: msg.id.clone(),
                    reaction: rx.key.clone(),
                },
                p,
            ));
        }
        bubble_stack = bubble_stack.push(rrow);
    }

    // Expanded message action bar
    if is_expanded && !app.multi_select_mode {
        let mut rx_row = row![].spacing(3).align_y(Alignment::Center);
        for (rkey, emoji) in QUICK_REACTIONS {
            rx_row = rx_row.push(
                button(text(emoji).size(15))
                    .padding([3, 6])
                    .on_press(Message::SendReaction {
                        tref: thread.thread_ref(),
                        msg_id: msg.id.clone(),
                        reaction: rkey.to_string(),
                    })
                    .style(icon_button_style(p, None)),
            );
        }
        if app.settings.custom_reactions {
            let tref_c = thread.thread_ref();
            let mid_c = msg.id.clone();
            rx_row = rx_row
                .push(
                    text_input("✨", &app.custom_react_input)
                        .on_input(Message::CustomReactInputChanged)
                        .on_submit(Message::SendCustomReaction {
                            tref: tref_c,
                            msg_id: mid_c,
                        })
                        .width(Length::Fixed(56.0))
                        .padding([3, 6])
                        .size(12)
                        .style(pill_input_style(p, 12.0)),
                );
        }

        let mut act_row = row![
            small_action_btn(ICON_REPLY, "Reply", Message::StartReply(msg.clone()), p),
            small_action_btn(ICON_COPY, "Copy", Message::CopyText(msg.text.clone()), p),
            small_action_btn(
                ICON_FORWARD,
                "Forward",
                Message::OpenForwardModal(vec![msg.id.clone()]),
                p,
            ),
        ]
        .spacing(4);

        if app.settings.saved_messages_enabled {
            act_row = act_row.push(small_action_btn(
                ICON_BOOKMARK,
                "Save",
                Message::BookmarkMessage {
                    thread_key: thread.key(),
                    thread_name: thread.name.clone(),
                    msg: msg.clone(),
                },
                p,
            ));
        }
        if app.settings.translation_enabled && !msg.text.is_empty() {
            act_row = act_row.push(small_action_btn(
                ICON_CHAT,
                "Translate",
                Message::TranslateMessage {
                    msg_id: msg.id.clone(),
                    text: msg.text.clone(),
                },
                p,
            ));
        }
        if app.settings.notes_reminders_enabled {
            act_row = act_row.push(small_action_btn(
                ICON_REMINDER,
                "Remind",
                Message::OpenReminderModal {
                    thread_key: thread.key(),
                    thread_name: thread.name.clone(),
                    text: msg.text.clone(),
                },
                p,
            ));
        }
        if is_group && !msg.text.is_empty() {
            act_row = act_row.push(small_action_btn(
                ICON_PIN,
                "Pin",
                Message::PinMessageAsNote {
                    group_id: thread.id.clone(),
                    text: msg.text.clone(),
                },
                p,
            ));
        }
        act_row = act_row.push(small_action_btn(
            ICON_ADD,
            "Select",
            Message::StartMultiSelect(msg.id.clone()),
            p,
        ));
        if is_self && !msg.recalled {
            act_row = act_row.push(small_action_btn(
                ICON_UNDO,
                "Recall",
                Message::RecallMessage {
                    tref: thread.thread_ref(),
                    msg_id: msg.id.clone(),
                },
                p,
            ));
        }
        act_row = act_row.push(small_action_btn(
            ICON_DELETE,
            "Delete",
            Message::DeleteMessage {
                tref: thread.thread_ref(),
                msg_id: msg.id.clone(),
            },
            p,
        ));

        bubble_stack = bubble_stack.push(
            container(column![rx_row, act_row].spacing(6))
                .padding([8, 10])
                .style(move |_| card_style(p.surface_container_low, 16.0)),
        );
    }

    // Align row left or right (with sender avatar for group incoming on last_of_run)
    let mut outer = row![].spacing(8).align_y(Alignment::End).width(Length::Fill);
    if is_self {
        outer = outer.push(horizontal_space()).push(bubble_stack);
    } else {
        if is_group {
            if last_of_run {
                outer = outer.push(avatar_widget(
                    &msg.from_name,
                    None,
                    &format!("user:{}", msg.from_id),
                    false,
                    28.0,
                    app.settings.hide_avatars,
                    &p,
                ));
            } else {
                outer = outer.push(container(text("")).width(Length::Fixed(28.0)));
            }
        }
        outer = outer.push(bubble_stack).push(horizontal_space());
    }

    outer.into()
}

fn small_action_btn<'a>(
    icon: &'static str,
    label: &'a str,
    msg: Message,
    p: M3Palette,
) -> Element<'a, Message> {
    button(
        row![
            svg_icon(icon, 13.0, p.on_surface_variant),
            text(label).size(11).color(p.on_surface),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .padding([4, 8])
    .on_press(msg)
    .style(icon_button_style(p, Some(p.surface_container_high)))
    .into()
}

fn view_attachment<'a>(
    app: &'a ZaloApp,
    att: &'a Attachment,
    msg: &'a ChatMessage,
    fg: Color,
    p: M3Palette,
) -> Element<'a, Message> {
    let kind = att.kind.as_deref().unwrap_or("");
    match kind {
        "photo" | "gif" | "sticker" | "video" => {
            let max_dim = if kind == "sticker" { 148.0 } else { 280.0 };
            if let Some(url) = att.display_image_url() {
                if let Some(bytes) = app.image_cache.get(url) {
                    let full_url = att.remote_href().unwrap_or(url).to_string();
                    let title = att.title.clone().unwrap_or_else(|| kind.to_string());
                    let img = image::Image::new(image::Handle::from_bytes(bytes.clone()))
                        .width(Length::Fixed(max_dim))
                        .height(Length::Fixed(if kind == "sticker" { 148.0 } else { 200.0 }))
                        .content_fit(iced::ContentFit::Contain);
                    return button(
                        container(img)
                            .clip(true)
                            .style(|_| card_style(Color::TRANSPARENT, 16.0)),
                    )
                    .padding(0)
                    .on_press(Message::OpenLightbox {
                        url: full_url,
                        title,
                    })
                    .style(icon_button_style(p, None))
                    .into();
                } else {
                    return container(
                        row![
                            svg_icon(ICON_PHOTO, 16.0, fg),
                            text(if app.settings.data_saver {
                                "Tap to load media (Data saver)"
                            } else {
                                "Loading media…"
                            })
                            .size(12)
                            .color(fg),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    )
                    .padding([10, 14])
                    .style(move |_| card_style(with_alpha(fg, 0.12), 14.0))
                    .into();
                }
            }
            text(format!("[{kind}]")).size(12).color(fg).into()
        }
        "voice" => {
            let dur = att.duration.unwrap_or(0).max(0) as u64 / 1000;
            let href = att.href.clone().unwrap_or_default();
            row![
                svg_icon(ICON_MIC, 18.0, fg),
                text(format!("Voice message · {}", format_duration_secs(dur)))
                    .size(13)
                    .color(fg),
                if !href.is_empty() {
                    Element::from(
                        button(text("Play").size(11))
                            .padding([4, 10])
                            .on_press(Message::OpenExternalUrl(href))
                            .style(tonal_button_style(p, true)),
                    )
                } else {
                    text("").into()
                }
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        }
        "file" => {
            let name = att.title.as_deref().unwrap_or("Attachment");
            let sz = att.size.map(format_bytes).unwrap_or_default();
            let href = att.href.clone().unwrap_or_default();
            container(
                row![
                    svg_icon(ICON_ATTACH, 18.0, fg),
                    column![
                        text(name).size(13).color(fg),
                        text(sz).size(11).color(with_alpha(fg, 0.72)),
                    ]
                    .spacing(2),
                    horizontal_space(),
                    if !href.is_empty() {
                        Element::from(
                            button(text("Open").size(11))
                                .padding([5, 11])
                                .on_press(Message::OpenExternalUrl(href))
                                .style(tonal_button_style(p, true)),
                        )
                    } else {
                        text("").into()
                    }
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([8, 12])
            .style(move |_| card_style(with_alpha(fg, 0.12), 14.0))
            .into()
        }
        "link" | "oa" | "zns" => {
            let title = att.title.as_deref().unwrap_or("Link");
            let desc = att.description.as_deref().unwrap_or("");
            let domain = att.domain.as_deref().unwrap_or("");
            let href = att.href.clone().unwrap_or_default();
            let cta = att.action_label.as_deref().unwrap_or("Open");
            let mut col = column![text(title).size(13).color(fg)].spacing(4);
            if !desc.is_empty() {
                col = col.push(text(desc).size(12).color(with_alpha(fg, 0.82)));
            }
            if !domain.is_empty() {
                col = col.push(text(domain).size(11).color(with_alpha(fg, 0.65)));
            }
            if !href.is_empty() {
                col = col.push(
                    button(text(cta).size(12))
                        .padding([6, 14])
                        .on_press(Message::OpenExternalUrl(href))
                        .style(tonal_button_style(p, true)),
                );
            }
            container(col)
                .padding([8, 12])
                .style(move |_| card_style(with_alpha(fg, 0.10), 14.0))
                .into()
        }
        "contact" | "card" => {
            let name = att.title.as_deref().unwrap_or("Contact card");
            let uid = att.user_id.clone().unwrap_or_default();
            let phone = att.phone.as_deref().unwrap_or("");
            container(
                row![
                    avatar_widget(name, None, &format!("user:{uid}"), false, 36.0, app.settings.hide_avatars, &p),
                    column![
                        text(name).size(13).color(fg),
                        text(if phone.is_empty() { "Zalo Contact" } else { phone })
                            .size(11)
                            .color(with_alpha(fg, 0.72)),
                    ]
                    .spacing(2),
                    horizontal_space(),
                    if !uid.is_empty() {
                        Element::from(
                            button(text("Chat").size(11))
                                .padding([5, 11])
                                .on_press(Message::OpenUserThread {
                                    user_id: uid,
                                    name: name.to_string(),
                                })
                                .style(tonal_button_style(p, true)),
                        )
                    } else {
                        text("").into()
                    }
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([8, 12])
            .style(move |_| card_style(with_alpha(fg, 0.12), 14.0))
            .into()
        }
        "location" => {
            let title = att.title.as_deref().unwrap_or("Shared location");
            let href = att.href.clone().unwrap_or_default();
            row![
                text(format!("📍 {title}")).size(13).color(fg),
                if !href.is_empty() {
                    Element::from(
                        button(text("Map").size(11))
                            .padding([4, 10])
                            .on_press(Message::OpenExternalUrl(href))
                            .style(tonal_button_style(p, true)),
                    )
                } else {
                    text("").into()
                }
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        }
        "call" => {
            let call = att.call.as_ref();
            let video = call.is_some_and(|c| c.video);
            let missed = call.is_some_and(|c| c.missed);
            let label = match (video, missed, msg.is_self) {
                (true, true, _) => "Missed video call",
                (false, true, _) => "Missed voice call",
                (true, false, true) => "Outgoing video call",
                (true, false, false) => "Incoming video call",
                (false, false, true) => "Outgoing voice call",
                (false, false, false) => "Incoming voice call",
            };
            row![
                svg_icon(
                    if video { ICON_VIDEOCAM } else { ICON_CALL },
                    16.0,
                    if missed { p.error } else { fg },
                ),
                text(label).size(13).color(if missed { p.error } else { fg }),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        }
        "poll" => {
            if let Some(pref) = &att.poll {
                if let Some(detail) = app.polls.get(&pref.poll_id) {
                    return view_poll_card(app, detail, p);
                }
                let pid = pref.poll_id;
                return container(
                    column![
                        row![
                            svg_icon(ICON_POLL, 16.0, p.primary),
                            text(if pref.question.is_empty() {
                                "Group poll".to_string()
                            } else {
                                pref.question.clone()
                            })
                            .size(13)
                            .color(p.on_surface),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                        button(text("Load poll").size(12))
                            .padding([5, 12])
                            .on_press(Message::FetchPoll(pid))
                            .style(tonal_button_style(p, true)),
                    ]
                    .spacing(6),
                )
                .padding([10, 14])
                .style(move |_| card_style(p.surface_container_low, 16.0))
                .into();
            }
            text("[Poll]").size(13).color(fg).into()
        }
        _ => {
            let fallback = att
                .title
                .as_deref()
                .or(att.description.as_deref())
                .unwrap_or("[Attachment]");
            text(fallback).size(13).color(fg).into()
        }
    }
}

fn view_poll_card<'a>(
    app: &'a ZaloApp,
    poll: &'a PollDetail,
    p: M3Palette,
) -> Element<'a, Message> {
    let mut col = column![
        row![
            svg_icon(ICON_POLL, 18.0, p.primary),
            text(&poll.question).size(14).color(p.on_surface),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        text(format!(
            "{} votes · {}{}",
            poll.total_votes,
            if poll.closed || poll.expired {
                "Closed"
            } else {
                "Open"
            },
            if poll.anonymous { " · Anonymous" } else { "" }
        ))
        .size(11)
        .color(p.on_surface_variant),
    ]
    .spacing(8);

    for opt in &poll.options {
        let pct = if poll.total_votes > 0 {
            ((opt.votes as f32 / poll.total_votes as f32) * 100.0).round() as i32
        } else {
            0
        };
        let voted = opt.voted || poll.my_votes.contains(&opt.id);
        let opt_btn = button(
            row![
                text(if voted { "☑" } else { "☐" }).size(14).color(p.primary),
                text(&opt.text).size(13).color(p.on_surface),
                horizontal_space(),
                text(format!("{} ({pct}%)", opt.votes))
                    .size(11)
                    .color(p.on_surface_variant),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .width(Length::Fill)
        .padding([8, 12])
        .style(move |_theme, _status| {
            let bg = if voted {
                p.primary_container
            } else {
                p.surface_container_high
            };
            button::Style {
                background: Some(iced::Background::Color(bg)),
                text_color: p.on_surface,
                border: Border {
                    radius: 12.0.into(),
                    width: if voted { 1.5 } else { 0.0 },
                    color: if voted { p.primary } else { Color::TRANSPARENT },
                },
                ..Default::default()
            }
        });

        let opt_btn = if poll.can_vote && !poll.closed && !poll.expired {
            opt_btn.on_press(Message::VotePollOption {
                poll_id: poll.poll_id,
                option_id: opt.id,
            })
        } else {
            opt_btn
        };
        col = col.push(opt_btn);
    }

    if poll.can_add_options && !poll.closed && !poll.expired {
        let draft = app
            .poll_new_option
            .get(&poll.poll_id)
            .cloned()
            .unwrap_or_default();
        let pid = poll.poll_id;
        col = col.push(
            row![
                text_input("Add option…", &draft)
                    .on_input(move |v| Message::PollNewOptionChanged { poll_id: pid, text: v })
                    .on_submit(Message::AddPollOption(pid))
                    .padding([6, 10])
                    .size(12)
                    .style(pill_input_style(p, 12.0)),
                button(text("Add").size(12))
                    .padding([6, 12])
                    .on_press(Message::AddPollOption(pid))
                    .style(tonal_button_style(p, true)),
            ]
            .spacing(6),
        );
    }

    if poll.can_close && !poll.closed {
        col = col.push(
            button(text("Close poll").size(11))
                .padding([5, 12])
                .on_press(Message::LockPoll(poll.poll_id))
                .style(outlined_button_style(p)),
        );
    }

    container(col)
        .padding([12, 14])
        .width(Length::Fixed(310.0))
        .style(move |_| bordered_card_style(p.surface_container_low, p.outline_variant, 1.0, 18.0))
        .into()
}

fn view_composer<'a>(
    app: &'a ZaloApp,
    thread: &'a ThreadSummary,
    p: M3Palette,
) -> Element<'a, Message> {
    let key = thread.key();
    let is_group = thread.kind == "group";
    let mut stack_col = column![horizontal_rule(1)].spacing(0);

    // Reply quote preview
    if let Some(reply) = &app.reply_to {
        stack_col = stack_col.push(
            container(
                row![
                    svg_icon(ICON_REPLY, 16.0, p.primary),
                    column![
                        text(format!(
                            "Replying to {}",
                            if reply.is_self {
                                "yourself"
                            } else {
                                &reply.from_name
                            }
                        ))
                        .size(11)
                        .color(p.primary),
                        text(if reply.text.is_empty() {
                            "[Attachment]"
                        } else {
                            &reply.text
                        })
                        .size(12)
                        .color(p.on_surface_variant),
                    ]
                    .spacing(1),
                    horizontal_space(),
                    button(svg_icon(ICON_CLOSE, 16.0, p.on_surface_variant))
                        .padding(4)
                        .on_press(Message::CancelReply)
                        .style(icon_button_style(p, None)),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([8, 16])
            .width(Length::Fill)
            .style(move |_| card_style(p.surface_container_low, 0.0)),
        );
    }

    // `@mention` autocomplete bar in groups
    if is_group {
        if let Some(at_pos) = app.composer_text.rfind('@') {
            let query = &app.composer_text[at_pos + 1..];
            if !query.contains(' ') {
                let qf = fold_for_search(query);
                if let Some(info) = app.thread_info.get(&key) {
                    let matches: Vec<_> = info
                        .members
                        .iter()
                        .filter(|m| qf.is_empty() || fold_for_search(&m.name).contains(&qf))
                        .take(6)
                        .collect();
                    if !matches.is_empty() {
                        let mut mrow = row![].spacing(6);
                        for m in matches {
                            mrow = mrow.push(pill_chip(
                                format!("@{}", m.name),
                                false,
                                Message::InsertMention {
                                    name: m.name.clone(),
                                },
                                p,
                            ));
                        }
                        stack_col = stack_col.push(
                            container(mrow)
                                .padding([6, 16])
                                .width(Length::Fill)
                                .style(move |_| card_style(p.surface_container_low, 0.0)),
                        );
                    }
                }
            }
        }
    }

    // `/` Quick replies popup
    if app.settings.quick_replies_enabled && app.composer_text.starts_with('/') {
        let q = app.composer_text.trim_start_matches('/').to_ascii_lowercase();
        let templates: Vec<_> = app
            .settings
            .quick_replies
            .iter()
            .filter(|t| q.is_empty() || t.shortcut.to_ascii_lowercase().contains(&q))
            .take(5)
            .collect();
        if !templates.is_empty() {
            let mut qcol = column![].spacing(4);
            for tpl in templates {
                qcol = qcol.push(
                    button(
                        row![
                            text(format!("/{}", tpl.shortcut)).size(12).color(p.primary),
                            text(&tpl.text).size(12).color(p.on_surface_variant),
                        ]
                        .spacing(8),
                    )
                    .padding([6, 10])
                    .width(Length::Fill)
                    .on_press(Message::ApplyQuickReply(tpl.text.clone()))
                    .style(icon_button_style(p, Some(p.surface_container_high))),
                );
            }
            stack_col = stack_col.push(
                container(qcol)
                    .padding([8, 16])
                    .width(Length::Fill)
                    .style(move |_| card_style(p.surface_container_low, 0.0)),
            );
        }
    }

    // Expandable Composer Panels (Attachments / Stickers / Emoji / Contact Card)
    match app.composer_panel {
        ComposerPanel::None => {}
        ComposerPanel::Attachments => {
            let mut panel = row![
                button(
                    row![
                        svg_icon(ICON_PHOTO, 16.0, p.on_primary_container),
                        text("Photo / Video / File").size(12),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center)
                )
                .padding([8, 14])
                .on_press(Message::PickAttachmentFile)
                .style(tonal_button_style(p, true)),
                button(text("Contact card").size(12))
                    .padding([8, 14])
                    .on_press(Message::SetComposerPanel(ComposerPanel::ContactCard))
                    .style(tonal_button_style(p, false)),
            ]
            .spacing(8);

            if is_group {
                panel = panel.push(
                    button(
                        row![
                            svg_icon(ICON_POLL, 16.0, p.on_secondary_container),
                            text("Create poll").size(12),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    )
                    .padding([8, 14])
                    .on_press(Message::OpenCreatePollModal)
                    .style(tonal_button_style(p, false)),
                );
            }
            if app.settings.scheduled_enabled {
                panel = panel.push(
                    button(
                        row![
                            svg_icon(ICON_SCHEDULE, 16.0, p.on_secondary_container),
                            text("Schedule send").size(12),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    )
                    .padding([8, 14])
                    .on_press(Message::OpenScheduleModal)
                    .style(tonal_button_style(p, false)),
                );
            }
            stack_col = stack_col.push(
                container(panel)
                    .padding([10, 16])
                    .width(Length::Fill)
                    .style(move |_| card_style(p.surface_container_low, 0.0)),
            );
        }
        ComposerPanel::ContactCard => {
            let mut crow = row![].spacing(6);
            for f in app.friends.iter().take(12) {
                crow = crow.push(pill_chip(
                    f.name.clone(),
                    false,
                    Message::SendContactCard {
                        tref: thread.thread_ref(),
                        user_id: f.id.clone(),
                    },
                    p,
                ));
            }
            stack_col = stack_col.push(
                container(
                    column![
                        text("Send a contact card").size(12).color(p.on_surface_variant),
                        scrollable(crow)
                            .direction(scrollable::Direction::Horizontal(
                                scrollable::Scrollbar::new().width(3).scroller_width(3),
                            ))
                            .style(m3_scrollable_style(p)),
                    ]
                    .spacing(6),
                )
                .padding([10, 16])
                .width(Length::Fill)
                .style(move |_| card_style(p.surface_container_low, 0.0)),
            );
        }
        ComposerPanel::Stickers => {
            let mut scol = column![
                row![
                    text_input("Search Zalo stickers…", &app.sticker_query)
                        .on_input(Message::StickerSearchChanged)
                        .on_submit(Message::SearchStickers)
                        .padding([7, 12])
                        .size(12)
                        .style(pill_input_style(p, 16.0)),
                    button(text("Search").size(12))
                        .padding([7, 14])
                        .on_press(Message::SearchStickers)
                        .style(tonal_button_style(p, true)),
                ]
                .spacing(6),
            ]
            .spacing(8);

            let stickers_to_show: Vec<_> = if !app.sticker_results.is_empty() {
                app.sticker_results.iter().take(12).collect()
            } else {
                app.settings.favorite_stickers.iter().take(12).collect()
            };

            if !stickers_to_show.is_empty() {
                let mut grid = row![].spacing(8);
                for st in stickers_to_show {
                    let preview: Element<'_, Message> = if let Some(bytes) = app.image_cache.get(&st.url) {
                        image::Image::new(image::Handle::from_bytes(bytes.clone()))
                            .width(Length::Fixed(56.0))
                            .height(Length::Fixed(56.0))
                            .content_fit(iced::ContentFit::Contain)
                            .into()
                    } else {
                        container(text(format!("#{}", st.id)).size(10).color(p.on_surface_variant))
                            .width(Length::Fixed(56.0))
                            .height(Length::Fixed(56.0))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center)
                            .style(move |_| card_style(p.surface_container_high, 10.0))
                            .into()
                    };
                    grid = grid.push(
                        button(preview)
                            .padding(4)
                            .on_press(Message::SendSticker {
                                tref: thread.thread_ref(),
                                sticker: st.clone(),
                            })
                            .style(icon_button_style(p, None)),
                    );
                }
                scol = scol.push(
                    scrollable(grid)
                        .direction(scrollable::Direction::Horizontal(
                            scrollable::Scrollbar::new().width(3).scroller_width(3),
                        ))
                        .style(m3_scrollable_style(p)),
                );
            } else {
                scol = scol.push(
                    text("Type a keyword (e.g. hi, love, haha) and press Search.")
                        .size(12)
                        .color(p.on_surface_variant),
                );
            }
            stack_col = stack_col.push(
                container(scol)
                    .padding([10, 16])
                    .width(Length::Fill)
                    .style(move |_| card_style(p.surface_container_low, 0.0)),
            );
        }
        ComposerPanel::Emoji => {
            let mut erow = row![].spacing(4);
            for em in QUICK_EMOJIS {
                erow = erow.push(
                    button(text(em).size(18))
                        .padding([4, 6])
                        .on_press(Message::AppendEmoji(em.to_string()))
                        .style(icon_button_style(p, None)),
                );
            }
            stack_col = stack_col.push(
                container(
                    scrollable(erow)
                        .direction(scrollable::Direction::Horizontal(
                            scrollable::Scrollbar::new().width(3).scroller_width(3),
                        ))
                        .style(m3_scrollable_style(p)),
                )
                .padding([8, 16])
                .width(Length::Fill)
                .style(move |_| card_style(p.surface_container_low, 0.0)),
            );
        }
    }

    // Main Composer Row
    let has_text = !app.composer_text.trim().is_empty();
    let voice_btn = if app.recording_voice {
        let dur = ((now_ms() - app.recording_started_ms).max(0) / 1000) as u64;
        button(
            row![
                svg_icon(ICON_MIC, 18.0, hex(0xFFFFFF)),
                text(format!("Send {}", format_duration_secs(dur)))
                    .size(12)
                    .color(hex(0xFFFFFF)),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([10, 14])
        .on_press(Message::ToggleVoiceRecording)
        .style(danger_pill_button_style(p))
    } else {
        button(svg_icon(ICON_MIC, 19.0, p.on_surface_variant))
            .padding(9)
            .on_press(Message::ToggleVoiceRecording)
            .style(icon_button_style(p, Some(p.surface_container_high)))
    };

    let composer_row = row![
        button(svg_icon(ICON_ADD, 20.0, p.on_surface_variant))
            .padding(9)
            .on_press(Message::ToggleComposerPanel(ComposerPanel::Attachments))
            .style(icon_button_style(
                p,
                if matches!(app.composer_panel, ComposerPanel::Attachments) {
                    Some(p.primary_container)
                } else {
                    Some(p.surface_container_high)
                },
            )),
        button(svg_icon(ICON_STICKER, 19.0, p.on_surface_variant))
            .padding(9)
            .on_press(Message::ToggleComposerPanel(ComposerPanel::Stickers))
            .style(icon_button_style(
                p,
                if matches!(app.composer_panel, ComposerPanel::Stickers) {
                    Some(p.primary_container)
                } else {
                    None
                },
            )),
        button(svg_icon(ICON_EMOJI, 19.0, p.on_surface_variant))
            .padding(9)
            .on_press(Message::ToggleComposerPanel(ComposerPanel::Emoji))
            .style(icon_button_style(
                p,
                if matches!(app.composer_panel, ComposerPanel::Emoji) {
                    Some(p.primary_container)
                } else {
                    None
                },
            )),
        text_input("Message… (Enter to send, Ctrl+V pastes image)", &app.composer_text)
            .on_input(Message::ComposerTextChanged)
            .on_submit(Message::SendMessage)
            .padding([10, 16])
            .size(14)
            .style(pill_input_style(p, 24.0)),
        if has_text {
            button(svg_icon(ICON_SEND, 19.0, p.on_primary))
                .padding([10, 14])
                .on_press(Message::SendMessage)
                .style(pill_button_style(p))
        } else {
            voice_btn
        },
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    stack_col = stack_col.push(
        container(composer_row)
            .padding(Padding::from([10, 14]))
            .width(Length::Fill)
            .style(move |_| card_style(p.surface, 0.0)),
    );

    stack_col.into()
}
