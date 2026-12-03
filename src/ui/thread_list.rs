//! Chat list pane, matching `ThreadListScreen.kt` on Android:
//! - `MediumFlexibleTopAppBar`: own avatar (opens Settings), Contacts with a request badge, Search, and an
//!   overflow menu (Mark all read, Join group by link, Saved messages, Settings), above a large bold "Zalỏ" title.
//! - `SearchTopBar` while searching (`Ctrl+K`): back arrow and a 44px pill field, with Chats / Contacts / Messages hits.
//! - Error-container status card, connected `All / Unread · N / Groups` toggle bar and label filter chips.
//! - Full-bleed 72px `ConversationRow`s (52px avatar, bold unread names, primary times, `Draft:`/typing lines,
//!   delivery checks, `@` and unread badges); the open chat is a rounded `surfaceContainerHighest` card.
//! - Right-click a chat for the Android long-press bottom sheet (Pin, Mute, Read/Unread, Hide, Delete…).
//! - "Message requests (N)" and "Hidden chats (N)" rows that switch the list, as on Android.
//! - Pencil FAB (`primaryContainer`, 20px corners), or a SoftBurst in "4x faster" mode.

use iced::widget::text::Wrapping;
use iced::widget::{
    button, column, container, horizontal_space, mouse_area, row, scrollable, stack, text_input,
    Column,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::models::{DeliveryState, ThreadSummary};
use crate::ui::icons::{
    delivery_icon_svg, soft_burst_svg, svg_icon, svg_raw, ICON_BACK, ICON_CAMPAIGN, ICON_CHAT,
    ICON_CLOSE, ICON_DELETE, ICON_DRAFTS, ICON_EDIT, ICON_EYE_OFF, ICON_MARK_UNREAD,
    ICON_MORE_VERT, ICON_MUTE, ICON_PEOPLE, ICON_PIN, ICON_PIN_OUTLINED, ICON_SEARCH, ICON_STAR,
    ICON_UNMUTE, ICON_VISIBILITY, ICON_WIFI_OFF,
};
use crate::ui::theme::{
    bare_input_style, card_style, chat_row_button_style, fab_style, icon_button_style,
    m3_scrollable_style, menu_item_button_style, with_alpha, M3Palette,
};
use crate::ui::typography::{self as ty, BOLD, MEDIUM, SEMIBOLD};
use crate::ui::widgets::{
    avatar_widget, bottom_sheet, connected_button_group, count_badge, dropdown_menu, empty_state,
    icon_btn, section_header, sheet_action_row,
};
use crate::ui::{ContactsTab, Message, ThreadFilter, ZaloApp};
use crate::utils::{fold_for_search, format_thread_time, now_ms};

/// Widget id of the search field, focused when search opens.
pub const GLOBAL_SEARCH_INPUT_ID: &str = "global-search";

/// Width of the chat list beside the open chat: about a third of the window, like `listPaneWidth` on tablets.
pub fn list_pane_width(window_width: f32) -> f32 {
    (window_width * 0.36).clamp(320.0, 440.0)
}

pub fn view_thread_list<'a>(
    app: &'a ZaloApp,
    palette: M3Palette,
    full_width: bool,
) -> Element<'a, Message> {
    let p = palette;
    let now = now_ms();
    let pane_w = if full_width {
        app.window_width.max(320.0)
    } else {
        list_pane_width(app.window_width)
    };
    // Rough character budgets so names and previews stay on one line (iced has no ellipsis).
    let name_budget = char_budget(pane_w - 32.0 - 52.0 - 14.0 - 64.0, 8.6);
    let preview_budget = char_budget(pane_w - 32.0 - 52.0 - 14.0 - 34.0, 7.2);

    let header = if app.search_open {
        search_top_bar(app, p)
    } else {
        medium_top_bar(app, p)
    };

    let mut list = column![].width(Length::Fill);
    let q_folded = fold_for_search(app.search_query.trim());

    if app.search_open && !q_folded.is_empty() {
        list = push_search_results(app, list, &q_folded, now, p, name_budget, preview_budget);
    } else {
        list = push_chat_list(app, list, now, p, name_budget, preview_budget);
    }

    // Room under the last chat so the FAB never covers it (Android adds 120dp).
    list = list.push(container(horizontal_space()).height(Length::Fixed(120.0)));

    let list_scroll = scrollable(list)
        .height(Length::Fill)
        .style(m3_scrollable_style(p));

    let mut layers: Vec<Element<'a, Message>> = vec![column![header, list_scroll]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()];

    if !app.search_open {
        layers.push(
            container(fab(p))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::End)
                .align_y(Alignment::End)
                .padding(16)
                .into(),
        );
    }

    if app.list_menu_open && !app.search_open {
        let unread_chats = app.threads.iter().filter(|t| t.unread > 0).count();
        let mut items = vec![
            ("Mark all read", unread_chats > 0, Message::MarkAllRead),
            (
                "Join group by link",
                true,
                Message::OpenContacts(ContactsTab::JoinLink),
            ),
        ];
        if app.settings.saved_messages_enabled {
            items.push(("Saved messages", true, Message::OpenSavedMessages));
        }
        items.push(("Settings", true, Message::OpenSettings(true)));
        layers.push(dropdown_menu(items, 52.0, Message::ToggleListMenu, p));
    }

    if let Some(key) = app.thread_menu_open.as_deref() {
        if let Some(thread) = app.threads.iter().find(|t| t.key() == key) {
            layers.push(thread_actions_sheet(app, thread, p));
        }
    }

    container(stack(layers).width(Length::Fill).height(Length::Fill))
        .width(if full_width {
            Length::Fill
        } else {
            Length::Fixed(pane_w)
        })
        .height(Length::Fill)
        .style(move |_| card_style(p.background, 0.0))
        .into()
}

