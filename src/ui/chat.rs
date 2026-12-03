//! Conversation pane, matching `ChatScreen.kt` on Android:
//! - `TopAppBar` on the chat background: back arrow, 36px avatar + `titleMedium` name + presence/typing line
//!   (click opens chat info), voice/video calls for 1:1, search (`Ctrl+F`) and the ⋮ chat menu (chat info).
//! - `SelectionTopBar` while selecting messages: close, "N selected", forward and delete.
//! - In-chat search bar, pinned group notes banner.
//! - Message list anchored to the bottom (like `reverseLayout`), 8px side padding, plain day headers,
//!   grouped bubbles (`20px`/`4px` corners) up to 78% of the pane, time + checks on every bubble,
//!   edge-to-edge photos with a time pill, stickers without a bubble, quote blocks with a bar,
//!   reaction chips under the bubble, and a typing bubble.
//! - Click or right-click a message for the focused-message overlay: dimmed backdrop, reaction pill,
//!   the bubble, and a floating toolbar (Reply, Copy, Forward, …, Recall, Delete for me).
//! - Composer: filled `+` circle, a rounded field with emoji and sticker buttons (reply preview inside),
//!   and a filled send / mic circle in the outgoing bubble color.

use iced::border::Radius;
use iced::widget::text::Wrapping;
use iced::widget::{
    button, column, container, horizontal_space, image, mouse_area, opaque, rich_text, row,
    scrollable, span, stack, text_input, Column,
};
use crate::ui::typography::text;
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, Shadow, Vector};

use crate::models::{
    Attachment, ChatMessage, DeliveryState, PollDetail, ThreadSummary, QUICK_REACTIONS,
};
use crate::ui::icons::{
    delivery_icon_svg, svg_icon, svg_raw, ICON_ADD, ICON_BACK, ICON_BOOKMARK,
    ICON_CALL, ICON_CHECK_CIRCLE, ICON_CLOSE, ICON_COPY, ICON_DELETE,
    ICON_EMOJI, ICON_FORWARD, ICON_MIC, ICON_MORE_VERT, ICON_PERSON, ICON_PHOTO,
    ICON_PIN_OUTLINED, ICON_POLL, ICON_RECORD, ICON_REMINDER, ICON_REPLY, ICON_SCHEDULE,
    ICON_SEARCH, ICON_SEND, ICON_STICKER, ICON_TRANSLATE, ICON_UNDO, ICON_VIDEOCAM,
};
use crate::ui::theme::{
    bare_input_style, card_style, filled_icon_button_style, grouped_bubble_radius, hex,
    icon_button_style, lerp_color, m3_scrollable_style, menu_item_button_style, pill_input_style,
    sender_name_color, tonal_button_style, with_alpha, M3Palette,
};
use crate::ui::thread_list::list_pane_width;
use crate::ui::typography::{self as ty, ITALIC, MEDIUM, SEMIBOLD};
use crate::ui::widgets::{avatar_widget, cached_image, icon_btn, pill_chip, rounded_image};
use crate::ui::{ComposerPanel, Message, ZaloApp};
use crate::utils::{
    compute_bubble_grouping, extract_otp_code, find_highlight_ranges, fold_for_search,
    format_bytes, format_clock, format_day_divider, format_duration_secs, now_ms,
    BubbleGroupFlags,
};

/// Scrollable ID for the active chat message list (used by in-chat search `snap_to`).
pub const CHAT_MESSAGES_SCROLL_ID: &str = "chat-messages-scroll";

/// Input ID for the in-chat search field (auto-focused on `Ctrl+F`).
pub const IN_CHAT_SEARCH_INPUT_ID: &str = "in-chat-search-input";

/// Input ID for the message composer field.
pub const COMPOSER_INPUT_ID: &str = "chat-composer-input";

/// Maximum gap (10 seconds) between consecutive photo-only messages grouped into an album bubble.
pub const ALBUM_GAP_MS: i64 = 10_000;

/// Maximum number of photos grouped into a single M3E album grid bubble.
pub const ALBUM_MAX_PHOTOS: usize = 9;

/// Material Symbols Outlined `keyboard_arrow_up` (previous / older match).
const ICON_ARROW_UP: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M7.41 15.41 12 10.83l4.59 4.58L18 14l-6-6-6 6z"/></svg>"##;

/// Material Symbols Outlined `keyboard_arrow_down` (next / newer match).
const ICON_ARROW_DOWN: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M7.41 8.59 12 13.17l4.59-4.58L18 10l-6 6-6-6z"/></svg>"##;

const QUICK_EMOJIS: [&str; 24] = [
    "😀", "😂", "🥰", "😎", "🤔", "😭", "😡", "🙏", "👍", "👎", "❤️", "🔥", "🎉", "✨", "💯",
    "🤝", "👏", "🙌", "😴", "🤯", "🥳", "😅", "👀", "☕",
];

/// Width of the chat info drawer (`chat_info.rs`).
const INFO_DRAWER_WIDTH: f32 = 320.0;

/// A logical row in the chat timeline: either a single message or a multi-photo album grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageDisplayItem {
    Single(usize),
    Album(Vec<usize>),
}

/// Returns true when a message is eligible to be merged into a multi-photo album grid bubble:
/// non-recalled, no caption text, no reply quote, and a `kind == "photo"` attachment with an image URL.
pub fn is_album_photo_candidate(msg: &ChatMessage) -> bool {
    !msg.recalled
        && msg.text.trim().is_empty()
        && msg.quote.is_none()
        && msg.attachment.as_ref().is_some_and(|a| {
            a.kind.as_deref() == Some("photo") && a.display_image_url().is_some()
        })
}

/// Groups consecutive eligible photo-only messages (same sender & direction, no day boundary,
/// within `ALBUM_GAP_MS`, up to `ALBUM_MAX_PHOTOS`) into `MessageDisplayItem::Album` entries.
pub fn group_messages_for_display(
    messages: &[ChatMessage],
    flags: &[BubbleGroupFlags],
    allow_albums: bool,
) -> Vec<MessageDisplayItem> {
    let mut out = Vec::with_capacity(messages.len());
    let mut i = 0;
    while i < messages.len() {
        if allow_albums && is_album_photo_candidate(&messages[i]) {
            let mut run = vec![i];
            let mut j = i + 1;
            while j < messages.len() && run.len() < ALBUM_MAX_PHOTOS {
                let crosses_day = flags.get(j).is_some_and(|f| f.show_day_divider);
                let prev = &messages[j - 1];
                let cur = &messages[j];
                if !crosses_day
                    && is_album_photo_candidate(cur)
                    && cur.is_self == prev.is_self
                    && cur.from_id == prev.from_id
                    && (cur.ts - prev.ts).abs() <= ALBUM_GAP_MS
                {
                    run.push(j);
                    j += 1;
                } else {
                    break;
                }
            }
            if run.len() >= 2 {
                out.push(MessageDisplayItem::Album(run));
                i = j;
                continue;
            }
        }
        out.push(MessageDisplayItem::Single(i));
        i += 1;
    }
    out
}

/// Returns the display-row index containing `msg_idx` in `items`.
pub fn display_row_for_message(items: &[MessageDisplayItem], msg_idx: usize) -> Option<usize> {
    items.iter().position(|item| match item {
        MessageDisplayItem::Single(i) => *i == msg_idx,
        MessageDisplayItem::Album(v) => v.contains(&msg_idx),
    })
}

/// Returns the chronological indices of all messages matching `query` (case- & Vietnamese-diacritic-insensitive).
pub fn compute_in_chat_search_matches(messages: &[ChatMessage], query: &str) -> Vec<usize> {
    let q = fold_for_search(query.trim());
    if q.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (idx, msg) in messages.iter().enumerate() {
        let matched = if msg.recalled {
            msg.recalled_text
                .as_deref()
                .is_some_and(|t| fold_for_search(t).contains(&q))
        } else {
            fold_for_search(&msg.text).contains(&q)
                || msg
                    .attachment
                    .as_ref()
                    .and_then(|a| a.title.as_deref())
                    .is_some_and(|t| fold_for_search(t).contains(&q))
        };
        if matched {
            out.push(idx);
        }
    }
    out
}

/// Advances the 0-based search match cursor with wrap-around.
/// `forward == true` moves to a newer match (`+1`), `forward == false` moves to an older match (`-1`).
pub fn step_search_cursor(current: usize, total: usize, forward: bool) -> usize {
    if total == 0 {
        return 0;
    }
    let cur = current.min(total - 1);
    if forward {
        (cur + 1) % total
    } else if cur == 0 {
        total - 1
    } else {
        cur - 1
    }
}

/// Computes `scrollable::RelativeOffset.y` for a bottom-anchored scrollable (`anchor_bottom()`).
/// Under `Anchor::End`, `y = 0.0` is the newest message (bottom) and `y = 1.0` is the oldest (top).
pub fn compute_anchor_bottom_relative_y(row_idx: usize, total_rows: usize) -> f32 {
    if total_rows <= 1 {
        return 0.0;
    }
    let denom = (total_rows - 1) as f32;
    (1.0 - (row_idx.min(total_rows - 1) as f32 / denom)).clamp(0.0, 1.0)
}

#[derive(Clone, Copy)]
enum SearchMatchState<'a> {
    None,
    Matched { query: &'a str },
    Focused { query: &'a str, ordinal: usize, total: usize },
}

impl<'a> SearchMatchState<'a> {
    fn query(self) -> Option<&'a str> {
        match self {
            Self::None => None,
            Self::Matched { query } | Self::Focused { query, .. } => Some(query),
        }
    }

    fn is_focused(self) -> bool {
        matches!(self, Self::Focused { .. })
    }

    fn is_matched(self) -> bool {
        !matches!(self, Self::None)
    }
}


