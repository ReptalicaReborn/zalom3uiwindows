//! Left pane Thread List (`340px` on desktop, full width when `< 700px`):
//! - Header: own avatar (opens Settings), bold `Zalỏ` title, Contacts button with pending badge,
//!   Search button (`Ctrl+K`), Saved Messages / Mark All Read / Join Group Link quick actions.
//! - Reconnect / Kicked / Paused slim status banner.
//! - Connected Pill Filter Bar (`All`, `Unread (N)`, `Groups`) + Zalo Label filter chips.
//! - Pinned section, Hidden chats / Official accounts collapsible row, Message Requests collapsible row,
//!   VIP stars, live `"typing…"`, `Draft:` snippet, delivery checkmarks, unread & `@` badges,
//!   inline per-row action menu (Pin, Mute, Read/Unread, Hide, Move to main, Delete).
//! - Global search across chats, private notes, contacts, and server `GET /api/search` hits with Vietnamese diacritic folding!
//! - Expressive bottom-right FAB (`20px` rounded or `SoftBurst` in 4x faster mode) for New Chat.

use iced::widget::{
    button, column, container, horizontal_rule, horizontal_space, row, scrollable, stack, text,
    text_input,
};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::models::{DeliveryState, ThreadSummary};
use crate::ui::icons::{
    delivery_icon_svg, soft_burst_svg, svg_icon, svg_raw, ICON_ADD, ICON_BOOKMARK, ICON_CHECK,
    ICON_CLOSE, ICON_MORE_VERT, ICON_MUTE, ICON_PEOPLE, ICON_PIN, ICON_SEARCH, ICON_STAR,
};
use crate::ui::theme::{
    card_style, hex, icon_button_style, list_row_button_style, m3_scrollable_style,
    pill_button_style, pill_input_style, tonal_button_style, M3Palette,
};
use crate::ui::widgets::{
    avatar_widget, connected_button_group, count_badge, pill_chip, section_header,
};
use crate::ui::{ContactsTab, Message, ThreadFilter, ZaloApp};
use crate::utils::{fold_for_search, format_thread_time, now_ms};