fn char_budget(width_px: f32, px_per_char: f32) -> usize {
    ((width_px / px_per_char).floor() as usize).clamp(8, 80)
}

/// `MediumFlexibleTopAppBar` (expanded): a 64px action row, then the headline title.
fn medium_top_bar<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let own_name = app.status.own_name.as_deref().unwrap_or("Me");
    let own_avatar = app
        .status
        .own_avatar
        .as_deref()
        .and_then(|u| app.image_cache.get(u).map(Vec::as_slice));
    let own_key = app
        .status
        .own_id
        .clone()
        .unwrap_or_else(|| "me".to_string());

    let avatar_btn = button(avatar_widget(
        own_name,
        own_avatar,
        &own_key,
        false,
        32.0,
        app.settings.hide_avatars,
        &p,
    ))
    .padding(4)
    .on_press(Message::OpenSettings(true))
    .style(icon_button_style(p, None));

    // Contacts with a `BadgedBox` for waiting friend requests.
    let pending = app.friend_requests.len();
    let people_icon = container(svg_icon(ICON_PEOPLE, 24.0, p.on_surface_variant))
        .width(Length::Fixed(40.0))
        .height(Length::Fixed(40.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);
    let contacts_content: Element<'a, Message> = if pending > 0 {
        let badge = container(
            ty::label_small(if pending > 99 {
                "99+".to_string()
            } else {
                pending.to_string()
            })
            .color(p.on_error),
        )
        .padding([0, 4])
        .height(Length::Fixed(16.0))
        .align_y(Alignment::Center)
        .style(move |_| card_style(p.error, 999.0));
        stack![
            people_icon,
            container(badge)
                .width(Length::Fixed(40.0))
                .height(Length::Fixed(40.0))
                .align_x(Alignment::End)
                .align_y(Alignment::Start)
                .padding(Padding {
                    top: 3.0,
                    right: 2.0,
                    bottom: 0.0,
                    left: 0.0,
                }),
        ]
        .into()
    } else {
        people_icon.into()
    };
    let contacts_btn = button(contacts_content)
        .padding(0)
        .on_press(Message::OpenContacts(ContactsTab::Friends))
        .style(icon_button_style(p, None));

    let more_bg = if app.list_menu_open {
        Some(with_alpha(p.on_surface, 0.10))
    } else {
        None
    };
    let more_btn = button(svg_icon(ICON_MORE_VERT, 24.0, p.on_surface_variant))
        .padding(8)
        .on_press(Message::ToggleListMenu)
        .style(icon_button_style(p, more_bg));

    let action_row = row![
        avatar_btn,
        horizontal_space(),
        contacts_btn,
        icon_btn(ICON_SEARCH, p.on_surface_variant, Message::ToggleGlobalSearch, p),
        more_btn,
    ]
    .spacing(4)
    .align_y(Alignment::Center)
    .height(Length::Fixed(64.0))
    .padding([0, 4]);

    let title = container(ty::headline_medium("Zalỏ").color(p.on_surface)).padding(Padding {
        top: 0.0,
        right: 16.0,
        bottom: 12.0,
        left: 16.0,
    });

    column![action_row, title].width(Length::Fill).into()
}