/// The empty right pane (`NoChatSelected`): the chat background with a small hint chip.
pub fn view_no_chat_selected<'a>(palette: M3Palette) -> Element<'a, Message> {
    let p = palette;
    container(
        container(ty::body_medium("Select a chat to start messaging").color(p.on_surface_variant))
            .padding([6, 14])
            .style(move |_| card_style(p.surface_container_high, 16.0)),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .style(move |_| card_style(p.chat.chat_bg, 0.0))
    .into()
}

fn chat_display_name(app: &ZaloApp, thread: &ThreadSummary) -> String {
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

    let pane_w = if narrow {
        app.window_width
    } else {
        app.window_width
            - list_pane_width(app.window_width)
            - 1.0
            - if app.chat_info_open {
                INFO_DRAWER_WIDTH + 1.0
            } else {
                0.0
            }
    };
    let max_bubble = ((pane_w - 16.0) * 0.78).clamp(220.0, 560.0);

    let typing = app
        .typing_by_thread
        .get(&key)
        .filter(|(_, ts)| now - *ts < 6_000)
        .map(|(who, _)| who.clone());

    let top_bar = if app.multi_select_mode {
        selection_top_bar(app, p)
    } else {
        chat_top_bar(app, thread, info, typing.as_deref(), p, pane_w)
    };

    // Message list & in-chat search matches (all messages remain visible to preserve context).
    let messages = app
        .messages_by_thread
        .get(&key)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let flags = compute_bubble_grouping(messages);
    let search_query_trimmed = app.in_chat_search_query.trim();
    let search_matches = if app.in_chat_search_open && !search_query_trimmed.is_empty() {
        compute_in_chat_search_matches(messages, search_query_trimmed)
    } else {
        Vec::new()
    };
    let active_cursor = if search_matches.is_empty() {
        0
    } else {
        app.in_chat_search_cursor.min(search_matches.len() - 1)
    };
    let active_match_idx = search_matches.get(active_cursor).copied();

    let mut top_section = column![top_bar];
    if app.in_chat_search_open {
        top_section = top_section.push(in_chat_search_bar(
            app,
            search_matches.len(),
            active_cursor,
            p,
        ));
    }
    if let Some(info) = info {
        if is_group && !info.board_notes.is_empty() {
            top_section = top_section.push(pinned_banner(info, p));
        }
    }

    let allow_albums = !app.multi_select_mode && !app.settings.hide_messages;
    let display_items = group_messages_for_display(messages, &flags, allow_albums);

    let match_state_for = |idx: usize| -> SearchMatchState<'a> {
        if search_matches.is_empty() {
            SearchMatchState::None
        } else if active_match_idx == Some(idx) {
            SearchMatchState::Focused {
                query: search_query_trimmed,
                ordinal: active_cursor + 1,
                total: search_matches.len(),
            }
        } else if search_matches.binary_search(&idx).is_ok() {
            SearchMatchState::Matched {
                query: search_query_trimmed,
            }
        } else {
            SearchMatchState::None
        }
    };

    let mut msg_col = column![].padding([12, 8]).width(Length::Fill);

    if !messages.is_empty() {
        msg_col = msg_col.push(
            container(
                button(ty::label_large("Load earlier messages").color(p.primary))
                    .padding([10, 12])
                    .on_press(Message::LoadOlderMessages(thread.thread_ref()))
                    .style(menu_item_button_style(p, 999.0)),
            )
            .width(Length::Fill)
            .align_x(Alignment::Center),
        );
    }

    for item in &display_items {
        let first_idx = match item {
            MessageDisplayItem::Single(i) => *i,
            MessageDisplayItem::Album(v) => v[0],
        };
        if flags[first_idx].show_day_divider {
            msg_col = msg_col.push(
                container(
                    ty::label_medium(format_day_divider(messages[first_idx].ts, now))
                        .font(SEMIBOLD)
                        .color(p.on_surface_variant),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center)
                .padding(Padding {
                    top: 16.0,
                    right: 0.0,
                    bottom: 8.0,
                    left: 0.0,
                }),
            );
        }
        match item {
            MessageDisplayItem::Single(idx) => {
                let msg = &messages[*idx];
                let flag = flags[*idx];
                msg_col = msg_col.push(view_message_item(
                    app,
                    thread,
                    msg,
                    flag.first_of_run,
                    flag.last_of_run,
                    p,
                    max_bubble,
                    match_state_for(*idx),
                ));
            }
            MessageDisplayItem::Album(indices) => {
                let first_flag = flags[indices[0]];
                let last_flag = flags[*indices.last().unwrap()];
                let album_match = indices
                    .iter()
                    .map(|&idx| match_state_for(idx))
                    .find(|s| s.is_focused())
                    .or_else(|| {
                        indices
                            .iter()
                            .map(|&idx| match_state_for(idx))
                            .find(|s| s.is_matched())
                    })
                    .unwrap_or(SearchMatchState::None);
                msg_col = msg_col.push(view_album_item(
                    app,
                    thread,
                    messages,
                    indices,
                    first_flag.first_of_run,
                    last_flag.last_of_run,
                    p,
                    max_bubble,
                    album_match,
                ));
            }
        }
    }

    if let Some(who) = typing.as_deref() {
        msg_col = msg_col.push(typing_bubble(app, is_group, who, now, p));
    }

    if messages.is_empty() {
        msg_col = msg_col.push(
            container(ty::body_medium("No messages yet. Say hello!").color(p.on_surface_variant))
                .width(Length::Fill)
                .padding(40)
                .align_x(Alignment::Center),
        );
    }

    // Anchored to the bottom so the newest message stays in view, like Android's reverse layout.
    let messages_scroll = scrollable(msg_col)
        .id(scrollable::Id::new(CHAT_MESSAGES_SCROLL_ID))
        .anchor_bottom()
        .height(Length::Fill)
        .width(Length::Fill)
        .style(m3_scrollable_style(p));

    let composer = view_composer(app, thread, p);

    let body = container(
        column![top_section, messages_scroll, composer]
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(move |_| card_style(p.chat.chat_bg, 0.0));

    // Focused-message overlay (long-press menu on Android).
    let focused = if app.multi_select_mode {
        None
    } else {
        app.expanded_msg_id
            .as_deref()
            .and_then(|id| messages.iter().find(|m| m.id == id))
    };
    match focused {
        Some(msg) => stack![body, focused_message_overlay(app, thread, msg, p, max_bubble)]
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        None => body.into(),
    }
}

fn default_subtitle(is_group: bool, info: Option<&crate::ui::ThreadInfoState>, now: i64) -> Option<String> {
    if is_group {
        let count = info.map(|i| i.members.len()).unwrap_or(0);
        (count > 0).then(|| format!("{count} members"))
    } else {
        info.and_then(|i| i.last_online)
            .filter(|&t| t > 0)
            .map(|t| format_presence(t, now))
    }
}

/// `formatPresence`: "Active now" / "Active 5m ago" / "Active 2h ago" / "Active 3d ago".
fn format_presence(last_online: i64, now: i64) -> String {
    let ms = if last_online < 100_000_000_000 {
        last_online * 1000
    } else {
        last_online
    };
    let diff = (now - ms).max(0);
    let minute = 60_000;
    if diff < 5 * minute {
        return "Active now".to_string();
    }
    let mins = diff / minute;
    if mins < 60 {
        return format!("Active {mins}m ago");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("Active {hours}h ago");
    }
    let days = hours / 24;
    if days < 7 {
        return format!("Active {days}d ago");
    }
    format!("Last seen {}", format_day_divider(ms, now))
}

/// The chat's `TopAppBar`, drawn on the chat background.
fn chat_top_bar<'a>(
    app: &'a ZaloApp,
    thread: &'a ThreadSummary,
    info: Option<&'a crate::ui::ThreadInfoState>,
    typing: Option<&str>,
    p: M3Palette,
    pane_w: f32,
) -> Element<'a, Message> {
    let is_group = thread.kind == "group";
    let now = now_ms();
    let actions_w = if is_group { 2.0 * 48.0 } else { 4.0 * 48.0 };
    let name_budget = (((pane_w - 48.0 - 52.0 - actions_w - 16.0) / 8.6).floor() as usize).clamp(8, 60);

    let subtitle: Option<(String, Color)> = match typing {
        Some(who) => Some((
            if is_group && !who.is_empty() {
                format!("{who} is typing…")
            } else {
                "typing…".to_string()
            },
            p.primary,
        )),
        None => default_subtitle(is_group, info, now).map(|s| (s, p.on_surface_variant)),
    };

    let mut title_col = column![ty::one_line(
        ty::title_medium(truncate_chars(&chat_display_name(app, thread), name_budget)).color(p.on_surface)
    )];
    if let Some((s, c)) = subtitle {
        title_col = title_col.push(ty::one_line(ty::body_small(s).color(c)));
    }

    let avatar_bytes = app.image_cache.get(&thread.avatar).map(Vec::as_slice);
    let title = button(
        row![
            avatar_widget(
                &thread.name,
                avatar_bytes,
                &thread.key(),
                is_group,
                36.0,
                app.settings.hide_avatars,
                &p,
            ),
            container(title_col).width(Length::Fill).clip(true),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([4, 2])
    .on_press(Message::ToggleChatInfo)
    .style(menu_item_button_style(p, 12.0));

    let mut bar = row![
        icon_btn(ICON_BACK, p.on_surface, Message::CloseActiveThread, p),
        title,
    ]
    .spacing(4)
    .align_y(Alignment::Center);

    if !is_group {
        bar = bar
            .push(icon_btn(
                ICON_CALL,
                p.on_surface_variant,
                Message::StartCall {
                    user_id: thread.id.clone(),
                    video: false,
                },
                p,
            ))
            .push(icon_btn(
                ICON_VIDEOCAM,
                p.on_surface_variant,
                Message::StartCall {
                    user_id: thread.id.clone(),
                    video: true,
                },
                p,
            ));
    }
    let toggled = |on: bool| if on { Some(with_alpha(p.on_surface, 0.10)) } else { None };
    bar = bar
        .push(
            button(svg_icon(ICON_SEARCH, 24.0, p.on_surface_variant))
                .padding(8)
                .on_press(Message::ToggleInChatSearch)
                .style(icon_button_style(p, toggled(app.in_chat_search_open))),
        )
        .push(
            button(svg_icon(ICON_MORE_VERT, 24.0, p.on_surface_variant))
                .padding(8)
                .on_press(Message::ToggleChatInfo)
                .style(icon_button_style(p, toggled(app.chat_info_open))),
        );

    container(bar)
        .width(Length::Fill)
        .height(Length::Fixed(64.0))
        .padding([0, 4])
        .align_y(Alignment::Center)
        .style(move |_| card_style(p.chat.chat_bg, 0.0))
        .into()
}

/// `SelectionTopBar`: `surfaceContainerHigh`, close, "N selected", forward and delete.
fn selection_top_bar<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let count = app.selected_msg_ids.len();
    container(
        row![
            icon_btn(ICON_CLOSE, p.on_surface, Message::ExitMultiSelect, p),
            container(ty::title_large(format!("{count} selected")).color(p.on_surface))
                .width(Length::Fill)
                .padding([0, 12]),
            icon_btn(ICON_FORWARD, p.on_surface_variant, Message::BatchForwardSelected, p),
            icon_btn(ICON_DELETE, p.on_surface_variant, Message::BatchDeleteSelected, p),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fixed(64.0))
    .padding([0, 4])
    .align_y(Alignment::Center)
    .style(move |_| card_style(p.surface_container_high, 0.0))
    .into()
}

/// `InChatSearchBar`: a `surfaceContainer` strip with a 42px rounded field, `n / N` counter,
/// and Previous (`↑`) / Next (`↓`) match buttons.
fn in_chat_search_bar<'a>(
    app: &'a ZaloApp,
    match_count: usize,
    active_cursor: usize,
    p: M3Palette,
) -> Element<'a, Message> {
    let has_query = !app.in_chat_search_query.trim().is_empty();
    let has_matches = match_count > 0;

    let mut field_row = row![
        svg_icon(ICON_SEARCH, 18.0, p.on_surface_variant),
        text_input("Search in chat", &app.in_chat_search_query)
            .id(text_input::Id::new(IN_CHAT_SEARCH_INPUT_ID))
            .on_input(Message::InChatSearchChanged)
            .on_submit(Message::InChatSearchSubmit)
            .size(14)
            .padding(0)
            .style(bare_input_style(p)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    if has_query {
        let counter_text = if has_matches {
            format!("{} / {}", active_cursor + 1, match_count)
        } else {
            "0 / 0".to_string()
        };
        let counter_color = if has_matches {
            p.primary
        } else {
            p.error
        };
        field_row = field_row.push(
            container(
                ty::label_medium(counter_text)
                    .font(MEDIUM)
                    .color(counter_color)
                    .wrapping(Wrapping::None),
            )
            .padding([2, 6])
            .style(move |_| {
                card_style(
                    if has_matches {
                        with_alpha(p.primary_container, 0.7)
                    } else {
                        with_alpha(p.error_container, 0.7)
                    },
                    999.0,
                )
            }),
        );
    }

    let field = container(field_row)
        .width(Length::Fill)
        .height(Length::Fixed(42.0))
        .padding([0, 12])
        .align_y(Alignment::Center)
        .style(move |_| card_style(p.surface_container_high, 24.0));

    let nav_tint = if has_matches {
        p.on_surface_variant
    } else {
        with_alpha(p.on_surface_variant, 0.35)
    };
    let mut prev_btn = button(svg_icon(ICON_ARROW_UP, 22.0, nav_tint))
        .padding(7)
        .style(icon_button_style(p, None));
    let mut next_btn = button(svg_icon(ICON_ARROW_DOWN, 22.0, nav_tint))
        .padding(7)
        .style(icon_button_style(p, None));
    if has_matches {
        prev_btn = prev_btn.on_press(Message::InChatSearchPrev);
        next_btn = next_btn.on_press(Message::InChatSearchNext);
    }

    container(
        row![
            field,
            prev_btn,
            next_btn,
            icon_btn(ICON_CLOSE, p.on_surface_variant, Message::ToggleInChatSearch, p),
        ]
        .spacing(2)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding(Padding {
        top: 6.0,
        right: 4.0,
        bottom: 6.0,
        left: 12.0,
    })
    .style(move |_| card_style(p.surface_container, 0.0))
    .into()
}

/// `PinnedMessageBanner`: pin in a `primaryContainer` circle and the newest note.
fn pinned_banner<'a>(info: &'a crate::ui::ThreadInfoState, p: M3Palette) -> Element<'a, Message> {
    let top = &info.board_notes[0];
    let count = info.board_notes.len();
    // Android shows one line (`maxLines = 1`): the note's first non-blank line, clipped.
    let first_line = top
        .title
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let line: String = if first_line.chars().count() > 140 {
        first_line.chars().take(139).chain(std::iter::once('…')).collect()
    } else {
        first_line.to_string()
    };
    let mut texts = column![ty::body_medium(line)
        .color(p.on_surface)
        .wrapping(Wrapping::None)];
    if count > 1 {
        texts = texts.push(ty::body_small(format!("{count} pinned notes")).color(p.on_surface_variant));
    }
    container(
        row![
            container(svg_icon(ICON_PIN_OUTLINED, 16.0, p.on_primary_container))
                .width(Length::Fixed(28.0))
                .height(Length::Fixed(28.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_| card_style(p.primary_container, 999.0)),
            container(texts).width(Length::Fill).clip(true),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([10, 14])
    .style(move |_| card_style(p.surface_container_high, 0.0))
    .into()
}

fn is_frameless_media(app: &ZaloApp, msg: &ChatMessage) -> bool {
    if msg.recalled {
        return false;
    }
    msg.attachment.as_ref().is_some_and(|a| {
        matches!(a.kind.as_deref(), Some("photo" | "gif" | "video"))
            && a.display_image_url()
                .is_some_and(|u| app.image_cache.contains_key(u))
    })
}

fn is_sticker(app: &ZaloApp, msg: &ChatMessage) -> bool {
    !msg.recalled
        && msg.attachment.as_ref().is_some_and(|a| {
            a.kind.as_deref() == Some("sticker")
                && a.display_image_url()
                    .is_some_and(|u| app.image_cache.contains_key(u))
        })
}

fn bubble_card_style(bg: Color, radius: Radius, match_state: SearchMatchState<'_>, p: M3Palette) -> container::Style {
    let mut st = card_style(bg, radius);
    match match_state {
        SearchMatchState::Focused { .. } => {
            st.border.width = 2.5;
            st.border.color = p.tertiary;
        }
        SearchMatchState::Matched { .. } => {
            st.border.width = 1.5;
            st.border.color = with_alpha(p.tertiary, 0.65);
        }
        SearchMatchState::None => {}
    }
    st
}

/// Renders message text with `rich_text` span highlights when in-chat search matches it,
/// or a plain `ty::body_large` with zero overhead otherwise.
fn highlighted_body_text<'a>(
    body: &'a str,
    base_color: Color,
    match_state: SearchMatchState<'a>,
    p: M3Palette,
) -> Element<'a, Message> {
    let Some(query) = match_state.query() else {
        return ty::body_large(body).color(base_color).into();
    };
    let ranges = find_highlight_ranges(body, query);
    if ranges.is_empty() {
        return ty::body_large(body).color(base_color).into();
    }

    let focused = match_state.is_focused();
    let (hl_bg, hl_fg, hl_font) = if focused {
        (hex(0xFFD54F), hex(0x1F1B00), SEMIBOLD)
    } else {
        (p.tertiary_container, p.on_tertiary_container, MEDIUM)
    };

    let mut spans: Vec<iced::widget::text::Span<'a, Message, iced::Font>> =
        Vec::with_capacity(ranges.len() * 2 + 1);
    let mut cursor = 0usize;
    for (start, end) in ranges {
        if start > cursor && start <= body.len() {
            spans.push(span(&body[cursor..start]));
        }
        if start < end && end <= body.len() {
            spans.push(
                span(&body[start..end])
                    .font(hl_font)
                    .color(hl_fg)
                    .background(hl_bg)
                    .border(Border {
                        radius: 4.0.into(),
                        ..Default::default()
                    })
                    .padding([0, 2]),
            );
        }
        cursor = end;
    }
    if cursor < body.len() {
        spans.push(span(&body[cursor..]));
    }

    rich_text(spans)
        .size(15.5)
        .font(ty::ROBOTO)
        .color(base_color)
        .into()
}

/// One message (`MessageRow`): selection check, group avatar slot, the bubble and its reactions.
fn view_message_item<'a>(
    app: &'a ZaloApp,
    thread: &'a ThreadSummary,
    msg: &'a ChatMessage,
    first_of_run: bool,
    last_of_run: bool,
    p: M3Palette,
    max_bubble: f32,
    match_state: SearchMatchState<'a>,
) -> Element<'a, Message> {
    let is_group = thread.kind == "group";
    let is_self = msg.is_self;
    let selection = app.multi_select_mode;
    let selected = app.selected_msg_ids.contains(&msg.id);

    let the_bubble = bubble(app, thread, msg, first_of_run, last_of_run, p, max_bubble, match_state);
    let on_click = if selection {
        Message::ToggleSelectMessage(msg.id.clone())
    } else {
        Message::ToggleMessageActions(msg.id.clone())
    };
    let clickable = mouse_area(the_bubble)
        .on_press(on_click.clone())
        .on_right_press(on_click);

    let mut bubble_col = column![]
        .spacing(2)
        .align_x(if is_self { Alignment::End } else { Alignment::Start });
    if let SearchMatchState::Focused { ordinal, total, .. } = match_state {
        bubble_col = bubble_col.push(
            container(
                ty::label_small(format!("Match {ordinal} / {total}"))
                    .font(SEMIBOLD)
                    .color(p.on_tertiary_container),
            )
            .padding([2, 8])
            .style(move |_| card_style(p.tertiary_container, 999.0)),
        );
    }
    bubble_col = bubble_col.push(clickable);
    if !msg.reactions.is_empty() {
        bubble_col = bubble_col.push(
            container(reactions_row(thread, msg, p)).padding(Padding {
                top: 2.0,
                right: 10.0,
                bottom: 0.0,
                left: 10.0,
            }),
        );
    }

    let mut line = row![].align_y(Alignment::End).width(Length::Fill);
    if is_self {
        line = line.push(horizontal_space()).push(bubble_col);
    } else {
        if is_group {
            let slot: Element<'a, Message> = if last_of_run {
                avatar_widget(
                    &msg.from_name,
                    None,
                    &msg.from_id,
                    false,
                    28.0,
                    app.settings.hide_avatars,
                    &p,
                )
            } else {
                horizontal_space().into()
            };
            line = line.push(container(slot).width(Length::Fixed(36.0)));
        }
        line = line.push(bubble_col).push(horizontal_space());
    }

    let mut outer = row![].align_y(Alignment::Center).width(Length::Fill);
    if selection {
        let (icon, tint) = if selected {
            (ICON_CHECK_CIRCLE, p.primary)
        } else {
            (ICON_RECORD, with_alpha(p.on_surface_variant, 0.35))
        };
        outer = outer.push(
            container(svg_icon(icon, 22.0, tint)).padding(Padding {
                top: 0.0,
                right: 8.0,
                bottom: 0.0,
                left: 4.0,
            }),
        );
    }
    outer = outer.push(line);

    let highlight = if selected {
        with_alpha(p.primary_container, 0.45)
    } else if match_state.is_focused() {
        with_alpha(p.tertiary_container, 0.42)
    } else if match_state.is_matched() {
        with_alpha(p.tertiary_container, 0.16)
    } else {
        Color::TRANSPARENT
    };
    let framed = container(outer)
        .width(Length::Fill)
        .padding(if match_state.is_matched() { [3, 4] } else { [0, 0] })
        .style(move |_| card_style(highlight, 20.0));
    let framed: Element<'a, Message> = if selection {
        mouse_area(framed)
            .on_press(Message::ToggleSelectMessage(msg.id.clone()))
            .into()
    } else {
        framed.into()
    };

    container(framed)
        .width(Length::Fill)
        .padding(Padding {
            top: if first_of_run { 8.0 } else { 2.0 },
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        })
        .into()
}