pub fn view_thread_list<'a>(
    app: &'a ZaloApp,
    palette: M3Palette,
    full_width: bool,
) -> Element<'a, Message> {
    let p = palette;
    let now = now_ms();

    // Header: own avatar (opens Settings), bold Zalỏ title, Contacts + pending badge, Search, Quick actions
    let own_name = app.status.own_name.as_deref().unwrap_or("Me");
    let own_avatar = app
        .status
        .own_avatar
        .as_deref()
        .and_then(|u| app.image_cache.get(u).map(Vec::as_slice));
    let own_key = format!("user:{}", app.status.own_id.as_deref().unwrap_or("self"));

    let pending_req_count = app.friend_requests.len();
    let contacts_btn_content: Element<'_, Message> = if pending_req_count > 0 {
        row![
            svg_icon(ICON_PEOPLE, 20.0, p.on_surface),
            count_badge(pending_req_count.to_string(), p.error, p.on_error),
        ]
        .spacing(3)
        .align_y(Alignment::Center)
        .into()
    } else {
        svg_icon(ICON_PEOPLE, 20.0, p.on_surface).into()
    };

    let mut header_row = row![
        button(avatar_widget(
            own_name,
            own_avatar,
            &own_key,
            false,
            34.0,
            app.settings.hide_avatars,
            &p,
        ))
        .padding(2)
        .on_press(Message::OpenSettings(true))
        .style(icon_button_style(p, None)),
        text("Zalỏ").size(22).color(p.on_surface),
        horizontal_space(),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    if app.settings.saved_messages_enabled {
        header_row = header_row.push(
            button(svg_icon(ICON_BOOKMARK, 18.0, p.on_surface_variant))
                .padding(7)
                .on_press(Message::OpenSavedMessages)
                .style(icon_button_style(p, None)),
        );
    }

    header_row = header_row
        .push(
            button(contacts_btn_content)
                .padding(7)
                .on_press(Message::OpenContacts(ContactsTab::Friends))
                .style(icon_button_style(p, None)),
        )
        .push(
            button(svg_icon(
                if app.search_open { ICON_CLOSE } else { ICON_SEARCH },
                20.0,
                p.on_surface,
            ))
            .padding(7)
            .on_press(Message::ToggleGlobalSearch)
            .style(icon_button_style(p, None)),
        );

    let header = container(header_row).padding(Padding::from([12, 14]));

    // Quick utility strip (Mark all read / Join group link)
    let unread_total: i32 = app.threads.iter().map(|t| t.unread.max(0)).sum();
    let quick_strip = row![
        button(
            row![
                svg_icon(ICON_CHECK, 13.0, p.on_surface_variant),
                text("Mark all read").size(11).color(p.on_surface_variant),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([4, 9])
        .on_press(Message::MarkAllRead)
        .style(icon_button_style(p, Some(p.surface_container_low))),
        button(text("Join link").size(11).color(p.on_surface_variant))
            .padding([4, 9])
            .on_press(Message::OpenContacts(ContactsTab::JoinLink))
            .style(icon_button_style(p, Some(p.surface_container_low))),
        horizontal_space(),
    ]
    .spacing(6)
    .padding(Padding {
        top: 0.0,
        right: 14.0,
        bottom: 6.0,
        left: 14.0,
    });

    let mut top_col = column![header, quick_strip];

    // Slim status banner for disconnected / paused / error
    if app.status.state == "disconnected" {
        top_col = top_col.push(
            container(
                row![
                    text("Reconnecting to Zalo…")
                        .size(12)
                        .color(p.on_error_container),
                    horizontal_space(),
                    button(text("Retry").size(11))
                        .padding([3, 10])
                        .on_press(Message::RetryConnection)
                        .style(tonal_button_style(p, true)),
                ]
                .align_y(Alignment::Center),
            )
            .padding([7, 14])
            .width(Length::Fill)
            .style(move |_| card_style(p.error_container, 0.0)),
        );
    } else if app.status.is_paused() {
        top_col = top_col.push(
            container(
                row![
                    text("Listener paused")
                        .size(12)
                        .color(p.on_secondary_container),
                    horizontal_space(),
                    button(text("Resume").size(11))
                        .padding([3, 10])
                        .on_press(Message::ResumeListener)
                        .style(pill_button_style(p)),
                ]
                .align_y(Alignment::Center),
            )
            .padding([7, 14])
            .width(Length::Fill)
            .style(move |_| card_style(p.secondary_container, 0.0)),
        );
    }

    // Global Search Pill (when search_open)
    if app.search_open {
        let search_bar = container(
            row![
                text_input("Search chats, notes, contacts, messages… (Ctrl+K)", &app.search_query)
                    .on_input(Message::GlobalSearchChanged)
                    .padding([9, 14])
                    .size(13)
                    .style(pill_input_style(p, 24.0)),
            ]
            .spacing(6),
        )
        .padding(Padding::from([4, 14]));
        top_col = top_col.push(search_bar);
    }

    // Connected Pill Filter Bar (`All`, `Unread (N)`, `Groups`)
    let unread_label = if unread_total > 0 {
        format!("Unread ({unread_total})")
    } else {
        "Unread".to_string()
    };
    let filter_bar = container(connected_button_group(
        vec![
            (
                "All".to_string(),
                app.filter == ThreadFilter::All,
                Message::SetThreadFilter(ThreadFilter::All),
            ),
            (
                unread_label,
                app.filter == ThreadFilter::Unread,
                Message::SetThreadFilter(ThreadFilter::Unread),
            ),
            (
                "Groups".to_string(),
                app.filter == ThreadFilter::Groups,
                Message::SetThreadFilter(ThreadFilter::Groups),
            ),
        ],
        p,
    ))
    .padding(Padding::from([6, 14]));
    top_col = top_col.push(filter_bar);

    // Optional Zalo Label filter chips
    if app.settings.labels_enabled && !app.labels.is_empty() {
        let mut lbl_row = row![pill_chip(
            "All labels".to_string(),
            app.active_label_id.is_none(),
            Message::SelectLabelFilter(None),
            p,
        )]
        .spacing(6);
        for lbl in &app.labels {
            lbl_row = lbl_row.push(pill_chip(
                format!("{} {}", lbl.emoji, lbl.text),
                app.active_label_id == Some(lbl.id),
                Message::SelectLabelFilter(Some(lbl.id)),
                p,
            ));
        }
        top_col = top_col.push(
            scrollable(container(lbl_row).padding(Padding::from([2, 14])))
                .direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::new().width(3).scroller_width(3),
                ))
                .style(m3_scrollable_style(p)),
        );
    }

    // Main Thread List or Search Results
    let mut list_col = column![].spacing(2).padding(Padding {
        top: 4.0,
        right: 8.0,
        bottom: 84.0,
        left: 8.0,
    });

    let q_folded = fold_for_search(app.search_query.trim());
    if app.search_open && !q_folded.is_empty() {
        // 1. Matching chats & private notes
        let matching_threads: Vec<&ThreadSummary> = app
            .threads
            .iter()
            .filter(|t| {
                let name_match = fold_for_search(&t.name).contains(&q_folded);
                let note_match = app
                    .settings
                    .chat_notes
                    .get(&t.key())
                    .is_some_and(|n| fold_for_search(n).contains(&q_folded));
                name_match || note_match
            })
            .collect();

        if !matching_threads.is_empty() {
            list_col = list_col.push(section_header("Chats & notes", &p));
            for t in matching_threads {
                list_col = list_col.push(view_thread_row(app, t, now, p, false));
            }
        }

        // 2. Matching contacts
        let matching_friends: Vec<_> = app
            .friends
            .iter()
            .filter(|f| fold_for_search(&f.name).contains(&q_folded))
            .take(10)
            .collect();
        if !matching_friends.is_empty() {
            list_col = list_col.push(section_header("Contacts", &p));
            for f in matching_friends {
                let fid = f.id.clone();
                let fname = f.name.clone();
                let fav = app.image_cache.get(&f.avatar).map(Vec::as_slice);
                list_col = list_col.push(
                    button(
                        row![
                            avatar_widget(
                                &f.name,
                                fav,
                                &format!("user:{}", f.id),
                                false,
                                36.0,
                                app.settings.hide_avatars,
                                &p,
                            ),
                            text(&f.name).size(14).color(p.on_surface),
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([8, 10])
                    .on_press(Message::OpenUserThread {
                        user_id: fid,
                        name: fname,
                    })
                    .style(list_row_button_style(p, false, 16.0)),
                );
            }
        }

        // 3. Server message search hits (`GET /api/search`)
        if !app.search_hits.is_empty() {
            list_col = list_col.push(section_header("Messages", &p));
            for hit in &app.search_hits {
                let tref = crate::models::ThreadRef::new(
                    hit.thread_kind.clone(),
                    hit.thread_id.clone(),
                );
                let title = if hit.thread_name.is_empty() {
                    hit.thread_id.clone()
                } else {
                    hit.thread_name.clone()
                };
                list_col = list_col.push(
                    button(
                        column![
                            row![
                                text(title).size(13).color(p.on_surface),
                                horizontal_space(),
                                text(format_thread_time(hit.message.ts, now))
                                    .size(11)
                                    .color(p.on_surface_variant),
                            ]
                            .align_y(Alignment::Center),
                            text(&hit.message.text)
                                .size(12)
                                .color(p.on_surface_variant),
                        ]
                        .spacing(3),
                    )
                    .width(Length::Fill)
                    .padding([8, 12])
                    .on_press(Message::SelectThread(tref))
                    .style(list_row_button_style(p, false, 16.0)),
                );
            }
        }

        if list_col_is_empty_search(app, &q_folded) {
            list_col = list_col.push(
                container(
                    text("No matching chats, contacts, or messages.")
                        .size(13)
                        .color(p.on_surface_variant),
                )
                .padding(24)
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        }
    } else {
        // Partition threads into: Pinned, Normal, Hidden/OA, Message Requests
        let friend_ids: std::collections::HashSet<&str> =
            app.friends.iter().map(|f| f.id.as_str()).collect();
        let active_label = app
            .active_label_id
            .and_then(|id| app.labels.iter().find(|l| l.id == id));

        let matches_filters = |t: &ThreadSummary| -> bool {
            match app.filter {
                ThreadFilter::All => {}
                ThreadFilter::Unread => {
                    if t.unread <= 0 {
                        return false;
                    }
                }
                ThreadFilter::Groups => {
                    if t.kind != "group" {
                        return false;
                    }
                }
            }
            if let Some(lbl) = active_label {
                if !lbl.conversations.contains(&t.id) && !lbl.conversations.contains(&t.key()) {
                    return false;
                }
            }
            true
        };

        let mut pinned = Vec::new();
        let mut main_threads = Vec::new();
        let mut hidden_threads = Vec::new();
        let mut request_threads = Vec::new();

        for t in &app.threads {
            if !matches_filters(t) {
                continue;
            }
            let key = t.key();
            let is_hidden = app.settings.hidden_chats.contains(&key)
                || (app.settings.hide_official_accounts && t.is_official_account);
            if is_hidden {
                hidden_threads.push(t);
                continue;
            }
            let is_request = app.settings.message_requests_enabled
                && t.kind == "user"
                && !t.is_official_account
                && !friend_ids.is_empty()
                && !friend_ids.contains(t.id.as_str())
                && !app.settings.moved_to_main.contains(&key);
            if is_request {
                request_threads.push(t);
                continue;
            }
            if t.pinned {
                pinned.push(t);
            } else {
                main_threads.push(t);
            }
        }

        if !pinned.is_empty() {
            list_col = list_col.push(section_header("Pinned", &p));
            for t in pinned {
                list_col = list_col.push(view_thread_row(app, t, now, p, false));
            }
        }

        if !main_threads.is_empty() {
            if app.threads.iter().any(|t| t.pinned) {
                list_col = list_col.push(section_header("Recent", &p));
            }
            for t in main_threads {
                list_col = list_col.push(view_thread_row(app, t, now, p, false));
            }
        }

        // Collapsible Message Requests section
        if !request_threads.is_empty() {
            let hdr = button(
                row![
                    text(format!("Message requests ({})", request_threads.len()))
                        .size(13)
                        .color(p.primary),
                    horizontal_space(),
                    text(if app.requests_expanded { "▲" } else { "▼" })
                        .size(11)
                        .color(p.on_surface_variant),
                ]
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([10, 12])
            .on_press(Message::ToggleRequestsSection)
            .style(list_row_button_style(p, false, 14.0));
            list_col = list_col.push(hdr);
            if app.requests_expanded {
                for t in request_threads {
                    list_col = list_col.push(view_thread_row(app, t, now, p, true));
                }
            }
        }

        // Collapsible Hidden / Official Accounts section
        if !hidden_threads.is_empty() {
            let hdr = button(
                row![
                    text(format!("Hidden & official accounts ({})", hidden_threads.len()))
                        .size(13)
                        .color(p.on_surface_variant),
                    horizontal_space(),
                    text(if app.hidden_expanded { "▲" } else { "▼" })
                        .size(11)
                        .color(p.on_surface_variant),
                ]
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([10, 12])
            .on_press(Message::ToggleHiddenSection)
            .style(list_row_button_style(p, false, 14.0));
            list_col = list_col.push(hdr);
            if app.hidden_expanded {
                for t in hidden_threads {
                    list_col = list_col.push(view_thread_row(app, t, now, p, false));
                }
            }
        }

        if app.threads.is_empty() {
            list_col = list_col.push(
                container(
                    column![
                        text("No conversations yet").size(15).color(p.on_surface),
                        text("Tap + below to start chatting with friends.")
                            .size(12)
                            .color(p.on_surface_variant),
                    ]
                    .spacing(4)
                    .align_x(Alignment::Center),
                )
                .padding(32)
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        }
    }

    let list_scroll = scrollable(list_col)
        .height(Length::Fill)
        .style(m3_scrollable_style(p));

    // Expressive bottom-right FAB (`20px` rounded or `SoftBurst` in 4x faster mode!)
    let fab: Element<'_, Message> = if p.ultra_expressive {
        let burst = stack![
            svg_raw(soft_burst_svg(p.primary_container), 72.0, 72.0),
            container(svg_icon(ICON_ADD, 30.0, p.on_primary_container))
                .width(Length::Fixed(72.0))
                .height(Length::Fixed(72.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        ]
        .width(Length::Fixed(72.0))
        .height(Length::Fixed(72.0));
        button(burst)
            .padding(0)
            .on_press(Message::OpenContacts(ContactsTab::Friends))
            .style(icon_button_style(p, None))
            .into()
    } else {
        button(
            row![
                svg_icon(ICON_ADD, 22.0, p.on_primary_container),
                text("New").size(13).color(p.on_primary_container),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([13, 18])
        .on_press(Message::OpenContacts(ContactsTab::Friends))
        .style(move |_theme, status| {
            let mut st = tonal_button_style(p, true)(_theme, status);
            st.border.radius = 20.0.into();
            st.shadow = iced::Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.22),
                offset: iced::Vector::new(0.0, 4.0),
                blur_radius: 12.0,
            };
            st
        })
        .into()
    };

    let fab_overlay = container(fab)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::End)
        .align_y(Alignment::End)
        .padding(16);

    let pane_body = stack![
        column![top_col, horizontal_rule(1), list_scroll]
            .width(Length::Fill)
            .height(Length::Fill),
        fab_overlay,
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    container(pane_body)
        .width(if full_width {
            Length::Fill
        } else {
            Length::Fixed(340.0)
        })
        .height(Length::Fill)
        .style(move |_| card_style(p.surface, 0.0))
        .into()
}

fn list_col_is_empty_search(app: &ZaloApp, q_folded: &str) -> bool {
    let any_thread = app.threads.iter().any(|t| {
        fold_for_search(&t.name).contains(q_folded)
            || app
                .settings
                .chat_notes
                .get(&t.key())
                .is_some_and(|n| fold_for_search(n).contains(q_folded))
    });
    let any_friend = app
        .friends
        .iter()
        .any(|f| fold_for_search(&f.name).contains(q_folded));
    !any_thread && !any_friend && app.search_hits.is_empty()
}

fn view_thread_row<'a>(
    app: &'a ZaloApp,
    thread: &'a ThreadSummary,
    now: i64,
    p: M3Palette,
    is_request: bool,
) -> Element<'a, Message> {
    let key = thread.key();
    let tref = thread.thread_ref();
    let selected = app
        .active_thread
        .as_ref()
        .is_some_and(|a| a.key() == key);
    let is_group = thread.kind == "group";
    let is_vip = app.settings.vip_chats.contains(&key);
    let is_hidden = app.settings.hidden_chats.contains(&key);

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

    // Typing, draft, or last message snippet
    let typing_active = app
        .typing_by_thread
        .get(&key)
        .filter(|(_, ts)| now - *ts < 6_000);
    let draft = app
        .settings
        .drafts
        .get(&key)
        .filter(|d| !d.trim().is_empty());

    let (snippet_text, snippet_color) = if let Some((who, _)) = typing_active {
        let lbl = if is_group && !who.is_empty() {
            format!("{who} is typing…")
        } else {
            "typing…".to_string()
        };
        (lbl, p.primary)
    } else if let Some(d) = draft {
        (format!("Draft: {}", truncate_chars(d, 36)), p.error)
    } else if app.settings.hide_previews {
        ("Message hidden".to_string(), p.on_surface_variant)
    } else if let Some(msg) = &thread.last_message {
        let raw = if msg.recalled {
            "Message recalled".to_string()
        } else if !msg.text.is_empty() {
            msg.text.replace('\n', " ")
        } else if let Some(att) = &msg.attachment {
            match att.kind.as_deref() {
                Some("photo") => "[Photo]".to_string(),
                Some("video") => "[Video]".to_string(),
                Some("gif") => "[GIF]".to_string(),
                Some("sticker") => "[Sticker]".to_string(),
                Some("voice") => "[Voice message]".to_string(),
                Some("file") => format!("[File] {}", att.title.as_deref().unwrap_or("")),
                Some("call") => "[Call]".to_string(),
                Some("poll") => "[Poll]".to_string(),
                _ => "[Attachment]".to_string(),
            }
        } else {
            String::new()
        };
        let prefix = if msg.is_self {
            "You: ".to_string()
        } else if is_group && !msg.from_name.is_empty() {
            format!("{}: ", msg.from_name)
        } else {
            String::new()
        };
        (
            truncate_chars(&format!("{prefix}{raw}"), 40),
            p.on_surface_variant,
        )
    } else {
        (String::new(), p.on_surface_variant)
    };

    let time_str = thread
        .last_message
        .as_ref()
        .map(|m| format_thread_time(m.ts, now))
        .unwrap_or_default();

    let mut top_line = row![
        text(truncate_chars(&display_name, 22))
            .size(14)
            .color(if selected {
                p.on_secondary_container
            } else {
                p.on_surface
            }),
    ]
    .spacing(4)
    .align_y(Alignment::Center);

    if is_vip {
        top_line = top_line.push(svg_icon(ICON_STAR, 12.0, hex(0xE6C275)));
    }
    if thread.pinned {
        top_line = top_line.push(svg_icon(ICON_PIN, 12.0, p.primary));
    }
    if thread.is_muted() {
        top_line = top_line.push(svg_icon(ICON_MUTE, 12.0, p.on_surface_variant));
    }
    top_line = top_line
        .push(horizontal_space())
        .push(text(time_str).size(11).color(p.on_surface_variant));

    let mut bottom_line = row![].spacing(5).align_y(Alignment::Center);
    if let Some(last) = &thread.last_message {
        if let Some(deliv) = DeliveryState::for_message(last) {
            let bg = if selected {
                p.secondary_container
            } else {
                p.surface
            };
            let w = if deliv == DeliveryState::Sent {
                12.0
            } else {
                18.0
            };
            bottom_line = bottom_line.push(svg_raw(delivery_icon_svg(deliv, p.primary, bg), w, 12.0));
        }
    }
    bottom_line = bottom_line
        .push(text(snippet_text).size(12).color(snippet_color))
        .push(horizontal_space());

    if thread
        .last_message
        .as_ref()
        .is_some_and(|m| m.mentions_me && thread.unread > 0)
    {
        bottom_line = bottom_line.push(count_badge("@".to_string(), p.primary, p.on_primary));
    }
    if thread.unread > 0 {
        let unread_str = if thread.unread > 99 {
            "99+".to_string()
        } else {
            thread.unread.to_string()
        };
        let (bg, fg) = if thread.is_muted() {
            (p.surface_container_highest, p.on_surface_variant)
        } else {
            (p.primary, p.on_primary)
        };
        bottom_line = bottom_line.push(count_badge(unread_str, bg, fg));
    }

    let menu_open = app.thread_menu_open.as_deref() == Some(key.as_str());
    let main_row = row![
        button(
            row![
                avatar_widget(
                    &thread.name,
                    avatar_bytes,
                    &key,
                    is_group,
                    44.0,
                    app.settings.hide_avatars,
                    &p,
                ),
                column![top_line, bottom_line].spacing(3).width(Length::Fill),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([8, 10])
        .on_press(Message::SelectThread(tref.clone()))
        .style(list_row_button_style(p, selected, 18.0)),
        button(svg_icon(ICON_MORE_VERT, 16.0, p.on_surface_variant))
            .padding(6)
            .on_press(Message::ToggleThreadMenu(key.clone()))
            .style(icon_button_style(p, None)),
    ]
    .spacing(2)
    .align_y(Alignment::Center);

    if !menu_open {
        return main_row.into();
    }

    // Inline M3E quick-action strip for the thread row
    let mut actions = row![
        pill_chip(
            if thread.pinned { "Unpin" } else { "Pin" }.to_string(),
            thread.pinned,
            Message::TogglePinThread {
                tref: tref.clone(),
                pinned: !thread.pinned,
            },
            p,
        ),
        pill_chip(
            if thread.is_muted() { "Unmute" } else { "Mute" }.to_string(),
            thread.is_muted(),
            if thread.is_muted() {
                Message::MuteThread {
                    tref: tref.clone(),
                    duration: "off".to_string(),
                }
            } else {
                Message::OpenMuteModal(tref.clone())
            },
            p,
        ),
        pill_chip(
            if thread.unread > 0 { "Read" } else { "Unread" }.to_string(),
            false,
            if thread.unread > 0 {
                Message::MarkThreadRead(tref.clone())
            } else {
                Message::MarkThreadUnread(tref.clone())
            },
            p,
        ),
        pill_chip(
            if is_hidden { "Unhide" } else { "Hide" }.to_string(),
            is_hidden,
            Message::ToggleHideThread(key.clone()),
            p,
        ),
    ]
    .spacing(4);

    if is_request {
        actions = actions.push(pill_chip(
            "Move to main".to_string(),
            true,
            Message::MoveRequestToMain(key.clone()),
            p,
        ));
    }

    actions = actions.push(pill_chip(
        "Delete".to_string(),
        false,
        Message::OpenDeleteModal(tref),
        p,
    ));

    column![
        main_row,
        container(actions)
            .padding([6, 8])
            .width(Length::Fill)
            .style(move |_| card_style(p.surface_container_low, 14.0)),
    ]
    .spacing(4)
    .into()
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