/// `SearchTopBar`: back arrow and a 44px pill field in `surfaceContainerHigh`.
fn search_top_bar<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let mut field_row = row![text_input("Search", &app.search_query)
        .id(text_input::Id::new(GLOBAL_SEARCH_INPUT_ID))
        .on_input(Message::GlobalSearchChanged)
        .size(15.5)
        .padding([0, 0])
        .style(bare_input_style(p))]
    .align_y(Alignment::Center)
    .height(Length::Fill);
    if !app.search_query.is_empty() {
        field_row = field_row.push(icon_btn(
            ICON_CLOSE,
            p.on_surface_variant,
            Message::GlobalSearchChanged(String::new()),
            p,
        ));
    }
    let pill = container(field_row)
        .width(Length::Fill)
        .height(Length::Fixed(44.0))
        .padding(Padding {
            top: 0.0,
            right: 2.0,
            bottom: 0.0,
            left: 16.0,
        })
        .style(move |_| card_style(p.surface_container_high, 999.0));

    row![
        icon_btn(ICON_BACK, p.on_surface, Message::ToggleGlobalSearch, p),
        pill,
    ]
    .spacing(4)
    .align_y(Alignment::Center)
    .height(Length::Fixed(64.0))
    .padding(Padding {
        top: 0.0,
        right: 12.0,
        bottom: 0.0,
        left: 4.0,
    })
    .into()
}