/// Computes the flush row layout `(msg_idx, width, height)` for an album of 2..=9 photos.
fn album_grid_rows(indices: &[usize], max_bubble: f32) -> (f32, Vec<Vec<(usize, f32, f32)>>) {
    const GAP: f32 = 3.0;
    let n = indices.len();
    let (base_w, raw_rows): (f32, Vec<Vec<(usize, f32, f32)>>) = match n {
        2 => (
            136.0 * 2.0 + GAP,
            vec![vec![(indices[0], 136.0, 136.0), (indices[1], 136.0, 136.0)]],
        ),
        3 => {
            let w = 136.0 * 2.0 + GAP;
            (
                w,
                vec![
                    vec![(indices[0], w, 148.0)],
                    vec![(indices[1], 136.0, 136.0), (indices[2], 136.0, 136.0)],
                ],
            )
        }
        4 => (
            136.0 * 2.0 + GAP,
            vec![
                vec![(indices[0], 136.0, 136.0), (indices[1], 136.0, 136.0)],
                vec![(indices[2], 136.0, 136.0), (indices[3], 136.0, 136.0)],
            ],
        ),
        5 => {
            let w = 92.0 * 3.0 + GAP * 2.0;
            let half = (w - GAP) / 2.0;
            (
                w,
                vec![
                    vec![(indices[0], half, 112.0), (indices[1], half, 112.0)],
                    vec![
                        (indices[2], 92.0, 92.0),
                        (indices[3], 92.0, 92.0),
                        (indices[4], 92.0, 92.0),
                    ],
                ],
            )
        }
        6 => (
            92.0 * 3.0 + GAP * 2.0,
            vec![
                vec![
                    (indices[0], 92.0, 92.0),
                    (indices[1], 92.0, 92.0),
                    (indices[2], 92.0, 92.0),
                ],
                vec![
                    (indices[3], 92.0, 92.0),
                    (indices[4], 92.0, 92.0),
                    (indices[5], 92.0, 92.0),
                ],
            ],
        ),
        7 => {
            let w = 92.0 * 3.0 + GAP * 2.0;
            (
                w,
                vec![
                    vec![(indices[0], w, 116.0)],
                    vec![
                        (indices[1], 92.0, 92.0),
                        (indices[2], 92.0, 92.0),
                        (indices[3], 92.0, 92.0),
                    ],
                    vec![
                        (indices[4], 92.0, 92.0),
                        (indices[5], 92.0, 92.0),
                        (indices[6], 92.0, 92.0),
                    ],
                ],
            )
        }
        8 => {
            let w = 92.0 * 3.0 + GAP * 2.0;
            let half = (w - GAP) / 2.0;
            (
                w,
                vec![
                    vec![(indices[0], half, 108.0), (indices[1], half, 108.0)],
                    vec![
                        (indices[2], 92.0, 92.0),
                        (indices[3], 92.0, 92.0),
                        (indices[4], 92.0, 92.0),
                    ],
                    vec![
                        (indices[5], 92.0, 92.0),
                        (indices[6], 92.0, 92.0),
                        (indices[7], 92.0, 92.0),
                    ],
                ],
            )
        }
        _ => {
            let w = 92.0 * 3.0 + GAP * 2.0;
            let rows = indices
                .chunks(3)
                .map(|chunk| chunk.iter().map(|&idx| (idx, 92.0, 92.0)).collect())
                .collect();
            (w, rows)
        }
    };

    let scale = (max_bubble / base_w).min(1.0);
    if scale >= 0.999 {
        (base_w, raw_rows)
    } else {
        let scaled = raw_rows
            .into_iter()
            .map(|r| {
                r.into_iter()
                    .map(|(idx, w, h)| (idx, (w * scale).floor(), (h * scale).floor()))
                    .collect()
            })
            .collect();
        ((base_w * scale).floor(), scaled)
    }
}

/// Multi-photo M3E Album Grid bubble for 2..=9 consecutive photo-only messages.
#[allow(clippy::too_many_arguments)]
fn view_album_item<'a>(
    app: &'a ZaloApp,
    thread: &'a ThreadSummary,
    messages: &'a [ChatMessage],
    indices: &[usize],
    first_of_run: bool,
    last_of_run: bool,
    p: M3Palette,
    max_bubble: f32,
    match_state: SearchMatchState<'a>,
) -> Element<'a, Message> {
    let is_group = thread.kind == "group";
    let first_msg = &messages[indices[0]];
    let last_msg = &messages[*indices.last().unwrap()];
    let is_self = first_msg.is_self;

    let container_bg = if is_self {
        p.chat.outgoing
    } else {
        p.chat.incoming
    };
    let radius = grouped_bubble_radius(is_self, first_of_run, last_of_run);
    let show_sender = is_group
        && !is_self
        && first_of_run
        && !first_msg.from_name.is_empty()
        && !app.settings.hide_names;

    let (grid_w, layout_rows) = album_grid_rows(indices, max_bubble);
    let row_count = layout_rows.len();

    let mut grid_col = column![].spacing(3).width(Length::Fixed(grid_w));
    for (r_idx, layout_row) in layout_rows.into_iter().enumerate() {
        let col_count = layout_row.len();
        let mut tile_row = row![].spacing(3);
        for (c_idx, (msg_idx, tile_w, tile_h)) in layout_row.into_iter().enumerate() {
            let msg = &messages[msg_idx];
            let att = msg.attachment.as_ref();
            let url = att.and_then(|a| a.display_image_url()).unwrap_or_default();
            let full_url = att
                .and_then(|a| a.remote_href())
                .unwrap_or(url)
                .to_string();
            let title = att
                .and_then(|a| a.title.clone())
                .unwrap_or_else(|| "Photo".to_string());

            let inner_r = 4.0_f32;
            let tl = if r_idx == 0 && c_idx == 0 && !show_sender {
                radius.top_left
            } else {
                inner_r
            };
            let tr = if r_idx == 0 && c_idx + 1 == col_count && !show_sender {
                radius.top_right
            } else {
                inner_r
            };
            let br = if r_idx + 1 == row_count && c_idx + 1 == col_count {
                radius.bottom_right
            } else {
                inner_r
            };
            let bl = if r_idx + 1 == row_count && c_idx == 0 {
                radius.bottom_left
            } else {
                inner_r
            };
            let tile_radii = [tl, tr, br, bl];

            let tile_visual: Element<'a, Message> = match app
                .image_cache
                .get(url)
                .and_then(|b| rounded_image(b, tile_w, Some(tile_h), tile_h, tile_radii))
            {
                Some((handle, _)) => image::Image::new(handle)
                    .width(Length::Fixed(tile_w))
                    .height(Length::Fixed(tile_h))
                    .content_fit(iced::ContentFit::Fill)
                    .into(),
                None => {
                    let placeholder_r = Radius {
                        top_left: tl,
                        top_right: tr,
                        bottom_right: br,
                        bottom_left: bl,
                    };
                    container(svg_icon(ICON_PHOTO, 24.0, p.on_surface_variant))
                        .width(Length::Fixed(tile_w))
                        .height(Length::Fixed(tile_h))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |_| card_style(p.surface_container_high, placeholder_r))
                        .into()
                }
            };

            let clickable_tile = mouse_area(
                button(tile_visual)
                    .padding(0)
                    .on_press(Message::OpenLightbox {
                        url: full_url,
                        title,
                    })
                    .style(|_theme, _status| button::Style::default()),
            )
            .on_right_press(Message::ToggleMessageActions(msg.id.clone()));

            tile_row = tile_row.push(clickable_tile);
        }
        grid_col = grid_col.push(tile_row);
    }

    // One shared timestamp + DeliveryIcon pill at the bottom-right of the album grid.
    let pill_bg = Color::from_rgba(0.0, 0.0, 0.0, 0.55);
    let pill = container(bubble_footer(app, last_msg, Color::WHITE, pill_bg))
        .padding([3, 8])
        .style(move |_| card_style(pill_bg, 999.0));
    let grid_with_pill: Element<'a, Message> = stack![
        grid_col,
        container(pill)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End)
            .align_y(Alignment::End)
            .padding(8),
    ]
    .into();

    let mut album_inner = column![].width(Length::Fixed(grid_w));
    if show_sender {
        album_inner = album_inner.push(
            container(ty::one_line(
                ty::label_large(first_msg.from_name.as_str())
                    .font(SEMIBOLD)
                    .color(sender_name_color(&first_msg.from_id, p.chat.dark)),
            ))
            .padding(Padding {
                top: 8.0,
                right: 12.0,
                bottom: 4.0,
                left: 12.0,
            }),
        );
    }
    album_inner = album_inner.push(grid_with_pill);

    let album_bubble = container(album_inner)
        .clip(true)
        .style(move |_| bubble_card_style(container_bg, radius, match_state, p));

    let mut bubble_col = column![album_bubble]
        .spacing(0)
        .align_x(if is_self { Alignment::End } else { Alignment::Start });

    // Surface any reactions attached to photos inside the album.
    for &msg_idx in indices {
        let m = &messages[msg_idx];
        if !m.reactions.is_empty() {
            bubble_col = bubble_col.push(
                container(reactions_row(thread, m, p)).padding(Padding {
                    top: 2.0,
                    right: 10.0,
                    bottom: 0.0,
                    left: 10.0,
                }),
            );
        }
    }

    let mut line = row![].align_y(Alignment::End).width(Length::Fill);
    if is_self {
        line = line.push(horizontal_space()).push(bubble_col);
    } else {
        if is_group {
            let slot: Element<'a, Message> = if last_of_run {
                avatar_widget(
                    &first_msg.from_name,
                    None,
                    &first_msg.from_id,
                    false,
                    28.0,
                    app.settings.hide_avatars,
                    &p,
                )
            } else {
                horizontal_space().into()
            };
            line = line.push(container(slot).width(Length::Fixed(36.0)));
        }
        line = line.push(bubble_col).push(horizontal_space());
    }

    container(line)
        .width(Length::Fill)
        .padding(Padding {
            top: if first_of_run { 8.0 } else { 2.0 },
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        })
        .into()
}

/// Time (+ saved mark + delivery checks) shown at the end of every bubble.
fn bubble_footer<'a>(
    app: &'a ZaloApp,
    msg: &'a ChatMessage,
    meta: Color,
    check_bg: Color,
) -> Element<'a, Message> {
    let mut r = row![].spacing(3).align_y(Alignment::Center);
    if app.settings.saved_messages.iter().any(|s| s.id == msg.id) {
        r = r.push(svg_icon(ICON_BOOKMARK, 12.0, meta));
    }
    r = r.push(ty::label_small(format_clock(msg.ts)).font(ty::ROBOTO).color(meta));
    if msg.is_self && !msg.recalled {
        if let Some(deliv) = DeliveryState::for_message(msg) {
            let w = if deliv == DeliveryState::Sent { 12.0 } else { 18.0 };
            r = r
                .push(container(horizontal_space()).width(Length::Fixed(1.0)))
                .push(svg_raw(delivery_icon_svg(deliv, meta, check_bg), w, 12.0));
        }
    }
    r.into()
}

/// `TextWithFooter`: the time sits on the text's last line when it fits, else on its own line.
fn text_with_footer<'a>(
    body: Element<'a, Message>,
    text_len: usize,
    multiline: bool,
    footer: Element<'a, Message>,
    max_inner: f32,
) -> Element<'a, Message> {
    // ~7.6px per character at 15.5px Roboto; the footer needs ~70px.
    let fits_inline = !multiline && (text_len as f32) * 7.6 + 78.0 <= max_inner;
    if fits_inline {
        row![body, footer]
            .spacing(8)
            .align_y(Alignment::End)
            .into()
    } else {
        column![
            body,
            container(footer).width(Length::Fill).align_x(Alignment::End),
        ]
        .spacing(2)
        .into()
    }
}

/// `QuoteBlock`: a 4px bar, sender in `labelLarge` SemiBold and up to 3 lines of text.
fn quote_block<'a>(
    from: &str,
    body: &str,
    on_outgoing: bool,
    content: Color,
    p: M3Palette,
) -> Element<'a, Message> {
    let bar = if on_outgoing {
        p.chat.on_outgoing
    } else {
        p.primary
    };
    let bg = if on_outgoing {
        Color::from_rgba(1.0, 1.0, 1.0, 0.18)
    } else {
        with_alpha(p.chat.chat_bg, 0.65)
    };
    let quoted = if body.is_empty() {
        "Attachment".to_string()
    } else {
        truncate_chars(body, 160)
    };
    container(
        row![
            container(horizontal_space())
                .width(Length::Fixed(4.0))
                .height(Length::Fill)
                .style(move |_| card_style(bar, 0.0)),
            container(
                column![
                    ty::label_large(if from.is_empty() {
                        "Message".to_string()
                    } else {
                        from.to_string()
                    })
                    .font(SEMIBOLD)
                    .color(content)
                    .wrapping(Wrapping::None),
                    ty::body_medium(quoted).color(content),
                ]
                .spacing(1),
            )
            .padding([6, 10]),
        ]
        .height(Length::Shrink),
    )
    .clip(true)
    .style(move |_| card_style(bg, 10.0))
    .into()
}