fn push_chat_list<'a>(
    app: &'a ZaloApp,
    mut list: Column<'a, Message>,
    now: i64,
    p: M3Palette,
    name_budget: usize,
    preview_budget: usize,
) -> Column<'a, Message> {
    if app.status.state == "disconnected" {
        list = list.push(status_banner(
            "Can't reach Zalo. Reconnecting…",
            ICON_WIFI_OFF,
            Some(("Reconnect", Message::RetryConnection)),
            p.error_container,
            p.on_error_container,
            p,
        ));
    } else if app.status.is_paused() {
        list = list.push(status_banner(
            "Listener paused. New messages won't arrive.",
            ICON_WIFI_OFF,
            Some(("Resume", Message::ResumeListener)),
            p.surface_container_high,
            p.on_surface,
            p,
        ));
    }

    // Partition: pinned / main / hidden (OA + hidden by hand) / message requests.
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
    let mut unread_chats = 0usize;
    let mut conversations = 0usize;
    for t in &app.threads {
        let key = t.key();
        // Like Android, the list shows conversations; contacts never messaged are under search.
        let has_draft = app
            .settings
            .drafts
            .get(&key)
            .is_some_and(|d| !d.trim().is_empty());
        if t.last_message.is_none() && !t.pinned && t.unread <= 0 && !has_draft {
            continue;
        }
        conversations += 1;
        let is_hidden = app.settings.hidden_chats.contains(&key)
            || (app.settings.hide_official_accounts && t.is_official_account);
        let is_request = !is_hidden
            && app.settings.message_requests_enabled
            && t.kind == "user"
            && !t.is_official_account
            && !friend_ids.is_empty()
            && !friend_ids.contains(t.id.as_str())
            && !app.settings.moved_to_main.contains(&key);
        if !is_hidden && !is_request && t.unread > 0 {
            unread_chats += 1;
        }
        if !matches_filters(t) {
            continue;
        }
        if is_hidden {
            hidden_threads.push(t);
        } else if is_request {
            request_threads.push(t);
        } else if t.pinned {
            pinned.push(t);
        } else {
            main_threads.push(t);
        }
    }

    if conversations > 0 {
        let unread_label = if unread_chats > 0 {
            format!("Unread · {unread_chats}")
        } else {
            "Unread".to_string()
        };
        list = list.push(
            container(connected_button_group(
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
            .padding([8, 16]),
        );
    }

    if app.settings.labels_enabled && !app.labels.is_empty() {
        let mut chips = row![filter_chip(
            "All".to_string(),
            app.active_label_id.is_none(),
            Message::SelectLabelFilter(None),
            p,
        )]
        .spacing(8);
        for lbl in &app.labels {
            let selected = app.active_label_id == Some(lbl.id);
            let label = if lbl.emoji.trim().is_empty() {
                lbl.text.clone()
            } else {
                format!("{} {}", lbl.emoji, lbl.text)
            };
            chips = chips.push(filter_chip(
                label,
                selected,
                Message::SelectLabelFilter(if selected { None } else { Some(lbl.id) }),
                p,
            ));
        }
        list = list.push(
            scrollable(container(chips).padding(Padding {
                top: 0.0,
                right: 16.0,
                bottom: 4.0,
                left: 16.0,
            }))
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(0).scroller_width(0),
            )),
        );
    }

    // Android switches the whole list to requests or hidden chats, with a row on top to go back.
    if app.requests_expanded && !request_threads.is_empty() {
        list = list.push(switch_row(
            format!("Message requests ({})", request_threads.len()),
            "Back to all chats",
            Message::ToggleRequestsSection,
            p,
        ));
        for t in request_threads {
            list = list.push(view_thread_row(app, t, now, p, name_budget, preview_budget));
        }
        return list;
    }
    if app.hidden_expanded && !hidden_threads.is_empty() {
        list = list.push(switch_row(
            format!("Hidden chats ({})", hidden_threads.len()),
            "Back to all chats",
            Message::ToggleHiddenSection,
            p,
        ));
        for t in hidden_threads {
            list = list.push(view_thread_row(app, t, now, p, name_budget, preview_budget));
        }
        return list;
    }

    if !request_threads.is_empty() {
        list = list.push(switch_row(
            format!("Message requests ({})", request_threads.len()),
            "People who are not your friends",
            Message::ToggleRequestsSection,
            p,
        ));
    }

    if conversations == 0 {
        list = list.push(empty_state(
            ICON_CHAT,
            "No chats yet",
            "New messages appear here. Click the pencil to write to a friend or group.",
            None,
            p,
        ));
    } else if pinned.is_empty() && main_threads.is_empty() {
        let in_label = active_label.is_some() && app.filter == ThreadFilter::All;
        let (title, subtitle) = if in_label {
            ("No chats with this label", "Chats you add to this label appear here.")
        } else {
            match app.filter {
                ThreadFilter::Unread => ("All caught up", "No unread conversations right now."),
                ThreadFilter::Groups => (
                    "No group chats",
                    "Group conversations you join or create appear here.",
                ),
                ThreadFilter::All => (
                    "No chats yet",
                    "New messages appear here. Click the pencil to write to a friend or group.",
                ),
            }
        };
        let action = if in_label {
            Some(("View all chats", Message::SelectLabelFilter(None)))
        } else if app.filter != ThreadFilter::All {
            Some(("View all chats", Message::SetThreadFilter(ThreadFilter::All)))
        } else {
            None
        };
        list = list.push(empty_state(ICON_CHAT, title, subtitle, action, p));
    } else {
        if !pinned.is_empty() {
            list = list.push(section_header("Pinned", &p));
            for t in pinned {
                list = list.push(view_thread_row(app, t, now, p, name_budget, preview_budget));
            }
            if !main_threads.is_empty() {
                list = list.push(section_header("Chats", &p));
            }
        }
        for t in main_threads {
            list = list.push(view_thread_row(app, t, now, p, name_budget, preview_budget));
        }
    }

    if !hidden_threads.is_empty() {
        list = list.push(switch_row(
            format!("Hidden chats ({})", hidden_threads.len()),
            "Official accounts and chats you hid",
            Message::ToggleHiddenSection,
            p,
        ));
    }

    list
}