/// The bubble itself (`Bubble` / `StickerBubble`), also drawn in the focused-message overlay.
#[allow(clippy::too_many_arguments)]
fn bubble<'a>(
    app: &'a ZaloApp,
    thread: &'a ThreadSummary,
    msg: &'a ChatMessage,
    first_of_run: bool,
    last_of_run: bool,
    p: M3Palette,
    max_bubble: f32,
    match_state: SearchMatchState<'a>,
) -> Element<'a, Message> {
    let is_group = thread.kind == "group";
    let is_self = msg.is_self;
    let obscured = app.settings.hide_messages && !app.peeked_msg_ids.contains(&msg.id);
    let container_bg = if is_self {
        p.chat.outgoing
    } else {
        p.chat.incoming
    };
    let content = if is_self {
        p.chat.on_outgoing
    } else {
        p.chat.on_incoming
    };
    let meta = with_alpha(content, 0.75);
    let radius = grouped_bubble_radius(is_self, first_of_run, last_of_run);
    let show_sender =
        is_group && !is_self && first_of_run && !msg.from_name.is_empty() && !app.settings.hide_names;
    let sender_label = || -> Element<'a, Message> {
        ty::one_line(
            ty::label_large(msg.from_name.as_str())
                .font(SEMIBOLD)
                .color(sender_name_color(&msg.from_id, p.chat.dark)),
        )
    };

    // "Hide messages": a dim placeholder until clicked (peek).
    if obscured {
        return mouse_area(
            container(
                row![
                    ty::body_large("Hidden message · click to show")
                        .font(ITALIC)
                        .color(meta),
                    bubble_footer(app, msg, meta, container_bg),
                ]
                .spacing(8)
                .align_y(Alignment::End),
            )
            .padding([8, 12])
            .style(move |_| bubble_card_style(container_bg, radius, match_state, p)),
        )
        .on_press(Message::PeekMessage(msg.id.clone()))
        .into();
    }

    // Stickers stand alone, with the time under them.
    if is_sticker(app, msg) {
        let att = msg.attachment.as_ref().expect("sticker attachment");
        let url = att.display_image_url().unwrap_or_default();
        let mut col = column![].spacing(2).align_x(if is_self {
            Alignment::End
        } else {
            Alignment::Start
        });
        if show_sender {
            col = col.push(container(sender_label()).padding([0, 4]));
        }
        if let Some(bytes) = app.image_cache.get(url) {
            col = col.push(
                image::Image::new(cached_image(bytes))
                    .width(Length::Fixed(148.0))
                    .height(Length::Fixed(148.0))
                    .content_fit(iced::ContentFit::Contain),
            );
        }
        col = col.push(
            container(
                ty::label_small(format_clock(msg.ts))
                    .font(ty::ROBOTO)
                    .color(p.on_surface_variant),
            )
            .padding([0, 4]),
        );
        return col.into();
    }

    // Edge-to-edge photo / GIF / video, clipped by the bubble shape, with a time pill.
    if is_frameless_media(app, msg) {
        let att = msg.attachment.as_ref().expect("media attachment");
        let url = att.display_image_url().unwrap_or_default();
        let media_w = 280.0_f32.min(max_bubble);
        let mut col = column![].width(Length::Fixed(media_w));
        if show_sender || msg.quote.is_some() {
            let mut header = column![].spacing(2);
            if show_sender {
                header = header.push(sender_label());
            }
            if let Some(q) = &msg.quote {
                header = header.push(quote_block(&q.from_name, &q.text, is_self, content, p));
            }
            col = col.push(container(header).padding(Padding {
                top: 8.0,
                right: 12.0,
                bottom: 4.0,
                left: 12.0,
            }));
        }
        let caption = msg.text.trim();
        // The picture's own corners follow the bubble, except where a header or caption meets it.
        let has_header = show_sender || msg.quote.is_some();
        let has_caption = !caption.is_empty();
        let img_radii = [
            if has_header { 0.0 } else { radius.top_left },
            if has_header { 0.0 } else { radius.top_right },
            if has_caption { 0.0 } else { radius.bottom_right },
            if has_caption { 0.0 } else { radius.bottom_left },
        ];
        let fixed_h = match (att.width, att.height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => {
                Some((media_w * h as f32 / w as f32).clamp(120.0, 360.0))
            }
            _ => None,
        };
        let img: Element<'a, Message> = match app
            .image_cache
            .get(url)
            .and_then(|b| rounded_image(b, media_w, fixed_h, 360.0, img_radii))
        {
            Some((handle, draw_h)) => {
                let picture = image::Image::new(handle)
                    .width(Length::Fixed(media_w))
                    .height(Length::Fixed(draw_h))
                    .content_fit(iced::ContentFit::Fill);
                let full_url = att.remote_href().unwrap_or(url).to_string();
                let title = att.title.clone().unwrap_or_else(|| "Photo".to_string());
                button(picture)
                    .padding(0)
                    .on_press(Message::OpenLightbox {
                        url: full_url,
                        title,
                    })
                    .style(|_theme, _status| button::Style::default())
                    .into()
            }
            None => horizontal_space().into(),
        };
        let media: Element<'a, Message> = if caption.is_empty() {
            let pill_bg = Color::from_rgba(0.0, 0.0, 0.0, 0.5);
            let pill = container(bubble_footer(app, msg, Color::WHITE, pill_bg))
                .padding([3, 8])
                .style(move |_| card_style(pill_bg, 999.0));
            stack![
                img,
                container(pill)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::End)
                    .align_y(Alignment::End)
                    .padding(8),
            ]
            .into()
        } else {
            img
        };
        col = col.push(media);
        if !caption.is_empty() {
            col = col.push(
                container(text_with_footer(
                    highlighted_body_text(caption, content, match_state, p),
                    caption.chars().count(),
                    caption.contains('\n'),
                    bubble_footer(app, msg, meta, container_bg),
                    media_w - 24.0,
                ))
                .padding([8, 12]),
            );
        }
        return container(col)
            .clip(true)
            .style(move |_| bubble_card_style(container_bg, radius, match_state, p))
            .into();
    }

    // Regular bubble.
    let mut inner = column![].spacing(0);
    if show_sender {
        inner = inner.push(container(sender_label()).padding(Padding {
            top: 0.0,
            right: 0.0,
            bottom: 2.0,
            left: 0.0,
        }));
    }
    if let Some(q) = &msg.quote {
        inner = inner.push(
            container(quote_block(&q.from_name, &q.text, is_self, content, p)).padding(Padding {
                top: 0.0,
                right: 0.0,
                bottom: 6.0,
                left: 0.0,
            }),
        );
    }

    let footer = bubble_footer(app, msg, meta, container_bg);
    if msg.recalled {
        if let Some(orig) = msg.recalled_text.as_deref().filter(|s| !s.is_empty()) {
            // "Keep recalled messages": the original stays readable but dimmed, with a tag.
            inner = inner
                .push(
                    row![
                        svg_icon(ICON_UNDO, 14.0, meta),
                        ty::label_small("Recalled").font(ITALIC).color(meta),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center),
                )
                .push(container(horizontal_space()).height(Length::Fixed(4.0)))
                .push(highlighted_body_text(orig, with_alpha(content, 0.6), match_state, p))
                .push(container(footer).width(Length::Fill).align_x(Alignment::End));
        } else {
            inner = inner.push(text_with_footer(
                ty::body_large("Message recalled").font(ITALIC).color(meta).into(),
                16,
                false,
                footer,
                max_bubble - 24.0,
            ));
        }
    } else {
        if let Some(att) = &msg.attachment {
            inner = inner
                .push(view_attachment(app, thread, att, msg, content, p))
                .push(container(horizontal_space()).height(Length::Fixed(4.0)));
        }
        let body_text = msg.text.trim_end();
        let body: Element<'a, Message> = if body_text.is_empty() {
            horizontal_space().width(Length::Fixed(0.0)).into()
        } else {
            highlighted_body_text(body_text, content, match_state, p)
        };
        inner = inner.push(text_with_footer(
            body,
            body_text.chars().count(),
            body_text.contains('\n'),
            footer,
            max_bubble - 24.0,
        ));

        if let Some(translated) = app.translations.get(&msg.id) {
            inner = inner.push(
                container(
                    column![
                        row![
                            svg_icon(ICON_TRANSLATE, 12.0, meta),
                            ty::label_small("Translated").color(meta),
                        ]
                        .spacing(4)
                        .align_y(Alignment::Center),
                        ty::body_medium(translated.as_str()).color(content),
                    ]
                    .spacing(2),
                )
                .padding(Padding {
                    top: 6.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: 0.0,
                }),
            );
        }

        if !is_self {
            let otp = msg
                .otp
                .clone()
                .or_else(|| msg.attachment.as_ref().and_then(|a| a.otp.clone()))
                .or_else(|| extract_otp_code(&msg.text));
            if let Some(code) = otp {
                inner = inner.push(container(otp_chip(code, p)).padding(Padding {
                    top: 8.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: 0.0,
                }));
            }
        }
    }

    container(inner)
        .padding([8, 12])
        .max_width(max_bubble)
        .style(move |_| bubble_card_style(container_bg, radius, match_state, p))
        .into()
}

/// `OtpCopyChip`: tonal pill with a copy icon and the code.
fn otp_chip<'a>(code: String, p: M3Palette) -> Element<'a, Message> {
    button(
        row![
            svg_icon(ICON_COPY, 16.0, p.on_secondary_container),
            ty::label_large(format!("Copy code {code}")).color(p.on_secondary_container),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([8, 14])
    .on_press(Message::CopyText(code))
    .style(tonal_button_style(p, false))
    .into()
}

/// `Reactions`: round chips under the bubble with a 2px ring in the chat background.
fn reactions_row<'a>(
    thread: &'a ThreadSummary,
    msg: &'a ChatMessage,
    p: M3Palette,
) -> Element<'a, Message> {
    let mut r = row![].spacing(4);
    for rx in &msg.reactions {
        let label = if rx.count > 1 {
            format!("{} {}", rx.emoji, rx.count)
        } else {
            rx.emoji.clone()
        };
        let bg = if rx.mine {
            p.secondary_container
        } else {
            p.chat.incoming
        };
        let fg = p.chat.on_incoming;
        r = r.push(
            button(ty::label_medium(truncate_chars(&label, 18)).color(fg))
                .padding([3, 8])
                .on_press(Message::SendReaction {
                    tref: thread.thread_ref(),
                    msg_id: msg.id.clone(),
                    reaction: rx.key.clone(),
                })
                .style(move |_theme, status| button::Style {
                    background: Some(Background::Color(match status {
                        button::Status::Hovered => lerp_color(bg, fg, 0.08),
                        _ => bg,
                    })),
                    text_color: fg,
                    border: Border {
                        radius: 999.0.into(),
                        width: 2.0,
                        color: p.chat.chat_bg,
                    },
                    ..Default::default()
                }),
        );
    }
    r.into()
}

/// `TypingBubble`: three dots in an incoming bubble.
fn typing_bubble<'a>(
    app: &'a ZaloApp,
    is_group: bool,
    who: &str,
    now: i64,
    p: M3Palette,
) -> Element<'a, Message> {
    let phase = (now / 150) as usize;
    let mut dots = row![].spacing(5);
    for i in 0..3usize {
        let alpha = if (phase + 3 - i) % 3 == 0 { 0.9 } else { 0.35 };
        dots = dots.push(
            container(horizontal_space())
                .width(Length::Fixed(8.0))
                .height(Length::Fixed(8.0))
                .style(move |_| card_style(with_alpha(p.chat.on_incoming, alpha * 0.7), 999.0)),
        );
    }
    let bubble = container(dots)
        .padding([14, 16])
        .style(move |_| card_style(p.chat.incoming, 18.0));
    let mut r = row![].align_y(Alignment::End);
    if is_group {
        r = r.push(
            container(avatar_widget(
                who,
                None,
                who,
                false,
                28.0,
                app.settings.hide_avatars,
                &p,
            ))
            .width(Length::Fixed(36.0)),
        );
    }
    container(r.push(bubble))
        .padding(Padding {
            top: 8.0,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        })
        .into()
}