fn push_search_results<'a>(
    app: &'a ZaloApp,
    mut list: Column<'a, Message>,
    q_folded: &str,
    now: i64,
    p: M3Palette,
    name_budget: usize,
    preview_budget: usize,
) -> Column<'a, Message> {
    let chat_hits: Vec<&ThreadSummary> = app
        .threads
        .iter()
        .filter(|t| {
            fold_for_search(&t.name).contains(q_folded)
                || app
                    .settings
                    .chat_notes
                    .get(&t.key())
                    .is_some_and(|n| fold_for_search(n).contains(q_folded))
        })
        .collect();
    let contact_hits: Vec<_> = app
        .friends
        .iter()
        .filter(|f| fold_for_search(&f.name).contains(q_folded))
        .take(100)
        .collect();

    if chat_hits.is_empty() && contact_hits.is_empty() && app.search_hits.is_empty() {
        list = list.push(
            container(
                ty::body_large(format!("No results for “{}”", app.search_query.trim()))
                    .color(p.on_surface_variant),
            )
            .padding(24),
        );
        return list;
    }

    if !chat_hits.is_empty() {
        list = list.push(section_header("Chats", &p));
        for t in chat_hits {
            list = list.push(view_thread_row(app, t, now, p, name_budget, preview_budget));
        }
    }

    if !contact_hits.is_empty() {
        list = list.push(section_header("Contacts", &p));
        for f in contact_hits {
            let avatar = app.image_cache.get(&f.avatar).map(Vec::as_slice);
            list = list.push(
                button(
                    row![
                        avatar_widget(
                            &f.name,
                            avatar,
                            &format!("user:{}", f.id),
                            false,
                            40.0,
                            app.settings.hide_avatars,
                            &p,
                        ),
                        ty::one_line(
                            ty::body_large(truncate_chars(&f.name, name_budget + 6)).color(p.on_surface)
                        ),
                    ]
                    .spacing(16)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([8, 16])
                .on_press(Message::OpenUserThread {
                    user_id: f.id.clone(),
                    name: f.name.clone(),
                })
                .style(chat_row_button_style(p, false)),
            );
        }
    }

    if !app.search_hits.is_empty() {
        list = list.push(section_header("Messages", &p));
        for hit in &app.search_hits {
            let tref = crate::models::ThreadRef::new(hit.thread_kind.clone(), hit.thread_id.clone());
            let thread = app.threads.iter().find(|t| t.key() == tref.key());
            let title = if !hit.thread_name.is_empty() {
                hit.thread_name.clone()
            } else if let Some(t) = thread {
                t.name.clone()
            } else {
                hit.thread_id.clone()
            };
            let avatar = thread.and_then(|t| app.image_cache.get(&t.avatar).map(Vec::as_slice));
            let snippet = if app.settings.hide_previews {
                "Message hidden".to_string()
            } else {
                truncate_chars(&hit.message.text.replace('\n', " "), preview_budget)
            };
            list = list.push(
                button(
                    row![
                        avatar_widget(
                            &title,
                            avatar,
                            &tref.key(),
                            hit.thread_kind == "group",
                            52.0,
                            app.settings.hide_avatars,
                            &p,
                        ),
                        column![
                            row![
                                container(
                                    ty::title_medium(truncate_chars(&title, name_budget))
                                        .font(MEDIUM)
                                        .color(p.on_surface)
                                        .wrapping(Wrapping::None),
                                )
                                .width(Length::Fill)
                                .clip(true),
                                ty::label_medium(format_thread_time(hit.message.ts, now))
                                    .font(ty::ROBOTO)
                                    .color(p.on_surface_variant),
                            ]
                            .spacing(8)
                            .align_y(Alignment::Center),
                            ty::one_line(ty::body_medium(snippet).color(p.on_surface_variant)),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                    ]
                    .spacing(14)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([10, 16])
                .on_press(Message::SelectThread(tref))
                .style(chat_row_button_style(p, false)),
            );
        }
    }

    list
}

/// `StatusBanner`: an error-container card with an icon, text and a text button.
fn status_banner<'a>(
    label: &'a str,
    icon: &'static str,
    action: Option<(&'a str, Message)>,
    bg: Color,
    fg: Color,
    p: M3Palette,
) -> Element<'a, Message> {
    let mut r = row![
        svg_icon(icon, 20.0, fg),
        container(ty::body_medium(label).color(fg)).width(Length::Fill),
    ]
    .spacing(12)
    .align_y(Alignment::Center);
    if let Some((txt, msg)) = action {
        r = r.push(
            button(ty::label_large(txt).color(p.primary))
                .padding([10, 12])
                .on_press(msg)
                .style(menu_item_button_style(p, 999.0)),
        );
    }
    container(
        container(r)
            .padding(Padding {
                top: 8.0,
                right: 8.0,
                bottom: 8.0,
                left: 16.0,
            })
            .width(Length::Fill)
            .style(move |_| card_style(bg, 12.0)),
    )
    .padding([8, 16])
    .into()
}

/// `OfficialAccountsRow`: icon, a `bodyLarge` line and a `bodySmall` hint; switches the list.
fn switch_row<'a>(
    label: String,
    hint: &'a str,
    on_press: Message,
    p: M3Palette,
) -> Element<'a, Message> {
    button(
        row![
            svg_icon(ICON_CAMPAIGN, 24.0, p.on_surface_variant),
            column![
                ty::body_large(label).color(p.on_surface),
                ty::body_small(hint).color(p.on_surface_variant),
            ]
            .spacing(1),
        ]
        .spacing(16)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([14, 20])
    .on_press(on_press)
    .style(chat_row_button_style(p, false))
    .into()
}

/// M3 `FilterChip` for Zalo labels: 32px, 8px corners, outlined when off, `secondaryContainer` when on.
fn filter_chip<'a>(
    label: String,
    selected: bool,
    on_press: Message,
    p: M3Palette,
) -> Element<'a, Message> {
    let fg = if selected {
        p.on_secondary_container
    } else {
        p.on_surface_variant
    };
    button(
        container(ty::label_large(label).color(fg).wrapping(Wrapping::None))
            .height(Length::Fill)
            .align_y(Alignment::Center),
    )
    .height(Length::Fixed(32.0))
    .padding([0, 16])
    .on_press(on_press)
    .style(move |_theme, status| {
        let base = if selected {
            p.secondary_container
        } else {
            Color::TRANSPARENT
        };
        let bg = match status {
            button::Status::Hovered => {
                if selected {
                    crate::ui::theme::lerp_color(base, fg, 0.08)
                } else {
                    with_alpha(p.on_surface_variant, 0.08)
                }
            }
            _ => base,
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: fg,
            border: Border {
                radius: 8.0.into(),
                width: if selected { 0.0 } else { 1.0 },
                color: p.outline_variant,
            },
            ..Default::default()
        }
    })
    .into()
}

/// Pencil FAB (56px, `primaryContainer`, 20px corners), or a big SoftBurst in "4x faster" mode.
fn fab<'a>(p: M3Palette) -> Element<'a, Message> {
    if p.ultra_expressive {
        let burst = stack![
            svg_raw(soft_burst_svg(iced::Color::from_rgb8(0xFF, 0x9E, 0xA8)), 116.0, 116.0),
            container(svg_icon(ICON_EDIT, 54.0, iced::Color::from_rgb8(0x1F, 0x11, 0x14)))
                .width(Length::Fixed(116.0))
                .height(Length::Fixed(116.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        ]
        .width(Length::Fixed(116.0))
        .height(Length::Fixed(116.0));
        return button(burst)
            .padding(0)
            .on_press(Message::OpenContacts(ContactsTab::Friends))
            .style(move |_theme, _status| button::Style::default())
            .into();
    }
    button(
        container(svg_icon(ICON_EDIT, 24.0, p.on_primary_container))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(Length::Fixed(56.0))
    .height(Length::Fixed(56.0))
    .padding(0)
    .on_press(Message::OpenContacts(ContactsTab::Friends))
    .style(fab_style(p))
    .into()
}

fn display_name(app: &ZaloApp, thread: &ThreadSummary) -> String {
    if app.settings.hide_names {
        if thread.kind == "group" {
            "Group chat".to_string()
        } else {
            "Contact".to_string()
        }
    } else if thread.name.is_empty() {
        thread.id.clone()
    } else {
        thread.name.clone()
    }
}

/// One chat (`ConversationRow`). Right-click opens the actions sheet (long-press on Android).
fn view_thread_row<'a>(
    app: &'a ZaloApp,
    thread: &'a ThreadSummary,
    now: i64,
    p: M3Palette,
    name_budget: usize,
    preview_budget: usize,
) -> Element<'a, Message> {
    let key = thread.key();
    let selected = app
        .active_thread
        .as_ref()
        .is_some_and(|a| a.key() == key);
    let is_group = thread.kind == "group";
    let unread = thread.unread > 0;
    let row_bg = if selected {
        p.surface_container_highest
    } else {
        p.background
    };

    let typing = app
        .typing_by_thread
        .get(&key)
        .filter(|(_, ts)| now - *ts < 6_000);
    let draft = app
        .settings
        .drafts
        .get(&key)
        .map(|d| d.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|d| !d.is_empty());

    // Top line: name (+ muted bell) … delivery checks, time, VIP star, pin.
    let mut name_row = row![ty::title_medium(truncate_chars(
        &display_name(app, thread),
        name_budget
    ))
    .font(if unread { BOLD } else { MEDIUM })
    .color(p.on_surface)
    .wrapping(Wrapping::None)]
    .spacing(4)
    .align_y(Alignment::Center);
    if thread.is_muted() {
        name_row = name_row.push(svg_icon(ICON_MUTE, 16.0, p.on_surface_variant));
    }
    let mut top_line = row![container(name_row).width(Length::Fill).clip(true)]
        .spacing(4)
        .align_y(Alignment::Center);
    if let Some(last) = &thread.last_message {
        if typing.is_none() {
            if let Some(deliv) = DeliveryState::for_message(last) {
                let w = if deliv == DeliveryState::Sent { 12.0 } else { 18.0 };
                top_line = top_line.push(svg_raw(
                    delivery_icon_svg(deliv, p.on_surface_variant, row_bg),
                    w,
                    12.0,
                ));
            }
        }
        top_line = top_line.push(
            ty::label_medium(format_thread_time(last.ts, now))
                .font(if unread { SEMIBOLD } else { ty::ROBOTO })
                .color(if unread {
                    p.primary
                } else {
                    p.on_surface_variant
                }),
        );
    }
    if app.settings.vip_chats.contains(&key) {
        top_line = top_line.push(svg_icon(ICON_STAR, 14.0, p.tertiary));
    }
    if thread.pinned {
        top_line = top_line.push(svg_icon(
            ICON_PIN_OUTLINED,
            14.0,
            with_alpha(p.on_surface_variant, 0.7),
        ));
    }

    // Bottom line: typing / draft / preview, then the @ and unread badges.
    let preview: Element<'a, Message> = if app.settings.hide_previews {
        ty::body_medium("Message hidden")
            .color(p.on_surface_variant)
            .wrapping(Wrapping::None)
            .into()
    } else if let Some((who, _)) = typing {
        let label = if is_group && !who.is_empty() {
            format!("{who} is typing…")
        } else {
            "typing…".to_string()
        };
        ty::body_medium(truncate_chars(&label, preview_budget))
            .color(p.primary)
            .wrapping(Wrapping::None)
            .into()
    } else if let Some(d) = draft {
        row![
            ty::body_medium("Draft: ").font(SEMIBOLD).color(p.primary),
            ty::body_medium(truncate_chars(&d, preview_budget.saturating_sub(7)))
                .color(p.on_surface_variant)
                .wrapping(Wrapping::None),
        ]
        .into()
    } else if let Some(msg) = &thread.last_message {
        let body = if msg.recalled {
            "Message recalled".to_string()
        } else if !msg.text.trim().is_empty() {
            msg.text.split_whitespace().collect::<Vec<_>>().join(" ")
        } else if let Some(att) = &msg.attachment {
            match att.kind.as_deref() {
                Some("photo") => "📷 Photo".to_string(),
                Some("video") => "🎬 Video".to_string(),
                Some("gif") => "GIF".to_string(),
                Some("sticker") => "Sticker".to_string(),
                Some("voice") => "🎤 Voice message".to_string(),
                Some("call") => "📞 Call".to_string(),
                Some("poll") => "📊 Poll".to_string(),
                _ => format!(
                    "📎 {}",
                    att.title
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Attachment")
                ),
            }
        } else {
            String::new()
        };
        // Android prefixes the sender only in groups.
        let line = if !is_group || msg.recalled {
            body
        } else if msg.is_self {
            format!("You: {body}")
        } else if !msg.from_name.is_empty() {
            format!("{}: {body}", msg.from_name)
        } else {
            body
        };
        let mut t = ty::body_medium(truncate_chars(&line, preview_budget))
            .color(if unread {
                p.on_surface
            } else {
                p.on_surface_variant
            })
            .wrapping(Wrapping::None);
        if msg.recalled {
            t = t.font(ty::ITALIC);
        } else if unread {
            t = t.font(SEMIBOLD);
        }
        t.into()
    } else {
        ty::body_medium("").into()
    };

    let mut bottom_line = row![container(preview).width(Length::Fill).clip(true)]
        .align_y(Alignment::Center);
    if thread
        .last_message
        .as_ref()
        .is_some_and(|m| m.mentions_me && unread)
    {
        bottom_line = bottom_line
            .push(container(horizontal_space()).width(Length::Fixed(8.0)))
            .push(count_badge("@".to_string(), p.primary, p.on_primary));
    }
    if unread {
        let label = if thread.unread > 99 {
            "99+".to_string()
        } else {
            thread.unread.to_string()
        };
        let (bg, fg) = if thread.is_muted() {
            (p.outline, p.surface)
        } else {
            (p.primary, p.on_primary)
        };
        bottom_line = bottom_line
            .push(container(horizontal_space()).width(Length::Fixed(6.0)))
            .push(count_badge(label, bg, fg));
    }

    let avatar_bytes = app.image_cache.get(&thread.avatar).map(Vec::as_slice);
    let content = row![
        avatar_widget(
            &thread.name,
            avatar_bytes,
            &key,
            is_group,
            52.0,
            app.settings.hide_avatars,
            &p,
        ),
        column![top_line, bottom_line]
            .spacing(2)
            .width(Length::Fill),
    ]
    .spacing(14)
    .align_y(Alignment::Center);

    let row_button = button(content)
        .width(Length::Fill)
        .padding(if selected { [8, 8] } else { [10, 16] })
        .on_press(Message::SelectThread(thread.thread_ref()))
        .style(chat_row_button_style(p, selected));

    let framed: Element<'a, Message> = if selected {
        container(row_button).padding([2, 8]).into()
    } else {
        row_button.into()
    };

    mouse_area(framed)
        .on_right_press(Message::ToggleThreadMenu(key))
        .into()
}