/// `FocusedMessageOverlay`: dimmed backdrop, a reaction pill, the bubble and a floating toolbar.
fn focused_message_overlay<'a>(
    app: &'a ZaloApp,
    thread: &'a ThreadSummary,
    msg: &'a ChatMessage,
    p: M3Palette,
    max_bubble: f32,
) -> Element<'a, Message> {
    let is_group = thread.kind == "group";
    let dismiss = Message::ToggleMessageActions(msg.id.clone());
    let scrim = mouse_area(
        container(horizontal_space())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| card_style(Color::from_rgba(0.0, 0.0, 0.0, 0.55), 0.0)),
    )
    .on_press(dismiss);

    let mut col = column![]
        .spacing(14)
        .width(Length::Fill)
        .align_x(if msg.is_self {
            Alignment::End
        } else {
            Alignment::Start
        });

    if !msg.recalled {
        let mut reacts = row![].spacing(2).align_y(Alignment::Center);
        for (rkey, emoji) in QUICK_REACTIONS {
            let mine = msg.reactions.iter().any(|r| r.mine && r.key == rkey);
            reacts = reacts.push(
                button(
                    container(text(emoji).size(24).shaping(iced::widget::text::Shaping::Advanced))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .width(Length::Fixed(44.0))
                .height(Length::Fixed(44.0))
                .padding(0)
                .on_press(Message::SendReaction {
                    tref: thread.thread_ref(),
                    msg_id: msg.id.clone(),
                    reaction: rkey.to_string(),
                })
                .style(icon_button_style(
                    p,
                    if mine { Some(p.primary_container) } else { None },
                )),
            );
        }
        if app.settings.custom_reactions {
            reacts = reacts.push(
                text_input("✨", &app.custom_react_input)
                    .on_input(Message::CustomReactInputChanged)
                    .on_submit(Message::SendCustomReaction {
                        tref: thread.thread_ref(),
                        msg_id: msg.id.clone(),
                    })
                    .width(Length::Fixed(64.0))
                    .padding([8, 10])
                    .size(14)
                    .style(pill_input_style(p, 999.0)),
            );
        }
        col = col.push(opaque(
            container(reacts)
                .padding([6, 8])
                .style(move |_| elevated(p.surface_container_high, 28.0, 6.0)),
        ));
    }

    col = col.push(opaque(
        container(bubble(
            app,
            thread,
            msg,
            true,
            true,
            p,
            max_bubble.min(310.0),
            SearchMatchState::None,
        ))
        .style(
            move |_| container::Style {
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.35),
                    offset: Vector::new(0.0, 4.0),
                    blur_radius: 16.0,
                },
                border: Border {
                    radius: 20.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        ),
    ));

    // Floating toolbar actions, in Android's order.
    let mut items: Vec<Element<'a, Message>> = Vec::new();
    if !msg.recalled {
        items.push(toolbar_item(ICON_REPLY, "Reply", false, Message::StartReply(msg.clone()), p));
        if !msg.text.trim().is_empty() && msg.attachment.is_none() {
            items.push(toolbar_item(ICON_COPY, "Copy", false, Message::CopyText(msg.text.clone()), p));
        }
        items.push(toolbar_item(
            ICON_FORWARD,
            "Forward",
            false,
            Message::OpenForwardModal(vec![msg.id.clone()]),
            p,
        ));
        if app.settings.translation_enabled && !msg.text.trim().is_empty() {
            items.push(toolbar_item(
                ICON_TRANSLATE,
                "Translate",
                false,
                Message::TranslateMessage {
                    msg_id: msg.id.clone(),
                    text: msg.text.clone(),
                },
                p,
            ));
        }
        if app.settings.notes_reminders_enabled {
            items.push(toolbar_item(
                ICON_REMINDER,
                "Remind me",
                false,
                Message::OpenReminderModal {
                    thread_key: thread.key(),
                    thread_name: thread.name.clone(),
                    text: msg.text.clone(),
                },
                p,
            ));
        }
        if app.settings.saved_messages_enabled {
            items.push(toolbar_item(
                ICON_BOOKMARK,
                "Save",
                false,
                Message::BookmarkMessage {
                    thread_key: thread.key(),
                    thread_name: thread.name.clone(),
                    msg: msg.clone(),
                },
                p,
            ));
        }
        if is_group && !msg.text.trim().is_empty() {
            items.push(toolbar_item(
                ICON_PIN_OUTLINED,
                "Pin note",
                false,
                Message::PinMessageAsNote {
                    group_id: thread.id.clone(),
                    text: msg.text.clone(),
                },
                p,
            ));
        }
    }
    items.push(toolbar_item(
        ICON_CHECK_CIRCLE,
        "Select",
        false,
        Message::StartMultiSelect(msg.id.clone()),
        p,
    ));
    if !msg.recalled && msg.is_self {
        items.push(toolbar_item(
            ICON_UNDO,
            "Recall",
            true,
            Message::RecallMessage {
                tref: thread.thread_ref(),
                msg_id: msg.id.clone(),
            },
            p,
        ));
    }
    items.push(toolbar_item(
        ICON_DELETE,
        "Delete for me",
        true,
        Message::DeleteMessage {
            tref: thread.thread_ref(),
            msg_id: msg.id.clone(),
        },
        p,
    ));

    let toolbar = container(
        scrollable(row(items).spacing(0).align_y(Alignment::Center)).direction(
            scrollable::Direction::Horizontal(scrollable::Scrollbar::new().width(0).scroller_width(0)),
        ),
    )
    .padding([4, 8])
    .max_width(640)
    .style(move |_| elevated(p.surface_container, 999.0, 6.0));
    col = col.push(opaque(toolbar));

    let centered = container(col)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(16)
        .align_y(Alignment::Center);

    stack![scrim, centered]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn elevated(bg: Color, radius: f32, blur: f32) -> container::Style {
    container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            radius: radius.into(),
            width: 0.0,
            color: Color::TRANSPARENT,
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.30),
            offset: Vector::new(0.0, 3.0),
            blur_radius: blur * 2.0,
        },
        ..Default::default()
    }
}

/// `ToolbarActionItem`: a 20px icon over a `labelSmall` label.
fn toolbar_item<'a>(
    icon: &'static str,
    label: &'a str,
    destructive: bool,
    msg: Message,
    p: M3Palette,
) -> Element<'a, Message> {
    let tint = if destructive { p.error } else { p.on_surface };
    button(
        column![
            svg_icon(icon, 20.0, tint),
            ty::label_small(label).color(tint).wrapping(Wrapping::None),
        ]
        .spacing(2)
        .align_x(Alignment::Center),
    )
    .padding([6, 8])
    .on_press(msg)
    .style(menu_item_button_style(p, 16.0))
    .into()
}

/// Card shared by file, link, contact and poll attachments: a translucent tint of the bubble text.
fn attachment_card<'a>(
    content: impl Into<Element<'a, Message>>,
    fg: Color,
) -> Element<'a, Message> {
    container(content)
        .padding([10, 12])
        .style(move |_| card_style(with_alpha(fg, 0.10), 14.0))
        .into()
}

fn view_attachment<'a>(
    app: &'a ZaloApp,
    thread: &'a ThreadSummary,
    att: &'a Attachment,
    msg: &'a ChatMessage,
    fg: Color,
    p: M3Palette,
) -> Element<'a, Message> {
    let kind = if att.kind.as_deref() == Some("call") || att.call.is_some() {
        "call"
    } else {
        att.kind.as_deref().unwrap_or("")
    };
    let sub = with_alpha(fg, 0.72);
    match kind {
        "photo" | "gif" | "sticker" | "video" => {
            // Shown framed only while the picture is not cached yet (frameless otherwise).
            attachment_card(
                row![
                    svg_icon(ICON_PHOTO, 18.0, fg),
                    ty::body_medium(if app.settings.data_saver {
                        "Media not loaded (Data saver)"
                    } else {
                        "Loading media…"
                    })
                    .color(fg),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                fg,
            )
        }
        "voice" => {
            let dur = att.duration.unwrap_or(0).max(0) as u64 / 1000;
            let href = att.href.clone().unwrap_or_default();
            let mut play = button(
                container(svg_icon(ICON_MIC, 22.0, p.chat.outgoing))
                    .width(Length::Fixed(40.0))
                    .height(Length::Fixed(40.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .padding(0)
            .style(filled_icon_button_style(
                if msg.is_self {
                    p.chat.on_outgoing
                } else {
                    p.chat.chat_bg
                },
                p.chat.outgoing,
            ));
            if !href.is_empty() {
                play = play.on_press(Message::OpenExternalUrl(href));
            }
            row![
                play,
                column![
                    ty::body_medium("Voice message").font(MEDIUM).color(fg),
                    ty::label_small(format_duration_secs(dur)).color(sub),
                ]
                .spacing(1),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into()
        }
        "file" => {
            let name = att.title.as_deref().unwrap_or("Attachment");
            let size = att.size.map(format_bytes).unwrap_or_default();
            let ext = att
                .file_ext
                .clone()
                .unwrap_or_default()
                .to_ascii_uppercase();
            let href = att.href.clone().unwrap_or_default();
            let badge = container(
                ty::label_small(if ext.is_empty() { "FILE".to_string() } else { truncate_chars(&ext, 4) })
                    .font(ty::BOLD)
                    .color(p.on_primary_container),
            )
            .width(Length::Fixed(40.0))
            .height(Length::Fixed(40.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_| card_style(p.primary_container, 10.0));
            let card = row![
                badge,
                column![
                    ty::body_medium(truncate_chars(name, 40)).font(MEDIUM).color(fg),
                    ty::body_small(size).color(sub),
                ]
                .spacing(2),
            ]
            .spacing(10)
            .align_y(Alignment::Center);
            if href.is_empty() {
                attachment_card(card, fg)
            } else {
                button(attachment_card(card, fg))
                    .padding(0)
                    .on_press(Message::OpenExternalUrl(href))
                    .style(|_theme, _status| button::Style::default())
                    .into()
            }
        }
        "link" | "oa" | "zns" => {
            let title = att.title.as_deref().unwrap_or("Link");
            let desc = att.description.as_deref().unwrap_or("");
            let domain = att.domain.as_deref().unwrap_or("");
            let href = att.href.clone().unwrap_or_default();
            let cta = att.action_label.as_deref().unwrap_or("Open");
            let mut col = column![ty::body_medium(title).font(SEMIBOLD).color(fg)].spacing(4);
            if !desc.is_empty() {
                col = col.push(ty::body_small(truncate_chars(desc, 200)).color(sub));
            }
            if !domain.is_empty() {
                col = col.push(ty::label_small(domain).color(sub));
            }
            if !href.is_empty() {
                col = col.push(
                    button(ty::label_large(cta).color(p.on_secondary_container))
                        .padding([8, 14])
                        .on_press(Message::OpenExternalUrl(href))
                        .style(tonal_button_style(p, false)),
                );
            }
            attachment_card(col, fg)
        }
        "contact" | "card" => {
            let name = att.title.as_deref().unwrap_or("Contact card");
            let uid = att.user_id.clone().unwrap_or_default();
            let phone = att.phone.as_deref().unwrap_or("");
            let mut card = row![
                avatar_widget(
                    name,
                    None,
                    &format!("user:{uid}"),
                    false,
                    40.0,
                    app.settings.hide_avatars,
                    &p,
                ),
                column![
                    ty::body_medium(name).font(MEDIUM).color(fg),
                    ty::body_small(if phone.is_empty() { "Zalo contact" } else { phone }).color(sub),
                ]
                .spacing(2),
            ]
            .spacing(10)
            .align_y(Alignment::Center);
            if !uid.is_empty() {
                card = card.push(horizontal_space()).push(
                    button(ty::label_large("Message").color(p.on_secondary_container))
                        .padding([8, 14])
                        .on_press(Message::OpenUserThread {
                            user_id: uid,
                            name: name.to_string(),
                        })
                        .style(tonal_button_style(p, false)),
                );
            }
            attachment_card(card, fg)
        }
        "location" => {
            let title = att.title.as_deref().unwrap_or("Shared location");
            let href = att.href.clone().unwrap_or_default();
            let mut r = row![ty::body_medium(format!("📍 {title}")).color(fg)]
                .spacing(10)
                .align_y(Alignment::Center);
            if !href.is_empty() {
                r = r.push(
                    button(ty::label_large("Map").color(p.on_secondary_container))
                        .padding([8, 14])
                        .on_press(Message::OpenExternalUrl(href))
                        .style(tonal_button_style(p, false)),
                );
            }
            attachment_card(r, fg)
        }
        "call" => {
            let call = att.call.as_ref();
            let video = call.is_some_and(|c| c.video);
            let missed = call.is_some_and(|c| c.missed);
            let outgoing = call.map_or(msg.is_self, |c| c.outgoing || msg.is_self);
            let label = match (video, missed, outgoing) {
                (true, true, _) => "Missed video call",
                (false, true, _) => "Missed voice call",
                (true, false, true) => "Outgoing video call",
                (true, false, false) => "Incoming video call",
                (false, false, true) => "Outgoing voice call",
                (false, false, false) => "Incoming voice call",
            };
            let tint = if missed { p.error } else { fg };
            let call_icon = if video { ICON_VIDEOCAM } else { ICON_CALL };

            let mut info_col = column![ty::body_medium(label).font(MEDIUM).color(tint)].spacing(1);
            if let Some(dur_ms) = att.duration.filter(|&d| d > 0) {
                let secs = if dur_ms > 3_600 * 10 {
                    (dur_ms / 1000) as u64
                } else {
                    dur_ms as u64
                };
                info_col = info_col.push(ty::label_small(format_duration_secs(secs)).color(sub));
            }

            let header = row![
                container(svg_icon(call_icon, 20.0, tint))
                    .width(Length::Fixed(36.0))
                    .height(Length::Fixed(36.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(move |_| card_style(with_alpha(fg, 0.12), 999.0)),
                info_col,
            ]
            .spacing(10)
            .align_y(Alignment::Center);

            if thread.kind == "user" {
                let call_back_btn = button(
                    row![
                        svg_icon(call_icon, 16.0, p.on_secondary_container),
                        ty::label_medium("Call back")
                            .font(MEDIUM)
                            .color(p.on_secondary_container)
                            .wrapping(Wrapping::None),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([6, 12])
                .on_press(Message::StartCall {
                    user_id: thread.id.clone(),
                    video,
                })
                .style(tonal_button_style(p, false));

                attachment_card(
                    column![header, call_back_btn].spacing(8),
                    fg,
                )
            } else {
                header.into()
            }
        }
        "poll" => {
            if let Some(pref) = &att.poll {
                if let Some(detail) = app.polls.get(&pref.poll_id) {
                    return view_poll_card(app, detail, fg, p);
                }
                let pid = pref.poll_id;
                return attachment_card(
                    column![
                        row![
                            svg_icon(ICON_POLL, 18.0, fg),
                            ty::body_medium(if pref.question.is_empty() {
                                "Group poll".to_string()
                            } else {
                                pref.question.clone()
                            })
                            .font(SEMIBOLD)
                            .color(fg),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                        button(ty::label_large("Show poll").color(p.on_secondary_container))
                            .padding([8, 14])
                            .on_press(Message::FetchPoll(pid))
                            .style(tonal_button_style(p, false)),
                    ]
                    .spacing(8),
                    fg,
                );
            }
            ty::body_medium("Poll").color(fg).into()
        }
        _ => {
            let fallback = att
                .title
                .as_deref()
                .or(att.description.as_deref())
                .unwrap_or("Attachment");
            ty::body_medium(format!("📎 {fallback}")).color(fg).into()
        }
    }
}

fn view_poll_card<'a>(
    app: &'a ZaloApp,
    poll: &'a PollDetail,
    fg: Color,
    p: M3Palette,
) -> Element<'a, Message> {
    let sub = with_alpha(fg, 0.72);
    let mut col = column![
        row![
            svg_icon(ICON_POLL, 18.0, fg),
            ty::title_medium(poll.question.as_str()).color(fg),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        ty::body_small(format!(
            "{} votes · {}{}",
            poll.total_votes,
            if poll.closed || poll.expired {
                "Closed"
            } else {
                "Open"
            },
            if poll.anonymous { " · Anonymous" } else { "" }
        ))
        .color(sub),
    ]
    .spacing(8)
    .width(Length::Fixed(280.0));

    let can_vote = poll.can_vote && !poll.closed && !poll.expired;
    for opt in &poll.options {
        let pct = if poll.total_votes > 0 {
            (opt.votes as f32 / poll.total_votes as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let voted = opt.voted || poll.my_votes.contains(&opt.id);
        let bar_fill = if voted {
            with_alpha(fg, 0.28)
        } else {
            with_alpha(fg, 0.16)
        };
        // The option's share of votes fills the row like a progress bar.
        let fill = container(horizontal_space())
            .width(Length::FillPortion(((pct * 1000.0) as u16).max(1)))
            .height(Length::Fill)
            .style(move |_| card_style(bar_fill, 12.0));
        let rest = container(horizontal_space())
            .width(Length::FillPortion((((1.0 - pct) * 1000.0) as u16).max(1)))
            .height(Length::Fill);
        let label = row![
            svg_icon(if voted { ICON_CHECK_CIRCLE } else { ICON_RECORD }, 18.0, if voted { fg } else { with_alpha(fg, 0.4) }),
            container(ty::body_medium(opt.text.as_str()).color(fg)).width(Length::Fill),
            ty::label_medium(format!("{}%", (pct * 100.0).round() as i32)).color(sub),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let opt_body = stack![
            row![fill, rest].height(Length::Fill),
            container(label).padding([0, 10]).height(Length::Fill).align_y(Alignment::Center),
        ]
        .height(Length::Fixed(40.0));
        let mut opt_btn = button(opt_body)
            .width(Length::Fill)
            .padding(0)
            .style(move |_theme, _status| button::Style {
                background: Some(Background::Color(with_alpha(fg, 0.06))),
                border: Border {
                    radius: 12.0.into(),
                    width: 0.0,
                    color: Color::TRANSPARENT,
                },
                ..Default::default()
            });
        if can_vote {
            opt_btn = opt_btn.on_press(Message::VotePollOption {
                poll_id: poll.poll_id,
                option_id: opt.id,
            });
        }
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
                    .padding([8, 12])
                    .size(14)
                    .style(pill_input_style(p, 999.0)),
                button(ty::label_large("Add").color(p.on_secondary_container))
                    .padding([8, 14])
                    .on_press(Message::AddPollOption(pid))
                    .style(tonal_button_style(p, false)),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        );
    }

    if poll.can_close && !poll.closed {
        col = col.push(
            button(ty::label_large("Close poll").color(fg))
                .padding([8, 12])
                .on_press(Message::LockPoll(poll.poll_id))
                .style(menu_item_button_style(p, 999.0)),
        );
    }

    col.into()
}

/// A rounded surface floating above the composer (suggestions and drawers).
fn composer_drawer<'a>(
    content: impl Into<Element<'a, Message>>,
    bg: Color,
    radius: f32,
) -> Element<'a, Message> {
    container(
        container(content)
            .width(Length::Fill)
            .padding([8, 8])
            .style(move |_| card_style(bg, radius)),
    )
    .width(Length::Fill)
    .padding([4, 8])
    .into()
}

/// `AttachmentTile`: a 60px rounded square with an icon, and a label under it.
fn attachment_tile<'a>(
    icon: &'static str,
    label: &'a str,
    bg: Color,
    fg: Color,
    msg: Message,
    p: M3Palette,
) -> Element<'a, Message> {
    button(
        column![
            container(svg_icon(icon, 28.0, fg))
                .width(Length::Fixed(60.0))
                .height(Length::Fixed(60.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_| card_style(bg, 20.0)),
            ty::label_medium(label).color(p.on_surface).wrapping(Wrapping::None),
        ]
        .spacing(8)
        .align_x(Alignment::Center),
    )
    .padding([8, 6])
    .on_press(msg)
    .style(menu_item_button_style(p, 20.0))
    .into()
}

fn view_composer<'a>(
    app: &'a ZaloApp,
    thread: &'a ThreadSummary,
    p: M3Palette,
) -> Element<'a, Message> {
    let key = thread.key();
    let is_group = thread.kind == "group";
    let mut stack_col: Column<'a, Message> = column![].width(Length::Fill);

    // `@mention` suggestions in groups.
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
                        .take(5)
                        .collect();
                    if !matches.is_empty() {
                        let mut list = column![].spacing(0);
                        for m in matches {
                            list = list.push(
                                button(
                                    row![
                                        avatar_widget(
                                            &m.name,
                                            None,
                                            &m.id,
                                            false,
                                            32.0,
                                            app.settings.hide_avatars,
                                            &p,
                                        ),
                                        ty::body_large(m.name.as_str()).color(p.on_surface),
                                    ]
                                    .spacing(12)
                                    .align_y(Alignment::Center),
                                )
                                .width(Length::Fill)
                                .padding([8, 12])
                                .on_press(Message::InsertMention {
                                    name: m.name.clone(),
                                })
                                .style(menu_item_button_style(p, 12.0)),
                            );
                        }
                        stack_col = stack_col.push(composer_drawer(list, p.surface_container_high, 16.0));
                    }
                }
            }
        }
    }

    // `/` quick replies.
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
            let mut list = column![].spacing(0);
            for tpl in templates {
                list = list.push(
                    button(
                        column![
                            ty::label_large(format!("/{}", tpl.shortcut)).color(p.primary),
                            ty::body_medium(truncate_chars(&tpl.text, 80)).color(p.on_surface_variant),
                        ]
                        .spacing(2),
                    )
                    .width(Length::Fill)
                    .padding([8, 12])
                    .on_press(Message::ApplyQuickReply(tpl.text.clone()))
                    .style(menu_item_button_style(p, 12.0)),
                );
            }
            stack_col = stack_col.push(composer_drawer(list, p.surface_container_high, 16.0));
        }
    }

    // Drawers: attachments, contact cards, stickers, emoji.
    match app.composer_panel {
        ComposerPanel::None => {}
        ComposerPanel::Attachments => {
            let mut tiles = row![
                attachment_tile(
                    ICON_PHOTO,
                    "Photo & file",
                    p.primary_container,
                    p.on_primary_container,
                    Message::PickAttachmentFile,
                    p,
                ),
                attachment_tile(
                    ICON_PERSON,
                    "Contact",
                    p.secondary_container,
                    p.on_secondary_container,
                    Message::SetComposerPanel(ComposerPanel::ContactCard),
                    p,
                ),
                attachment_tile(
                    ICON_STICKER,
                    "Sticker",
                    p.tertiary_container,
                    p.on_tertiary_container,
                    Message::SetComposerPanel(ComposerPanel::Stickers),
                    p,
                ),
            ]
            .spacing(8);
            if is_group {
                tiles = tiles.push(attachment_tile(
                    ICON_POLL,
                    "Poll",
                    p.secondary_container,
                    p.on_secondary_container,
                    Message::OpenCreatePollModal,
                    p,
                ));
            }
            if app.settings.scheduled_enabled {
                tiles = tiles.push(attachment_tile(
                    ICON_SCHEDULE,
                    "Schedule",
                    p.primary_container,
                    p.on_primary_container,
                    Message::OpenScheduleModal,
                    p,
                ));
            }
            stack_col = stack_col.push(composer_drawer(
                container(tiles).padding([4, 8]),
                p.surface_container_low,
                28.0,
            ));
        }
        ComposerPanel::ContactCard => {
            let mut list = column![ty::title_small("Share a contact")
                .font(SEMIBOLD)
                .color(p.on_surface)]
            .spacing(4);
            let mut chips = row![].spacing(6);
            for f in app.friends.iter().take(24) {
                chips = chips.push(pill_chip(
                    f.name.clone(),
                    false,
                    Message::SendContactCard {
                        tref: thread.thread_ref(),
                        user_id: f.id.clone(),
                    },
                    p,
                ));
            }
            list = list.push(
                scrollable(chips).direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::new().width(3).scroller_width(3),
                )),
            );
            stack_col = stack_col.push(composer_drawer(
                container(list).padding([4, 8]),
                p.surface_container_low,
                28.0,
            ));
        }
        ComposerPanel::Stickers => {
            let search = container(
                row![
                    svg_icon(ICON_SEARCH, 18.0, p.on_surface_variant),
                    text_input("Search stickers", &app.sticker_query)
                        .on_input(Message::StickerSearchChanged)
                        .on_submit(Message::SearchStickers)
                        .size(14)
                        .padding(0)
                        .style(bare_input_style(p)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .height(Length::Fixed(42.0))
            .padding([0, 12])
            .align_y(Alignment::Center)
            .style(move |_| card_style(p.surface_container_high, 24.0));

            let mut col = column![search].spacing(8);
            let stickers: Vec<_> = if !app.sticker_results.is_empty() {
                app.sticker_results.iter().take(24).collect()
            } else {
                app.settings.favorite_stickers.iter().take(24).collect()
            };
            if stickers.is_empty() {
                col = col.push(
                    container(
                        ty::body_medium("Type a word (hi, love, haha…) and press Enter.")
                            .color(p.on_surface_variant),
                    )
                    .padding([4, 4]),
                );
            } else {
                let mut grid = row![].spacing(4);
                for st in stickers {
                    let preview: Element<'a, Message> = match app.image_cache.get(&st.url) {
                        Some(bytes) => image::Image::new(cached_image(bytes))
                            .width(Length::Fixed(64.0))
                            .height(Length::Fixed(64.0))
                            .content_fit(iced::ContentFit::Contain)
                            .into(),
                        None => container(horizontal_space())
                            .width(Length::Fixed(64.0))
                            .height(Length::Fixed(64.0))
                            .style(move |_| card_style(p.surface_container_high, 12.0))
                            .into(),
                    };
                    grid = grid.push(
                        button(preview)
                            .padding(4)
                            .on_press(Message::SendSticker {
                                tref: thread.thread_ref(),
                                sticker: st.clone(),
                            })
                            .style(menu_item_button_style(p, 12.0)),
                    );
                }
                col = col.push(scrollable(grid).direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::new().width(3).scroller_width(3),
                )));
            }
            stack_col = stack_col.push(composer_drawer(
                container(col).padding([4, 4]),
                p.surface_container_low,
                28.0,
            ));
        }
        ComposerPanel::Emoji => {
            let mut grid = row![].spacing(2);
            for em in QUICK_EMOJIS {
                grid = grid.push(
                    button(
                        container(text(em).size(24).shaping(iced::widget::text::Shaping::Advanced))
                            .width(Length::Fixed(40.0))
                            .height(Length::Fixed(40.0))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    )
                    .padding(2)
                    .on_press(Message::AppendEmoji(em.to_string()))
                    .style(menu_item_button_style(p, 12.0)),
                );
            }
            stack_col = stack_col.push(composer_drawer(
                scrollable(grid).direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::new().width(3).scroller_width(3),
                )),
                p.surface_container_low,
                28.0,
            ));
        }
    }

    let outgoing = p.chat.outgoing;
    let on_outgoing = p.chat.on_outgoing;
    let circle = |icon: &'static str, icon_size: f32, bg: Color, fg: Color, msg: Message| {
        button(
            container(svg_icon(icon, icon_size, fg))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .width(Length::Fixed(48.0))
        .height(Length::Fixed(48.0))
        .padding(0)
        .on_press(msg)
        .style(filled_icon_button_style(bg, fg))
    };

    let has_text = !app.composer_text.trim().is_empty();
    let field: Element<'a, Message> = if app.recording_voice {
        // `VoiceRecordingBar`
        let secs = ((now_ms() - app.recording_started_ms).max(0) / 1000) as u64;
        container(
            row![
                svg_icon(ICON_RECORD, 14.0, p.error),
                ty::body_large(format_duration_secs(secs)).color(p.on_surface),
                container(
                    ty::body_medium("Recording… press send to finish")
                        .color(p.on_surface_variant)
                        .wrapping(Wrapping::None),
                )
                .width(Length::Fill)
                .clip(true),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(48.0))
        .padding([0, 16])
        .align_y(Alignment::Center)
        .style(move |_| card_style(p.surface_container_high, 24.0))
        .into()
    } else {
        let panel_tint = |on: bool| if on { Some(with_alpha(p.on_surface, 0.10)) } else { None };
        let mut pill = column![];
        if let Some(reply) = &app.reply_to {
            pill = pill.push(reply_preview(reply, p));
        }
        pill = pill.push(
            row![
                button(svg_icon(ICON_EMOJI, 24.0, p.on_surface_variant))
                    .padding(12)
                    .on_press(Message::ToggleComposerPanel(ComposerPanel::Emoji))
                    .style(icon_button_style(
                        p,
                        panel_tint(matches!(app.composer_panel, ComposerPanel::Emoji)),
                    )),
                text_input("Message", &app.composer_text)
                    .id(text_input::Id::new(COMPOSER_INPUT_ID))
                    .on_input(Message::ComposerTextChanged)
                    .on_submit(Message::ComposerSubmit)
                    .size(15.5)
                    .padding([13, 0])
                    .style(bare_input_style(p)),
                button(svg_icon(ICON_STICKER, 24.0, p.on_surface_variant))
                    .padding(12)
                    .on_press(Message::ToggleComposerPanel(ComposerPanel::Stickers))
                    .style(icon_button_style(
                        p,
                        panel_tint(matches!(app.composer_panel, ComposerPanel::Stickers)),
                    )),
            ]
            .spacing(0)
            .align_y(Alignment::Center),
        );
        container(pill)
            .width(Length::Fill)
            .style(move |_| card_style(p.surface_container_high, 24.0))
            .into()
    };

    let attach_open = matches!(
        app.composer_panel,
        ComposerPanel::Attachments | ComposerPanel::ContactCard
    );
    let plus = circle(
        if attach_open { ICON_CLOSE } else { ICON_ADD },
        26.0,
        outgoing,
        on_outgoing,
        Message::ToggleComposerPanel(ComposerPanel::Attachments),
    );

    let trailing = if app.recording_voice {
        circle(ICON_SEND, 24.0, outgoing, on_outgoing, Message::ToggleVoiceRecording)
    } else if has_text {
        circle(ICON_SEND, 24.0, outgoing, on_outgoing, Message::SendMessage)
    } else {
        circle(ICON_MIC, 24.0, outgoing, on_outgoing, Message::ToggleVoiceRecording)
    };

    let mut composer_row = row![].spacing(8).align_y(Alignment::End);
    if !app.recording_voice {
        composer_row = composer_row.push(plus);
    }
    composer_row = composer_row.push(field).push(trailing);

    stack_col = stack_col.push(container(composer_row).width(Length::Fill).padding(Padding {
        top: 4.0,
        right: 8.0,
        bottom: 8.0,
        left: 8.0,
    }));

    container(stack_col)
        .width(Length::Fill)
        .style(move |_| card_style(p.chat.chat_bg, 0.0))
        .into()
}