/// `ThreadActionsSheet`: chat header, then Pin, Mute, Read/Unread, Move to main, Hide, and Delete.
fn thread_actions_sheet<'a>(
    app: &'a ZaloApp,
    thread: &'a ThreadSummary,
    p: M3Palette,
) -> Element<'a, Message> {
    let key = thread.key();
    let tref = thread.thread_ref();
    let is_group = thread.kind == "group";
    let hidden = app.settings.hidden_chats.contains(&key);
    let friend_ids: std::collections::HashSet<&str> =
        app.friends.iter().map(|f| f.id.as_str()).collect();
    let is_request = app.settings.message_requests_enabled
        && thread.kind == "user"
        && !thread.is_official_account
        && !friend_ids.is_empty()
        && !friend_ids.contains(thread.id.as_str())
        && !app.settings.moved_to_main.contains(&key);

    let mut subtitle_parts = Vec::new();
    if is_group {
        subtitle_parts.push("Group");
    }
    if thread.pinned {
        subtitle_parts.push("Pinned");
    }
    if thread.is_muted() {
        subtitle_parts.push("Muted");
    }
    let mut title_col = column![ty::one_line(ty::title_medium(display_name(app, thread)).color(p.on_surface))];
    if !subtitle_parts.is_empty() {
        title_col = title_col.push(ty::body_small(subtitle_parts.join(" · ")).color(p.on_surface_variant));
    }
    let avatar_bytes = app.image_cache.get(&thread.avatar).map(Vec::as_slice);
    let header = container(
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
            container(title_col).width(Length::Fill).clip(true),
        ]
        .spacing(14)
        .align_y(Alignment::Center),
    )
    .padding([8, 20]);

    let divider = move || -> Element<'a, Message> {
        container(
            container(horizontal_space())
                .width(Length::Fill)
                .height(Length::Fixed(1.0))
                .style(move |_| card_style(with_alpha(p.outline_variant, 0.6), 0.0)),
        )
        .padding([8, 20])
        .into()
    };

    let mut col = column![header, divider()].width(Length::Fill);
    col = col.push(sheet_action_row(
        if thread.pinned { ICON_PIN } else { ICON_PIN_OUTLINED },
        if thread.pinned { "Unpin" } else { "Pin" },
        false,
        Message::TogglePinThread {
            tref: tref.clone(),
            pinned: !thread.pinned,
        },
        p,
    ));
    col = col.push(if thread.is_muted() {
        sheet_action_row(
            ICON_UNMUTE,
            "Unmute",
            false,
            Message::MuteThread {
                tref: tref.clone(),
                duration: "off".to_string(),
            },
            p,
        )
    } else {
        sheet_action_row(
            ICON_MUTE,
            "Mute…",
            false,
            Message::OpenMuteModal(tref.clone()),
            p,
        )
    });
    col = col.push(if thread.unread > 0 {
        sheet_action_row(
            ICON_DRAFTS,
            "Mark as read",
            false,
            Message::MarkThreadRead(tref.clone()),
            p,
        )
    } else {
        sheet_action_row(
            ICON_MARK_UNREAD,
            "Mark as unread",
            false,
            Message::MarkThreadUnread(tref.clone()),
            p,
        )
    });
    if is_request {
        col = col.push(sheet_action_row(
            ICON_MARK_UNREAD,
            "Move to main list",
            false,
            Message::MoveRequestToMain(key.clone()),
            p,
        ));
    }
    col = col.push(if hidden {
        sheet_action_row(
            ICON_VISIBILITY,
            "Unhide",
            false,
            Message::ToggleHideThread(key.clone()),
            p,
        )
    } else {
        sheet_action_row(
            ICON_EYE_OFF,
            "Hide chat",
            false,
            Message::ToggleHideThread(key.clone()),
            p,
        )
    });
    col = col.push(divider());
    col = col.push(sheet_action_row(
        ICON_DELETE,
        "Delete",
        true,
        Message::OpenDeleteModal(tref),
        p,
    ));

    bottom_sheet(col.into(), Message::ToggleThreadMenu(key), p)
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