/// `ReplyPreview`: inside the composer field, a `surfaceContainerHighest` card with a primary bar.
fn reply_preview<'a>(reply: &'a ChatMessage, p: M3Palette) -> Element<'a, Message> {
    let who = if reply.is_self {
        "You".to_string()
    } else if reply.from_name.is_empty() {
        "Message".to_string()
    } else {
        reply.from_name.clone()
    };
    let body = if reply.recalled {
        "Message recalled".to_string()
    } else if reply.text.trim().is_empty() {
        "Attachment".to_string()
    } else {
        truncate_chars(&reply.text.replace('\n', " "), 90)
    };
    container(
        container(
            row![
                container(horizontal_space())
                    .width(Length::Fixed(4.0))
                    .height(Length::Fixed(44.0))
                    .style(move |_| card_style(p.primary, 0.0)),
                container(
                    column![
                        ty::label_large(who).color(p.primary),
                        ty::body_small(body)
                            .color(p.on_surface)
                            .wrapping(Wrapping::None),
                    ]
                    .spacing(1),
                )
                .width(Length::Fill)
                .clip(true)
                .padding([0, 10]),
                icon_btn(ICON_CLOSE, p.on_surface_variant, Message::CancelReply, p),
            ]
            .align_y(Alignment::Center),
        )
        .clip(true)
        .style(move |_| card_style(p.surface_container_highest, 14.0)),
    )
    .padding(Padding {
        top: 8.0,
        right: 8.0,
        bottom: 0.0,
        left: 8.0,
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Attachment, Quote};

    fn photo_msg(id: &str, from_id: &str, is_self: bool, ts: i64) -> ChatMessage {
        ChatMessage {
            id: id.to_string(),
            from_id: from_id.to_string(),
            is_self,
            ts,
            attachment: Some(Attachment {
                kind: Some("photo".to_string()),
                thumb: Some(format!("https://cdn.example/{id}.jpg")),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn text_msg(id: &str, text: &str, ts: i64) -> ChatMessage {
        ChatMessage {
            id: id.to_string(),
            from_id: "u1".to_string(),
            ts,
            text: text.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn album_grouping_merges_consecutive_photos_and_splits_at_9() {
        let base = 1_700_000_000_000i64;
        // 11 consecutive photo-only messages within 1s each -> Album(0..9) + Album(9..11)
        let msgs: Vec<ChatMessage> = (0..11)
            .map(|i| photo_msg(&format!("p{i}"), "u1", false, base + i as i64 * 1_000))
            .collect();
        let flags = compute_bubble_grouping(&msgs);
        let items = group_messages_for_display(&msgs, &flags, true);

        assert_eq!(items.len(), 2);
        assert_eq!(items[0], MessageDisplayItem::Album((0..9).collect()));
        assert_eq!(items[1], MessageDisplayItem::Album(vec![9, 10]));
        assert_eq!(display_row_for_message(&items, 4), Some(0));
        assert_eq!(display_row_for_message(&items, 10), Some(1));
    }

    #[test]
    fn album_grouping_respects_10s_gap_sender_caption_quote_and_recall() {
        let base = 1_700_000_000_000i64;
        let mut captioned = photo_msg("p2", "u1", false, base + 2_000);
        captioned.text = "Look at this!".to_string();

        let mut recalled = photo_msg("p5", "u1", false, base + 5_000);
        recalled.recalled = true;

        let mut quoted = photo_msg("p6", "u1", false, base + 6_000);
        quoted.quote = Some(Quote {
            msg_id: "p0".to_string(),
            ..Default::default()
        });

        let msgs = vec![
            photo_msg("p0", "u1", false, base),
            photo_msg("p1", "u1", false, base + 1_000),        // pairs with p0 -> Album([0, 1])
            captioned,                                         // caption breaks album -> Single(2)
            photo_msg("p3", "u1", false, base + 3_000),        // alone before >10s gap -> Single(3)
            photo_msg("p4", "u1", false, base + 15_000),       // >10s after p3 -> Single(4)
            recalled,                                          // recalled -> Single(5)
            quoted,                                            // quoted -> Single(6)
            photo_msg("p7", "u2", false, base + 16_000),       // different sender -> Single(7)
            photo_msg("p8", "me", true, base + 17_000),        // self photo 1
            photo_msg("p9", "me", true, base + 22_000),        // self photo 2 (within 10s) -> Album([8, 9])
        ];
        let flags = compute_bubble_grouping(&msgs);
        let items = group_messages_for_display(&msgs, &flags, true);

        assert_eq!(
            items,
            vec![
                MessageDisplayItem::Album(vec![0, 1]),
                MessageDisplayItem::Single(2),
                MessageDisplayItem::Single(3),
                MessageDisplayItem::Single(4),
                MessageDisplayItem::Single(5),
                MessageDisplayItem::Single(6),
                MessageDisplayItem::Single(7),
                MessageDisplayItem::Album(vec![8, 9]),
            ]
        );

        // When allow_albums is false (e.g., multi-select), every message stays individual.
        let flat = group_messages_for_display(&msgs, &flags, false);
        assert_eq!(flat.len(), msgs.len());
        assert!(flat.iter().all(|it| matches!(it, MessageDisplayItem::Single(_))));
    }

    #[test]
    fn album_grid_rows_cover_all_counts_2_through_9() {
        for count in 2..=9usize {
            let indices: Vec<usize> = (0..count).collect();
            let (grid_w, rows) = album_grid_rows(&indices, 560.0);
            let total_tiles: usize = rows.iter().map(Vec::len).sum();
            assert_eq!(total_tiles, count);
            assert!(grid_w > 200.0 && grid_w <= 290.0);
        }
    }

    #[test]
    fn in_chat_search_matches_vietnamese_diacritics_and_attachments() {
        let base = 1_700_000_000_000i64;
        let mut file_msg = text_msg("m3", "", base + 3_000);
        file_msg.attachment = Some(Attachment {
            kind: Some("file".to_string()),
            title: Some("Báo cáo Tiếng Việt.pdf".to_string()),
            ..Default::default()
        });
        let mut recalled_msg = text_msg("m4", "", base + 4_000);
        recalled_msg.recalled = true;
        recalled_msg.recalled_text = Some("Hẹn gặp Đức nhé".to_string());

        let msgs = vec![
            text_msg("m0", "Chào Nguyễn Đức", base),
            text_msg("m1", "Hello world", base + 1_000),
            text_msg("m2", "Đức ăn cơm chưa?", base + 2_000),
            file_msg,
            recalled_msg,
        ];

        assert!(compute_in_chat_search_matches(&msgs, "   ").is_empty());
        assert_eq!(compute_in_chat_search_matches(&msgs, "duc"), vec![0, 2, 4]);
        assert_eq!(compute_in_chat_search_matches(&msgs, "tieng viet"), vec![3]);
        assert!(compute_in_chat_search_matches(&msgs, "nonexistent").is_empty());
    }

    #[test]
    fn search_cursor_stepping_and_anchor_bottom_scroll_offset() {
        // Wrap-around stepping on 4 matches
        assert_eq!(step_search_cursor(3, 4, false), 2);
        assert_eq!(step_search_cursor(0, 4, false), 3);
        assert_eq!(step_search_cursor(3, 4, true), 0);
        assert_eq!(step_search_cursor(1, 4, true), 2);
        assert_eq!(step_search_cursor(0, 0, true), 0);

        // Anchor-bottom relative scroll offset: newest (bottom) = 0.0, oldest (top) = 1.0
        assert!((compute_anchor_bottom_relative_y(9, 10) - 0.0).abs() < 1e-5);
        assert!((compute_anchor_bottom_relative_y(0, 10) - 1.0).abs() < 1e-5);
        assert!((compute_anchor_bottom_relative_y(5, 11) - 0.5).abs() < 1e-5);
        assert!((compute_anchor_bottom_relative_y(0, 1) - 0.0).abs() < 1e-5);
    }
}

