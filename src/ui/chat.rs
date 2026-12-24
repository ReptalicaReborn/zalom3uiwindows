//! Conversation pane, matching `ChatScreen.kt` on Android — GPUI port:
//! - `TopAppBar` on the chat background: back arrow, 36px avatar + `titleMedium` name + presence/typing
//!   line (click opens chat info), voice/video calls for 1:1, search (`Ctrl+F`) and the ⋮ chat menu.
//! - `SelectionTopBar` while selecting messages: close, "N selected", forward and delete.
//! - Animated in-chat search bar (`n / N` counter, `↑`/`↓` navigation), pinned group notes banner.
//! - Virtualized message list (`list(app.chat_list, ...)`) bottom-anchored to the newest message:
//!   plain day headers, grouped bubbles (`20px`/`4px` corners) up to 78% of the pane, time + saved +
//!   delivery checks, edge-to-edge photos & 2–9 photo album grids with a time pill, standalone stickers,
//!   quote blocks with a bar, inline search highlights, interactive polls, call-back cards, OTP copy
//!   chips, reaction chips under bubbles, and an animated typing bubble.
//! - Click or right-click a message for the focused-message overlay: dimmed backdrop, reaction pill,
//!   the elevated bubble, and a floating action toolbar (Reply, Copy, Forward, …, Recall, Delete for me).
//! - Bottom composer delegated to [`crate::ui::composer::view_composer`].

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    div, img, list, px, relative, Animation, AnimationExt as _, AnyElement, ClickEvent, Context, Div, Entity,
    HighlightStyle, ImageSource, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    ObjectFit,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, StyledText, Window,
};

use crate::models::{
    Attachment, ChatMessage, DeliveryState, Mention, PollDetail, ThreadSummary, QUICK_REACTIONS,
};
use crate::ui::composer;
use crate::ui::icons::{
    delivery_icon_svg, svg_icon, svg_raw, ICON_BACK, ICON_BOOKMARK, ICON_BROKEN_IMAGE, ICON_CALL,
    ICON_CHECK_CIRCLE, ICON_CLOSE, ICON_COPY, ICON_DELETE, ICON_DOWNLOAD, ICON_EXPAND_MORE, ICON_FORWARD, ICON_LINK, ICON_MORE_VERT, ICON_PAUSE,
    ICON_PHOTO, ICON_PIN_OUTLINED, ICON_PLAY, ICON_POLL, ICON_RADIO_UNCHECKED, ICON_RECORD,
    ICON_REMINDER, ICON_REPLY, ICON_SEARCH, ICON_SEND, ICON_TRANSLATE, ICON_UNDO, ICON_VIDEOCAM,
};
use crate::ui::motion::{self, Motion};
use crate::ui::pictures::{Missing, WALLPAPER_MAX_SIDE};
use crate::ui::runtime::InputOptions;
use crate::ui::theme::{
    elevation_shadow, grouped_bubble_radius, hex, sender_name_color, with_alpha, Color, M3Palette,
    Radius,
};
use crate::ui::thread_list::list_pane_width;
use crate::ui::typography::{self as ty, BOLD, MEDIUM, SEMIBOLD};
use crate::ui::widgets::{
    avatar, bare_input, button, col, filled_icon_button, hscroll_area, icon_button, pressable,
    rounded_image, rounded_image_contain, row, scroll_area, spacer, with_radius, ButtonKind,
};
use crate::ui::{Message, ThreadInfoState, ZaloApp};
use crate::utils::{
    compute_bubble_grouping, extract_http_urls, extract_otp_code, extract_zalo_group_link,
    find_highlight_ranges, fold_for_search, format_bytes, format_clock, format_day_divider,
    format_duration_secs, now_ms, utf16_span_to_utf8_range, BubbleGroupFlags,
};

/// Scrollable ID for the active chat message list.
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

/// Width of the chat info drawer (`chat_info.rs`).
const INFO_DRAWER_WIDTH: f32 = 320.0;

/// In a window narrower than this, the open chat takes the place of the chat list.
pub(super) const NARROW_WIDTH: f32 = 700.0;

/// Reserve room for the composer and message column after both dividers.
pub(super) fn can_dock_info(width: f32) -> bool {
    width - list_pane_width(width) - INFO_DRAWER_WIDTH - 2.0 >= 440.0
}

/// A logical row in the chat timeline: either a single message or a multi-photo album grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageDisplayItem {
    Single(usize),
    Album(Vec<usize>),
}

/// Returns the user-authored caption for a frameless photo/GIF/video message, stripping synthetic
/// `zalo-server` placeholders like `"[Photo]"`, `"[Video]"`, `"[GIF]"`, or local device URIs.
pub fn effective_media_caption(msg: &ChatMessage) -> Option<String> {
    if let Some(clean) = zalo_server::types::sanitize_caption(&msg.text) {
        if !clean.starts_with("[Photo] ")
            && !clean.starts_with("[Video] ")
            && !clean.starts_with("[GIF] ")
        {
            return Some(clean);
        }
    }
    msg.attachment
        .as_ref()
        .filter(|a| matches!(a.kind.as_deref(), Some("photo" | "gif" | "video")))
        .and_then(|a| a.title.as_deref())
        .and_then(zalo_server::types::sanitize_caption)
}

/// Returns the body text to render below a regular (non-frameless) attachment card, suppressing
/// synthetic `zalo-server` preview labels (`"[Voice message]"`, `"[File]"`, `"[Poll] ..."`,
/// `"[Link] ..."`, `"[Call] ..."`, etc.) when the rich card itself is already displayed.
pub fn effective_attachment_body_text(msg: &ChatMessage) -> Option<String> {
    let trimmed = msg.text.trim_end();
    if trimmed.is_empty() {
        return None;
    }
    let Some(att) = msg.attachment.as_ref() else {
        return Some(trimmed.to_string());
    };
    let kind = att.kind.as_deref().unwrap_or("");
    let is_rich_card = matches!(
        kind,
        "photo"
            | "gif"
            | "video"
            | "sticker"
            | "voice"
            | "file"
            | "link"
            | "embed"
            | "contact"
            | "location"
            | "call"
            | "poll"
    );
    if !is_rich_card {
        return Some(trimmed.to_string());
    }
    let clean = zalo_server::types::sanitize_caption(trimmed)?;
    let synthetic_prefix = match kind {
        "poll" => clean.starts_with("[Poll] "),
        "link" | "embed" => clean.starts_with("[Link] "),
        "file" => clean.starts_with("[File] "),
        "call" => clean.starts_with("[Call] "),
        "voice" => clean.starts_with("[Voice"),
        "location" => clean.starts_with("[Location] "),
        "contact" => clean.starts_with("[Contact] "),
        "photo" => clean.starts_with("[Photo] "),
        "video" => clean.starts_with("[Video] "),
        "gif" => clean.starts_with("[GIF] "),
        _ => false,
    };
    if synthetic_prefix {
        return None;
    }
    if att.title.as_deref().is_some_and(|t| t.trim() == clean)
        || att.href.as_deref().is_some_and(|h| h.trim() == clean)
    {
        return None;
    }
    Some(clean)
}

/// The text that the bubble of `msg` shows, next to what is attached.
pub fn shown_text(msg: &ChatMessage) -> Option<String> {
    match msg.attachment.as_ref().and_then(|a| a.kind.as_deref()) {
        Some("photo" | "gif" | "video") => effective_media_caption(msg),
        _ => effective_attachment_body_text(msg),
    }
}

/// What "Copy" copies: the text, or the address of a link without one.
fn text_to_copy(msg: &ChatMessage) -> Option<String> {
    let link = || {
        let link = msg.attachment.as_ref().filter(|a| matches!(a.kind.as_deref(), Some("link" | "embed")))?;
        link.href.clone().filter(|href| !href.trim().is_empty())
    };
    shown_text(msg).or_else(link)
}

/// Inserts zero-width break opportunities (`U+200B`) inside long unbroken tokens (URLs, hashes,
/// long strings without spaces) so GPUI wraps them inside narrow chat bubbles instead of
/// overflowing small windows. Never mutates the underlying `ChatMessage::text` used for copying.
pub fn soft_wrap_long_tokens(text: &str, max_run: usize) -> String {
    let max_run = max_run.max(8);
    let mut out = String::with_capacity(text.len());
    let mut run = 0usize;
    for ch in text.chars() {
        if ch.is_whitespace() {
            run = 0;
            out.push(ch);
            continue;
        }
        out.push(ch);
        run += 1;
        let is_break_punct = matches!(ch, '/' | '?' | '&' | '=' | '-' | '_' | '.' | ':' | ',' | ';');
        if (is_break_punct && run >= 8) || run >= max_run {
            out.push('\u{200B}');
            run = 0;
        }
    }
    out
}

/// Computes uncropped `(width, height)` for a single chat image fitting within `max_w x max_h`
/// while preserving the image's true aspect ratio (no `ObjectFit::Cover` cropping).
pub fn compute_media_draw_size(src_w: u32, src_h: u32, max_w: f32, max_h: f32) -> (f32, f32) {
    if src_w == 0 || src_h == 0 {
        return (max_w, 200.0_f32.min(max_h));
    }
    let sw = src_w as f32;
    let sh = src_h as f32;
    let scale = (max_w / sw).min(max_h / sh);
    let mut w = (sw * scale).round();
    let mut h = (sh * scale).round();
    // Keep very narrow or very flat images tappable while never exceeding max_w x max_h.
    w = w.clamp(96.0_f32.min(max_w), max_w);
    h = h.clamp(64.0_f32.min(max_h), max_h);
    (w, h)
}

/// Returns true when a message is eligible to be merged into a multi-photo album grid bubble:
/// non-recalled, no real caption text (synthetic `"[Photo]"` placeholders are ignored), no reply
/// quote, and a `kind == "photo"` attachment with an image URL.
pub fn is_album_photo_candidate(msg: &ChatMessage) -> bool {
    !msg.recalled
        && effective_media_caption(msg).is_none()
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

/// Computes a bottom-anchored relative scroll offset (`0.0` = newest/bottom, `1.0` = oldest/top).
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

fn default_subtitle(is_group: bool, info: Option<&ThreadInfoState>, now: i64) -> Option<String> {
    if is_group {
        info?.member_count().map(|count| format!("{count} members"))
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

/// Stops left-button mouse-down from bubbling to an outer message row click handler.
fn stop_bubble_click(el: impl IntoElement) -> Div {
    div()
        .on_mouse_down(MouseButton::Left, |_: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
        })
        .child(el)
}

#[derive(Clone)]
pub(super) struct ChatLayout {
    flags: Rc<Vec<BubbleGroupFlags>>,
    pub(super) display_items: Rc<Vec<MessageDisplayItem>>,
}

pub(super) type LayoutCache = super::Memo<(u64, u64, bool), ChatLayout>;

impl LayoutCache {
    pub(super) fn layout(
        &self,
        revision: u64,
        thread: u64,
        messages: &[ChatMessage],
        allow_albums: bool,
    ) -> ChatLayout {
        self.get((revision, thread, allow_albums), || {
            let flags = compute_bubble_grouping(messages);
            let display_items = group_messages_for_display(messages, &flags, allow_albums);
            ChatLayout {
                flags: Rc::new(flags),
                display_items: Rc::new(display_items),
            }
        })
    }
}

pub(super) fn thread_hash(key: &str) -> u64 {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

/// Search navigation and rendering share matches independently of album grouping.
pub(super) type SearchCache = super::Memo<(u64, u64, String), Rc<Vec<usize>>>;

impl SearchCache {
    pub(super) fn matches(
        &self,
        revision: u64,
        thread: u64,
        messages: &[ChatMessage],
        query: &str,
    ) -> Rc<Vec<usize>> {
        let query = query.trim();
        self.get((revision, thread, query.to_owned()), || {
            Rc::new(compute_in_chat_search_matches(messages, query))
        })
    }
}

/// Per-frame render environment shared with the virtualized timeline `list` closure.
struct ChatEnv {
    thread: ThreadSummary,
    thread_key: String,
    p: M3Palette,
    motion: Motion,
    now: i64,
    max_bubble: f32,
    display_items: Rc<Vec<MessageDisplayItem>>,
    flags: Rc<Vec<BubbleGroupFlags>>,
    search_query: String,
    search_matches: Rc<Vec<usize>>,
    active_cursor: usize,
    active_match_idx: Option<usize>,
    typing: Option<String>,
    total_rows: usize,
}

impl ChatEnv {
    fn match_state_for(&self, idx: usize) -> SearchMatchState<'_> {
        if self.search_matches.is_empty() {
            SearchMatchState::None
        } else if self.active_match_idx == Some(idx) {
            SearchMatchState::Focused {
                query: self.search_query.as_str(),
                ordinal: self.active_cursor + 1,
                total: self.search_matches.len(),
            }
        } else if self.search_matches.binary_search(&idx).is_ok() {
            SearchMatchState::Matched {
                query: self.search_query.as_str(),
            }
        } else {
            SearchMatchState::None
        }
    }
}

/// The empty center pane shown before any chat is picked (`NoChatSelected`).
pub fn view_no_chat_selected(p: &M3Palette, cx: &Context<ZaloApp>) -> AnyElement {
    use super::ContactsTab;
    let action = |id: &'static str, icon, label: &'static str, tab, kind| {
        super::widgets::button_with_icon(
            id, Some(icon), label, kind, p, Message::OpenContacts(tab), cx,
        ).w_full()
    };
    col()
        .size_full()
        .bg(p.chat.chat_bg)
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .child(div().size(px(64.0)).rounded(px(20.0))
            .flex().items_center().justify_center()
            .bg(p.primary_container)
            .child(svg_icon(super::icons::ICON_CHAT, 32.0, p.on_primary_container)))
        .child(ty::headline_small("Start a conversation").text_color(p.on_surface))
        .child(ty::body_medium("Select a chat or press Ctrl+K to search.")
            .text_color(p.on_surface_variant))
        .child(col().w(px(240.0)).pt(px(10.0)).gap(px(8.0))
            .child(action("welcome-new-chat", super::icons::ICON_EDIT, "New chat",
                ContactsTab::Friends, ButtonKind::Filled))
            .child(action("welcome-group", super::icons::ICON_PEOPLE, "Create group",
                ContactsTab::NewGroup, ButtonKind::Tonal))
            .child(action("welcome-invite", ICON_LINK, "Join group by link",
                ContactsTab::JoinLink, ButtonKind::Tonal)))
        .into_any_element()
}

/// The conversation pane for `thread`.
pub fn view_chat_pane(
    app: &ZaloApp,
    thread: &ThreadSummary,
    p: &M3Palette,
    narrow: bool,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let p = *p;
    let motion = app.motion();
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
            - if app.chat_info_open && can_dock_info(app.window_width) {
                INFO_DRAWER_WIDTH + 1.0
            } else {
                0.0
            }
    };
    let row_chrome = 16.0
        + if is_group { 36.0 } else { 0.0 }
        + if app.multi_select_mode { 34.0 } else { 0.0 };
    let avail_w = (pane_w - row_chrome).max(120.0);
    let max_bubble = (avail_w * 0.80).min(560.0).min(avail_w);

    let typing = app
        .typing_by_thread
        .get(&key)
        .filter(|(_, ts)| now - *ts < 6_000)
        .map(|(who, _)| who.clone());

    // ---- Messages, grouping, and in-chat search matches
    let messages = app
        .messages_by_thread
        .get(&key)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let key_hash = thread_hash(&key);
    let allow_albums = !app.multi_select_mode && !app.settings.hide_messages;
    let ChatLayout { flags, display_items } =
        app.chat_layout.layout(app.chat_layout_rev, key_hash, messages, allow_albums);
    let query = if app.in_chat_search_open {
        app.in_chat_search_query.trim()
    } else {
        ""
    };
    let search_matches = app.chat_search.matches(app.chat_layout_rev, key_hash, messages, query);
    let active_cursor = if search_matches.is_empty() {
        0
    } else {
        app.in_chat_search_cursor.min(search_matches.len() - 1)
    };
    let active_match_idx = search_matches.get(active_cursor).copied();

    let total_rows = display_items.len() + usize::from(typing.is_some());

    // ---- Sync virtualized `app.chat_list` with exact display row count
    // Item index `ix` == display row index from `group_messages_for_display`, plus optional typing row.
    let (old_count, old_key, old_media_gen) = app.chat_list_rows.get();
    let prepended = app.chat_list_prepended.replace(false);
    if key_hash != old_key || old_count == usize::MAX {
        app.chat_list.reset(total_rows);
        app.chat_list_rows.set((total_rows, key_hash, app.chat_media_gen));
    } else if prepended && total_rows > old_count && old_media_gen == app.chat_media_gen {
        let delta = total_rows - old_count;
        // Splice at `0..0` so `ListState` shifts the scroll anchor down by `delta` and keeps
        // the user's viewport locked onto the exact message they were reading.
        app.chat_list.splice(0..0, delta);
        if delta < total_rows {
            app.chat_list.splice(delta..delta + 1, 1);
        }
        app.chat_list_rows.set((total_rows, key_hash, app.chat_media_gen));
    } else if !prepended && total_rows > old_count && old_media_gen == app.chat_media_gen {
        app.chat_list.splice(old_count..old_count, total_rows - old_count);
        app.chat_list_rows.set((total_rows, key_hash, app.chat_media_gen));
    } else if total_rows != old_count || old_media_gen != app.chat_media_gen {
        app.chat_list.splice(0..old_count, total_rows);
        app.chat_list_rows.set((total_rows, key_hash, app.chat_media_gen));
    }

    // ---- Top bar (crossfade between normal top bar and multi-select action bar)
    let sel_presence = motion::presence(
        "chat-sel-bar",
        app.multi_select_mode,
        motion::duration::SHORT4,
        window,
        cx,
    );
    let sel_t = sel_presence.progress.clamp(0.0, 1.0);
    let mut header = div().w_full().h(px(64.0)).flex_none().relative().overflow_hidden();
    if sel_t < 1.0 {
        header = header.child(
            div()
                .size_full()
                .opacity(1.0 - sel_t)
                .child(chat_top_bar(app, thread, info, typing.as_deref(), &p, motion, cx)),
        );
    }
    if sel_presence.should_render() && sel_t > 0.0 {
        header = header.child(
            div()
                .id("chat-sel-bar-layer")
                .occlude()
                .absolute()
                .inset_0()
                .top(px((1.0 - sel_t) * -10.0))
                .opacity(sel_t)
                .child(selection_top_bar(app, &p, motion, cx)),
        );
    }

    let mut top_section = col().w_full().flex_none().child(header);

    // ---- Animated in-chat search bar
    let search_presence = motion::presence(
        "chat-in-search",
        app.in_chat_search_open,
        motion::duration::SHORT4,
        window,
        cx,
    );
    if search_presence.should_render() {
        let st = search_presence.progress.clamp(0.0, 1.0);
        top_section = top_section.child(
            div()
                .w_full()
                .h(px(54.0 * st))
                .overflow_hidden()
                .opacity(st)
                .child(in_chat_search_bar(
                    app,
                    search_matches.len(),
                    active_cursor,
                    &p,
                    motion,
                    window,
                    cx,
                )),
        );
    }

    // ---- Pinned group board notes banner
    if let Some(info) = info {
        if is_group {
            top_section = top_section.children(pinned_banner(info, &p, motion, cx));
        }
    }

    // ---- Virtualized timeline body
    let timeline: AnyElement = if total_rows == 0 {
        let note = |text: &'static str| ty::body_medium(text).text_color(p.on_surface_variant);
        let empty = col().size_full().items_center().justify_center().gap(px(16.0)).p(px(40.0));
        if app.messages_by_thread.contains_key(&key) {
            empty.child(note("No messages yet. Say hello!"))
        } else if app.chats_not_loaded.contains(&key) {
            let again = Message::SelectThread(thread.thread_ref());
            empty
                .child(note("The messages couldn't be loaded."))
                .child(button("chat-load-again", "Try again", ButtonKind::Tonal, &p, again, cx))
        } else {
            // Not at once: most chats are there before anyone could see it.
            let indicator = crate::ui::widgets::loading_indicator("chat-loading", 48.0, &p);
            let delay = Animation::new(std::time::Duration::from_millis(600));
            empty.child(div().child(indicator).with_animation(
                ("chat-loading-delay", key_hash),
                delay,
                |el, t| el.opacity((2.0 * t - 1.0).max(0.0)),
            ))
        }
        .into_any_element()
    } else {
        let env = Rc::new(ChatEnv {
            thread: thread.clone(),
            thread_key: key.clone(),
            p,
            motion,
            now,
            max_bubble,
            display_items,
            flags,
            search_query: query.to_owned(),
            search_matches,
            active_cursor,
            active_match_idx,
            typing,
            total_rows,
        });
        let render_row = cx.processor(move |app: &mut ZaloApp, ix: usize, window, cx| {
            render_timeline_row(app, &env, ix, window, cx)
        });
        let mut timeline_wrap = div()
            .size_full()
            .relative()
            .child(list(app.chat_list.clone(), render_row).size_full());
        if app.loading_older_threads.contains(&key) {
            timeline_wrap = timeline_wrap.child(
                div()
                    .absolute()
                    .top(px(8.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        row()
                            .gap(px(8.0))
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded_full()
                            .bg(p.surface_container_high)
                            .shadow(elevation_shadow(&p, 1))
                            .child(crate::ui::widgets::loading_indicator("chat-older-spin", 16.0, &p))
                            .child(
                                ty::label_medium("Loading earlier messages\u{2026}")
                                    .text_color(p.on_surface_variant),
                            ),
                    ),
            );
        }
        // Floating "scroll to bottom" button (+ unread pill), animated in/out with `motion::presence`.
        let jump_visible = app.chat_scrolled_up;
        let jump = motion::presence(
            "chat-jump-bottom",
            jump_visible,
            motion::duration::SHORT4,
            window,
            cx,
        );
        if jump.should_render() {
            let t = jump.progress.clamp(0.0, 1.0);
            if t > 0.0 {
                // Keep the last non-zero count while fading out so the pill doesn't flicker.
                let unread = app.chat_unread_below;
                let mut stack = col().items_center().gap(px(4.0));
                if unread > 0 {
                    let label = if unread > 99 { "99+".to_string() } else { unread.to_string() };
                    stack = stack.child(crate::ui::widgets::count_badge(
                        label,
                        p.primary,
                        p.on_primary,
                    ));
                }
                let btn = pressable("chat-jump-bottom-btn", p.on_surface_variant)
                    .surface(p.surface_container_high)
                    .border_1()
                    .border_color(with_alpha(p.outline_variant, 0.6))
                    .radius(20.0)
                    .pressed_radius(14.0)
                    .motion(motion)
                    .size(px(40.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .shadow(elevation_shadow(&p, 3))
                    .on_click_msg(Message::ScrollChatToBottom, cx)
                    .child(svg_icon(ICON_EXPAND_MORE, 24.0, p.on_surface));
                stack = stack.child(btn);
                timeline_wrap = timeline_wrap.child(
                    div()
                        .id("chat-jump-bottom")
                        .occlude()
                        .absolute()
                        .right(px(16.0))
                        .bottom(px(12.0 - (1.0 - t) * 12.0))
                        .opacity(t)
                        .child(stack),
                );
            }
        }
        timeline_wrap.into_any_element()
    };

    // ---- Wallpaper behind the messages: this chat's own, or the one for all chats
    let wallpaper = app
        .settings
        .per_chat_wallpapers
        .get(&key)
        .or(app.settings.wallpaper_path.as_ref())
        .and_then(|path| app.image_or_load(path, WALLPAPER_MAX_SIDE))
        .map(|image| {
            img(ImageSource::Render(image))
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .object_fit(ObjectFit::Cover)
        });

    // ---- Bottom composer (shared component in `composer.rs`)
    let composer_el = composer::view_composer(app, thread, &p, window, cx);

    let mut pane = div()
        .size_full()
        .relative()
        .bg(p.chat.chat_bg)
        .child(
            col()
                .size_full()
                .child(top_section)
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .w_full()
                        .relative()
                        .overflow_hidden()
                        .children(wallpaper)
                        .child(div().size_full().relative().child(timeline)),
                )
                .child(composer_el),
        );

    // ---- Focused-message overlay (long-press / click action menu) with enter & exit presence
    let focused_msg: Option<ChatMessage> = if app.multi_select_mode {
        None
    } else {
        app.expanded_msg_id
            .as_deref()
            .and_then(|id| messages.iter().find(|m| m.id == id))
            .cloned()
    };
    let last_focused: Entity<Option<ChatMessage>> =
        window.use_keyed_state("chat-focus-last-msg", cx, |_, _| None::<ChatMessage>);
    if let Some(ref m) = focused_msg {
        if last_focused.read(cx).as_ref().map(|x| x.id.as_str()) != Some(m.id.as_str()) {
            let m = m.clone();
            last_focused.update(cx, |s, _| *s = Some(m));
        }
    }
    let focus_presence = motion::presence(
        "chat-focus-overlay",
        focused_msg.is_some(),
        motion::duration::SHORT4,
        window,
        cx,
    );
    if focus_presence.should_render() {
        let shown_msg = focused_msg.or_else(|| last_focused.read(cx).clone());
        if let Some(msg) = shown_msg {
            pane = pane.child(focused_message_overlay(
                app,
                thread,
                &msg,
                &p,
                motion,
                max_bubble,
                focus_presence.progress,
                window,
                cx,
            ));
        }
    }

    pane.into_any_element()
}

// ============================================================================
// Top bars, search bar, pinned banner
// ============================================================================

/// The chat's `TopAppBar`, drawn on the chat background.
fn chat_top_bar(
    app: &ZaloApp,
    thread: &ThreadSummary,
    info: Option<&ThreadInfoState>,
    typing: Option<&str>,
    p: &M3Palette,
    motion: Motion,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let is_group = thread.kind == "group";
    let now = now_ms();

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

    let mut title_col = col().flex_1().min_w(px(0.0)).child(
        ty::title_medium(chat_display_name(app, thread))
            .text_color(p.on_surface)
            .truncate(),
    );
    if let Some((s, c)) = subtitle {
        title_col = title_col.child(ty::body_small(s).text_color(c).truncate());
    }

    let title_btn = pressable("chat-header-title", p.on_surface)
        .radius(12.0)
        .motion(motion)
        .flex_1()
        .min_w(px(0.0))
        .px(px(6.0))
        .py(px(6.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .on_click_msg(Message::ToggleChatInfo, cx)
        .child(avatar(
            &thread.name,
            app.avatar_image(&thread.avatar),
            &thread.key(),
            is_group,
            36.0,
            app.settings.hide_avatars,
            p,
        ))
        .child(title_col);

    let mut bar = row()
        .w_full()
        .h(px(64.0))
        .px(px(4.0))
        .gap(px(4.0))
        .bg(p.chat.chat_bg)
        .border_b_1()
        .border_color(p.outline_variant);
    if app.window_width < NARROW_WIDTH {
        bar = bar.child(
            icon_button("chat-back", ICON_BACK, p.on_surface, p, Message::CloseActiveThread, cx)
                .motion(motion),
        );
    }
    bar = bar.child(title_btn);

    if !is_group {
        bar = bar
            .child(
                icon_button(
                    "chat-call-voice",
                    ICON_CALL,
                    p.on_surface_variant,
                    p,
                    Message::StartCall {
                        user_id: thread.id.clone(),
                        video: false,
                    },
                    cx,
                )
                .motion(motion),
            )
            .child(
                icon_button(
                    "chat-call-video",
                    ICON_VIDEOCAM,
                    p.on_surface_variant,
                    p,
                    Message::StartCall {
                        user_id: thread.id.clone(),
                        video: true,
                    },
                    cx,
                )
                .motion(motion),
            );
    }

    bar.child(
        icon_button(
            "chat-search-toggle",
            ICON_SEARCH,
            p.on_surface_variant,
            p,
            Message::ToggleInChatSearch,
            cx,
        )
        .selected(app.in_chat_search_open)
        .motion(motion),
    )
    .child(
        icon_button(
            "chat-info-toggle",
            ICON_MORE_VERT,
            p.on_surface_variant,
            p,
            Message::ToggleChatInfo,
            cx,
        )
        .selected(app.chat_info_open)
        .motion(motion),
    )
    .into_any_element()
}

/// `SelectionTopBar`: `surfaceContainerHigh`, close, "N selected", forward and delete.
fn selection_top_bar(
    app: &ZaloApp,
    p: &M3Palette,
    motion: Motion,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let count = app.selected_msg_ids.len();
    row()
        .w_full()
        .h(px(64.0))
        .px(px(4.0))
        .gap(px(4.0))
        .bg(p.surface_container_high)
        .child(
            icon_button("sel-exit", ICON_CLOSE, p.on_surface, p, Message::ExitMultiSelect, cx)
                .motion(motion),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .px(px(12.0))
                .child(ty::title_large(format!("{count} selected")).text_color(p.on_surface)),
        )
        .child(
            icon_button(
                "sel-forward",
                ICON_FORWARD,
                p.on_surface_variant,
                p,
                Message::BatchForwardSelected,
                cx,
            )
            .motion(motion),
        )
        .child(
            icon_button(
                "sel-delete",
                ICON_DELETE,
                p.on_surface_variant,
                p,
                Message::BatchDeleteSelected,
                cx,
            )
            .motion(motion),
        )
        .into_any_element()
}

/// `InChatSearchBar`: a `surfaceContainer` strip with a 42px rounded field, `n / N` counter,
/// and Previous (`↑`) / Next (`↓`) match buttons.
fn in_chat_search_bar(
    app: &ZaloApp,
    match_count: usize,
    active_cursor: usize,
    p: &M3Palette,
    motion: Motion,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let has_query = !app.in_chat_search_query.trim().is_empty();
    let has_matches = match_count > 0;

    let input = app.text_input(
        IN_CHAT_SEARCH_INPUT_ID,
        &app.in_chat_search_query,
        InputOptions::placeholder("Search in chat"),
        Message::InChatSearchChanged,
        Some(Message::InChatSearchSubmit),
        window,
        cx,
    );

    let mut field_row = row()
        .flex_1()
        .min_w(px(0.0))
        .h(px(42.0))
        .px(px(12.0))
        .gap(px(8.0))
        .rounded(px(24.0))
        .bg(p.surface_container_high)
        .child(svg_icon(ICON_SEARCH, 18.0, p.on_surface_variant))
        .child(bare_input(&input).text_size(px(14.0)));

    if has_query {
        let counter_text = if has_matches {
            format!("{} / {}", active_cursor + 1, match_count)
        } else {
            "0 / 0".to_string()
        };
        let (badge_bg, badge_fg) = if has_matches {
            (with_alpha(p.primary_container, 0.7), p.primary)
        } else {
            (with_alpha(p.error_container, 0.7), p.error)
        };
        field_row = field_row.child(
            div()
                .flex_none()
                .px(px(7.0))
                .py(px(2.0))
                .rounded_full()
                .bg(badge_bg)
                .child(
                    ty::label_medium(counter_text)
                        .font_weight(MEDIUM)
                        .text_color(badge_fg)
                        .whitespace_nowrap(),
                ),
        );
    }

    let nav_tint = if has_matches {
        p.on_surface_variant
    } else {
        with_alpha(p.on_surface_variant, 0.35)
    };
    let prev_btn = pressable("chat-search-prev", p.on_surface_variant)
        .radius(18.0)
        .size(px(36.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .disabled(!has_matches)
        .motion(motion)
        .on_click_msg(Message::InChatSearchPrev, cx)
        .child(svg_icon(ICON_ARROW_UP, 22.0, nav_tint));

    let next_btn = pressable("chat-search-next", p.on_surface_variant)
        .radius(18.0)
        .size(px(36.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .disabled(!has_matches)
        .motion(motion)
        .on_click_msg(Message::InChatSearchNext, cx)
        .child(svg_icon(ICON_ARROW_DOWN, 22.0, nav_tint));

    row()
        .w_full()
        .h(px(54.0))
        .pl(px(12.0))
        .pr(px(4.0))
        .py(px(6.0))
        .gap(px(2.0))
        .bg(p.surface_container)
        .child(field_row)
        .child(prev_btn)
        .child(next_btn)
        .child(
            icon_button(
                "chat-search-close",
                ICON_CLOSE,
                p.on_surface_variant,
                p,
                Message::ToggleInChatSearch,
                cx,
            )
            .motion(motion),
        )
        .into_any_element()
}

/// `PinnedMessageBanner`: pin in a `primaryContainer` circle and what is pinned.
fn pinned_banner(
    info: &ThreadInfoState,
    p: &M3Palette,
    motion: Motion,
    cx: &Context<ZaloApp>,
) -> Option<AnyElement> {
    let (top, count) = info.board_banner()?;
    let first_line = top
        .title
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let line = truncate_chars(first_line, 140);

    let mut texts = col()
        .flex_1()
        .min_w(px(0.0))
        .child(ty::body_medium(line).text_color(p.on_surface).truncate());
    if !count.starts_with("1 ") {
        texts = texts.child(ty::body_small(count).text_color(p.on_surface_variant));
    }

    let banner = pressable("chat-pinned-banner", p.on_surface)
        .surface(p.surface_container_high)
        .motion(motion)
        .w_full()
        .px(px(14.0))
        .py(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .on_click_msg(Message::ToggleChatInfo, cx)
        .child(
            div()
                .size(px(28.0))
                .flex_none()
                .rounded_full()
                .bg(p.primary_container)
                .flex()
                .items_center()
                .justify_center()
                .child(svg_icon(ICON_PIN_OUTLINED, 16.0, p.on_primary_container)),
        )
        .child(texts);
    Some(banner.into_any_element())
}

// ============================================================================
// Virtualized timeline rows
// ============================================================================

fn render_timeline_row(
    app: &mut ZaloApp,
    env: &ChatEnv,
    ix: usize,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let p = &env.p;
    let is_last = ix + 1 == env.total_rows;

    // Optional trailing typing row sits at `ix == env.display_items.len()`.
    if ix == env.display_items.len() {
        if let Some(who) = env.typing.as_deref() {
            return div()
                .w_full()
                .px(px(8.0))
                .pb(px(16.0))
                .child(typing_bubble(app, env.thread.kind == "group", who, p))
                .into_any_element();
        }
        return div().into_any_element();
    }

    let Some(messages) = app.messages_by_thread.get(env.thread_key.as_str()) else {
        return div().into_any_element();
    };
    let Some(item) = env.display_items.get(ix) else {
        return div().into_any_element();
    };

    let first_idx = match item {
        MessageDisplayItem::Single(i) => *i,
        MessageDisplayItem::Album(v) => v[0],
    };
    if first_idx >= messages.len() {
        return div().into_any_element();
    }

    let mut wrapper = col()
        .w_full()
        .px(px(8.0))
        .when(ix == 0, |el| el.pt(px(16.0)))
        .when(is_last, |el| el.pb(px(16.0)));

    if env.flags.get(first_idx).is_some_and(|f| f.show_day_divider) {
        wrapper = wrapper.child(
            div()
                .w_full()
                .pt(px(if ix == 0 { 8.0 } else { 16.0 }))
                .pb(px(10.0))
                .flex()
                .justify_center()
                .child(
                    // Tonal pill so the date stays legible over any chat wallpaper / bubble color.
                    div()
                        .px(px(12.0))
                        .py(px(4.0))
                        .rounded_full()
                        .bg(with_alpha(p.surface_container_high, 0.92))
                        .child(
                            ty::label_medium(format_day_divider(messages[first_idx].ts, env.now))
                                .font_weight(SEMIBOLD)
                                .text_color(p.on_surface_variant),
                        ),
                ),
        );
    }

    let row_el = match item {
        MessageDisplayItem::Single(idx) => {
            let msg = &messages[*idx];
            let flag = env.flags[*idx];
            view_message_item(
                app,
                &env.thread,
                msg,
                flag.first_of_run,
                flag.last_of_run,
                p,
                env.motion,
                env.max_bubble,
                env.match_state_for(*idx),
                window,
                cx,
            )
        }
        MessageDisplayItem::Album(indices) => {
            let first_flag = env.flags[indices[0]];
            let last_flag = env.flags[*indices.last().unwrap()];
            let album_match = indices
                .iter()
                .map(|&idx| env.match_state_for(idx))
                .find(|s| s.is_focused())
                .or_else(|| {
                    indices
                        .iter()
                        .map(|&idx| env.match_state_for(idx))
                        .find(|s| s.is_matched())
                })
                .unwrap_or(SearchMatchState::None);
            view_album_item(
                app,
                &env.thread,
                messages,
                indices,
                first_flag.first_of_run,
                last_flag.last_of_run,
                p,
                env.motion,
                env.max_bubble,
                album_match,
                cx,
            )
        }
    };

    wrapper.child(row_el).into_any_element()
}

// ============================================================================
// Message rows, albums, bubbles
// ============================================================================

fn is_frameless_media(app: &ZaloApp, msg: &ChatMessage) -> bool {
    if msg.recalled {
        return false;
    }
    msg.attachment.as_ref().is_some_and(|a| {
        matches!(a.kind.as_deref(), Some("photo" | "gif" | "video"))
            && a.display_image_url()
                .is_some_and(|u| app.has_image(u) || !app.settings.data_saver)
    })
}

fn is_sticker(app: &ZaloApp, msg: &ChatMessage) -> bool {
    !msg.recalled
        && msg.attachment.as_ref().is_some_and(|a| {
            a.kind.as_deref() == Some("sticker")
                && a.display_image_url().is_some_and(|u| app.has_image(u))
        })
}

fn apply_bubble_card(
    el: Div,
    bg: Color,
    radius: Radius,
    match_state: SearchMatchState<'_>,
    p: &M3Palette,
) -> Div {
    let el = with_radius(el.bg(bg), radius);
    match match_state {
        SearchMatchState::Focused { .. } => el.border(px(2.5)).border_color(p.tertiary),
        SearchMatchState::Matched { .. } => {
            el.border(px(1.5)).border_color(with_alpha(p.tertiary, 0.65))
        }
        SearchMatchState::None => el,
    }
}

/// Renders message text with `StyledText` span highlights for in-chat search matches,
/// `@mentions`, and inline `http(s)://` URLs, or plain `ty::body_large` with zero overhead.
fn highlighted_body_text(
    msg_id: &str,
    cx: &Context<ZaloApp>,
    body: &str,
    base_color: Color,
    is_self: bool,
    mentions: &[Mention],
    match_state: SearchMatchState<'_>,
    p: &M3Palette,
) -> AnyElement {
    let search_ranges = match_state
        .query()
        .map(|q| find_highlight_ranges(body, q))
        .unwrap_or_default();
    let mention_ranges: Vec<(usize, usize)> = mentions
        .iter()
        .filter_map(|m| utf16_span_to_utf8_range(body, m.pos, m.len))
        .collect();
    let mut links = extract_http_urls(body);

    if search_ranges.is_empty() && mention_ranges.is_empty() && links.is_empty() {
        return ty::body_large(soft_wrap_long_tokens(body, 22))
            .w_full()
            .min_w(px(0.0))
            .text_color(base_color)
            .into_any_element();
    }

    // Priority: search (0) > mention (1) > url (2). GPUI StyledText requires non-overlapping
    // ranges sorted by start byte offset.
    let (hl_bg, hl_fg, hl_weight) = if match_state.is_focused() {
        (hex(0xFFD54F), hex(0x1F1B00), SEMIBOLD)
    } else {
        (p.tertiary_container, p.on_tertiary_container, MEDIUM)
    };
    let search_style = HighlightStyle {
        color: Some(hl_fg.to_hsla()),
        background_color: Some(hl_bg.to_hsla()),
        font_weight: Some(hl_weight),
        ..Default::default()
    };
    let mention_color = if is_self { base_color } else { p.primary };
    let mention_style = HighlightStyle {
        color: Some(mention_color.to_hsla()),
        font_weight: Some(SEMIBOLD),
        ..Default::default()
    };
    let link_color = if is_self { base_color } else { p.primary };
    let url_style = HighlightStyle {
        color: Some(link_color.to_hsla()),
        underline: Some(gpui_kit::UnderlineStyle {
            thickness: px(1.0),
            color: Some(link_color.to_hsla()),
            wavy: false,
        }),
        ..Default::default()
    };

    let mut raw_spans: Vec<(usize, usize, u8, HighlightStyle)> = Vec::new();
    for (s, e) in search_ranges {
        raw_spans.push((s, e, 0, search_style));
    }
    for (s, e) in mention_ranges {
        raw_spans.push((s, e, 1, mention_style));
    }
    for &(s, e, _) in &links {
        raw_spans.push((s, e, 2, url_style));
    }
    // Keep highest-priority non-overlapping spans, then sort by byte offset.
    raw_spans.sort_by_key(|&(s, _, prio, _)| (prio, s));
    let mut accepted: Vec<(usize, usize, HighlightStyle)> = Vec::new();
    for (s, e, _, st) in raw_spans {
        if s >= e || e > body.len() || !body.is_char_boundary(s) || !body.is_char_boundary(e) {
            continue;
        }
        if accepted.iter().any(|&(as_, ae, _)| s < ae && e > as_) {
            continue;
        }
        accepted.push((s, e, st));
    }
    accepted.sort_by_key(|&(s, _, _)| s);

    // Apply soft-wrapping zero-width spaces so long URLs still wrap inside narrow bubbles,
    // remapping highlight byte offsets from `body` into the soft-wrapped string.
    let wrapped = soft_wrap_long_tokens(body, 22);
    let mapped = if wrapped.len() == body.len() {
        accepted
    } else {
        // Build `orig_byte -> wrapped_byte` table (orig_len + 1 entries).
        let mut map = vec![0usize; body.len() + 1];
        let mut orig_pos = 0usize;
        for (w_idx, ch) in wrapped.char_indices() {
            if ch == '\u{200B}' && body.get(orig_pos..).and_then(|s| s.chars().next()) != Some('\u{200B}') {
                continue;
            }
            if orig_pos <= body.len() {
                map[orig_pos] = w_idx;
            }
            orig_pos += ch.len_utf8();
        }
        map[body.len()] = wrapped.len();
        // Keep original targets, even when search highlights overlap a link.
        for (start, end, _) in &mut links {
            *start = map[*start];
            *end = map[*end];
        }
        accepted
            .into_iter()
            .filter_map(|(s, e, st)| {
                let ws = *map.get(s)?;
                let we = *map.get(e)?;
                (ws < we).then_some((ws, we, st))
            })
            .collect()
    };

    let styled = StyledText::new(wrapped)
        .with_highlights(mapped.into_iter().map(|(s, e, st)| (s..e, st)));
    let text = if links.is_empty() {
        styled.into_any_element()
    } else {
        let ranges = links.iter().map(|(s, e, _)| *s..*e).collect();
        let view = cx.weak_entity();
        gpui_kit::InteractiveText::new(SharedString::from(format!("links-{msg_id}")), styled)
            .on_click(ranges, move |index, _, cx| {
                let _ = view.update(cx, |app, cx| {
                    if !app.multi_select_mode {
                        cx.stop_propagation();
                        app.dispatch(Message::OpenExternalUrl(links[index].2.clone()), cx);
                    }
                });
            })
            .into_any_element()
    };
    div()
        .w_full()
        .min_w(px(0.0))
        .font(ty::root_font())
        .text_size(ty::text_px(15.5))
        .line_height(ty::text_px(22.0))
        .text_color(base_color)
        .child(text)
        .into_any_element()
}

/// One message (`MessageRow`): selection check, group avatar slot, the bubble and its reactions.
#[allow(clippy::too_many_arguments)]
fn view_message_item(
    app: &ZaloApp,
    thread: &ThreadSummary,
    msg: &ChatMessage,
    first_of_run: bool,
    last_of_run: bool,
    p: &M3Palette,
    motion: Motion,
    max_bubble: f32,
    match_state: SearchMatchState<'_>,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let is_group = thread.kind == "group";
    let is_self = msg.is_self;
    let selection = app.multi_select_mode;
    let selected = app.selected_msg_ids.contains(&msg.id);

    let the_bubble = bubble(
        app,
        thread,
        msg,
        first_of_run,
        last_of_run,
        p,
        motion,
        max_bubble,
        match_state,
        window,
        cx,
    );

    let on_right_click = if selection {
        Message::ToggleSelectMessage(msg.id.clone())
    } else {
        Message::ToggleMessageActions(msg.id.clone())
    };
    let view = cx.weak_entity();
    let msg_id = msg.id.clone();
    let clickable = div()
        .id(SharedString::from(format!("msg-bubble-{}", msg.id)))
        .max_w(px(max_bubble))
        .min_w(px(0.0))
        .cursor_pointer()
        .on_click(move |ev: &ClickEvent, _, cx| {
            cx.stop_propagation();
            let msg_id = msg_id.clone();
            let clicked = if selection {
                Message::ToggleSelectMessage(msg_id)
            } else {
                Message::MessageClicked { msg_id, clicks: ev.click_count() }
            };
            let _ = view.update(cx, |app, cx| app.dispatch(clicked, cx));
        })
        .on_mouse_down(
            MouseButton::Right,
            ZaloApp::on_event::<MouseDownEvent>(on_right_click, cx),
        )
        .child(the_bubble);

    let mut bubble_col = col()
        .max_w(px(max_bubble))
        .min_w(px(0.0))
        .gap(px(2.0))
        .when(is_self, |el| el.items_end())
        .when(!is_self, |el| el.items_start());

    if let SearchMatchState::Focused { ordinal, total, .. } = match_state {
        bubble_col = bubble_col.child(
            div()
                .px(px(8.0))
                .py(px(2.0))
                .rounded_full()
                .bg(p.tertiary_container)
                .child(
                    ty::label_small(format!("Match {ordinal} / {total}"))
                        .font_weight(SEMIBOLD)
                        .text_color(p.on_tertiary_container),
                ),
        );
    }

    bubble_col = bubble_col.child(clickable);

    if !msg.reactions.is_empty() {
        bubble_col = bubble_col.child(
            div()
                .pt(px(2.0))
                .px(px(10.0))
                .child(reactions_row(thread, msg, p, motion, cx)),
        );
    }

    let mut line = div().flex().flex_row().items_end().w_full();
    if is_self {
        line = line.child(spacer()).child(bubble_col);
    } else {
        if is_group {
            let mut slot = div().w(px(36.0)).flex_none();
            if last_of_run {
                slot = slot.child(avatar(
                    &msg.from_name,
                    app.person_image(&msg.from_id),
                    &format!("user:{}", msg.from_id),
                    false,
                    28.0,
                    app.settings.hide_avatars,
                    p,
                ));
            }
            line = line.child(slot);
        }
        line = line.child(bubble_col).child(spacer());
    }

    let mut outer = row().w_full();
    if selection {
        // `SelectionCheckIndicator`: filled check when selected, an empty outline circle when not.
        let (icon, tint) = if selected {
            (ICON_CHECK_CIRCLE, p.primary)
        } else {
            (ICON_RADIO_UNCHECKED, p.outline)
        };
        outer = outer.child(
            div()
                .pl(px(4.0))
                .pr(px(8.0))
                .flex_none()
                .child(svg_icon(icon, 22.0, tint)),
        );
    }
    outer = outer.child(div().flex_1().min_w(px(0.0)).child(line));

    let highlight = if selected {
        with_alpha(p.primary_container, 0.45)
    } else if match_state.is_focused() {
        with_alpha(p.tertiary_container, 0.42)
    } else if match_state.is_matched() {
        with_alpha(p.tertiary_container, 0.16)
    } else {
        Color::TRANSPARENT
    };

    let framed_base = div()
        .w_full()
        .rounded(px(20.0))
        .when(highlight.a > 0.0, |el| el.bg(highlight))
        .when(selected || match_state.is_matched(), |el| {
            el.px(px(4.0)).py(px(3.0))
        })
        .child(outer);

    let framed: AnyElement = if selection {
        div()
            .id(SharedString::from(format!("msg-sel-row-{}", msg.id)))
            .w_full()
            .cursor_pointer()
            .on_click(ZaloApp::on_click(Message::ToggleSelectMessage(msg.id.clone()), cx))
            .child(framed_base)
            .into_any_element()
    } else {
        framed_base.into_any_element()
    };

    div()
        .w_full()
        .pt(px(if first_of_run { 12.0 } else { 3.0 }))
        .child(framed)
        .into_any_element()
}

/// Multi-photo M3E Album Grid bubble for 2..=9 consecutive photo-only messages.
#[allow(clippy::too_many_arguments)]
fn view_album_item(
    app: &ZaloApp,
    thread: &ThreadSummary,
    messages: &[ChatMessage],
    indices: &[usize],
    first_of_run: bool,
    last_of_run: bool,
    p: &M3Palette,
    motion: Motion,
    max_bubble: f32,
    match_state: SearchMatchState<'_>,
    cx: &Context<ZaloApp>,
) -> AnyElement {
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

    let mut grid_col = col().gap(px(3.0)).w(px(grid_w));
    for (r_idx, layout_row) in layout_rows.into_iter().enumerate() {
        let col_count = layout_row.len();
        let mut tile_row = row().gap(px(3.0));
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
            let tile_radius = Radius {
                top_left: if r_idx == 0 && c_idx == 0 && !show_sender {
                    radius.top_left
                } else {
                    inner_r
                },
                top_right: if r_idx == 0 && c_idx + 1 == col_count && !show_sender {
                    radius.top_right
                } else {
                    inner_r
                },
                bottom_right: if r_idx + 1 == row_count && c_idx + 1 == col_count {
                    radius.bottom_right
                } else {
                    inner_r
                },
                bottom_left: if r_idx + 1 == row_count && c_idx == 0 {
                    radius.bottom_left
                } else {
                    inner_r
                },
            };

            let (tile_visual, to_load) = match app.image(url) {
                Some(image) => (rounded_image(image, tile_w, tile_h, tile_radius), None),
                None => {
                    let (what, to_load) = missing_picture(app, url, p);
                    let tile = div()
                        .w(px(tile_w))
                        .h(px(tile_h))
                        .flex_none()
                        .bg(p.surface_container_high)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(what);
                    (with_radius(tile, tile_radius).into_any_element(), to_load)
                }
            };
            let on_click = to_load.unwrap_or(Message::OpenLightbox { url: full_url, title });

            let clickable_tile = div()
                .id(SharedString::from(format!("album-tile-{}", msg.id)))
                .cursor_pointer()
                .on_click(ZaloApp::on_click(on_click, cx))
                .on_mouse_down(
                    MouseButton::Right,
                    ZaloApp::on_event::<MouseDownEvent>(
                        Message::ToggleMessageActions(msg.id.clone()),
                        cx,
                    ),
                )
                .child(tile_visual);

            tile_row = tile_row.child(clickable_tile);
        }
        grid_col = grid_col.child(tile_row);
    }

    // One shared timestamp + DeliveryIcon pill at the bottom-right of the album grid.
    let pill_bg = Color::from_rgba(0.0, 0.0, 0.0, 0.55);
    let grid_with_pill = div().relative().w(px(grid_w)).child(grid_col).child(
        div()
            .absolute()
            .right(px(8.0))
            .bottom(px(8.0))
            .px(px(8.0))
            .py(px(3.0))
            .rounded_full()
            .bg(pill_bg)
            .child(bubble_footer(app, last_msg, Color::WHITE, pill_bg)),
    );

    let mut album_inner = col().w(px(grid_w));
    if show_sender {
        album_inner = album_inner.child(
            div().pt(px(8.0)).pb(px(4.0)).px(px(12.0)).child(
                ty::label_large(first_msg.from_name.clone())
                    .font_weight(SEMIBOLD)
                    .text_color(sender_name_color(&first_msg.from_id, p.chat.dark))
                    .truncate(),
            ),
        );
    }
    album_inner = album_inner.child(grid_with_pill);

    let album_bubble = apply_bubble_card(div().overflow_hidden().child(album_inner), container_bg, radius, match_state, p);

    let mut bubble_col = col()
        .when(is_self, |el| el.items_end())
        .when(!is_self, |el| el.items_start())
        .child(album_bubble);

    for &msg_idx in indices {
        let m = &messages[msg_idx];
        if !m.reactions.is_empty() {
            bubble_col = bubble_col.child(
                div()
                    .pt(px(2.0))
                    .px(px(10.0))
                    .child(reactions_row(thread, m, p, motion, cx)),
            );
        }
    }

    let mut line = div().flex().flex_row().items_end().w_full();
    if is_self {
        line = line.child(spacer()).child(bubble_col);
    } else {
        if is_group {
            let mut slot = div().w(px(36.0)).flex_none();
            if last_of_run {
                slot = slot.child(avatar(
                    &first_msg.from_name,
                    app.person_image(&first_msg.from_id),
                    &format!("user:{}", first_msg.from_id),
                    false,
                    28.0,
                    app.settings.hide_avatars,
                    p,
                ));
            }
            line = line.child(slot);
        }
        line = line.child(bubble_col).child(spacer());
    }

    div()
        .w_full()
        .pt(px(if first_of_run { 12.0 } else { 3.0 }))
        .child(line)
        .into_any_element()
}

/// Time (+ saved mark + delivery checks) shown at the end of every bubble.
fn bubble_footer(app: &ZaloApp, msg: &ChatMessage, meta: Color, check_bg: Color) -> Div {
    let mut r = row().gap(px(4.0)).items_center().flex_none();
    if app.settings.saved_messages.iter().any(|s| s.id == msg.id) {
        r = r.child(svg_icon(ICON_BOOKMARK, 12.0, meta));
    }
    r = r.child(
        ty::label_small(format_clock(msg.ts))
            .font_weight(ty::REGULAR)
            .text_color(meta)
            .whitespace_nowrap(),
    );
    if msg.is_self && !msg.recalled {
        if let Some(deliv) = DeliveryState::for_message(msg) {
            let w = if deliv == DeliveryState::Sent { 12.0 } else { 18.0 };
            r = r
                .child(div().w(px(1.0)))
                .child(svg_raw(delivery_icon_svg(deliv, meta, check_bg), w, 12.0));
        }
    }
    r
}

/// `TextWithFooter`: the time sits on the text's last line when it fits, else on its own line.
fn text_with_footer(
    body: AnyElement,
    text_len: usize,
    multiline: bool,
    footer: Div,
    max_inner: f32,
) -> AnyElement {
    // Use a conservative per-char estimate (9.2px covers wide uppercase, Vietnamese diacritics,
    // and emojis) so inline footers never push text past the bubble edge on small windows.
    let fits_inline = !multiline && (text_len as f32) * 9.2 + 86.0 <= max_inner;
    if fits_inline {
        div()
            .flex()
            .flex_row()
            .items_end()
            .gap(px(8.0))
            .max_w_full()
            .min_w(px(0.0))
            .child(div().min_w(px(0.0)).flex_shrink(1.0).child(body))
            .child(footer)
            .into_any_element()
    } else {
        col()
            .w_full()
            .min_w(px(0.0))
            .gap(px(2.0))
            .child(div().w_full().min_w(px(0.0)).child(body))
            .child(div().w_full().flex().justify_end().child(footer))
            .into_any_element()
    }
}

/// `QuoteBlock`: a 4px bar, sender in `labelLarge` SemiBold and up to 3 lines of text.
fn quote_block(
    from: &str,
    body: &str,
    on_outgoing: bool,
    content: Color,
    p: &M3Palette,
) -> Div {
    let bar = if on_outgoing {
        p.chat.on_outgoing
    } else {
        p.primary
    };
    let bg = if on_outgoing {
        // Darken the colored outgoing bubble slightly so white (or dark-on-gold) quoted text
        // maintains WCAG AA contrast instead of washing out under a white veil.
        let light_text = content.r + content.g + content.b > 1.5;
        if light_text {
            Color::from_rgba(0.0, 0.0, 0.0, 0.22)
        } else {
            Color::from_rgba(0.0, 0.0, 0.0, 0.10)
        }
    } else {
        with_alpha(p.chat.chat_bg, 0.65)
    };
    let quoted = if body.is_empty() {
        "Attachment".to_string()
    } else {
        truncate_chars(body, 160)
    };
    let sender = if from.is_empty() {
        "Message".to_string()
    } else {
        from.to_string()
    };

    div()
        .flex()
        .flex_row()
        .items_stretch()
        .rounded(px(10.0))
        .overflow_hidden()
        .bg(bg)
        .child(div().w(px(4.0)).flex_none().bg(bar))
        .child(
            col()
                .flex_1()
                .min_w(px(0.0))
                .px(px(10.0))
                .py(px(6.0))
                .gap(px(1.0))
                .child(
                    ty::label_large(sender)
                        .font_weight(SEMIBOLD)
                        .text_color(content)
                        .truncate(),
                )
                .child(
                    ty::body_medium(soft_wrap_long_tokens(&quoted, 22))
                        .w_full()
                        .min_w(px(0.0))
                        .text_color(content),
                ),
        )
}

/// The bubble itself (`Bubble` / `StickerBubble`), also drawn in the focused-message overlay.
#[allow(clippy::too_many_arguments)]
fn bubble(
    app: &ZaloApp,
    thread: &ThreadSummary,
    msg: &ChatMessage,
    first_of_run: bool,
    last_of_run: bool,
    p: &M3Palette,
    motion: Motion,
    max_bubble: f32,
    match_state: SearchMatchState<'_>,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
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
    // Keep sent-bubble metadata (timestamp & checkmarks) at >= 4.5:1 contrast over colored accents.
    let meta = if is_self {
        with_alpha(content, 0.88)
    } else {
        with_alpha(content, 0.75)
    };
    let radius = grouped_bubble_radius(is_self, first_of_run, last_of_run);
    let show_sender = is_group
        && !is_self
        && first_of_run
        && !msg.from_name.is_empty()
        && !app.settings.hide_names;

    let sender_label = || -> Div {
        ty::label_large(msg.from_name.clone())
            .font_weight(SEMIBOLD)
            .text_color(sender_name_color(&msg.from_id, p.chat.dark))
            .truncate()
    };

    // "Hide messages": a dim placeholder until clicked (peek).
    if obscured {
        let card = apply_bubble_card(
            div()
                .px(px(12.0))
                .py(px(8.0))
                .flex()
                .flex_row()
                .items_end()
                .gap(px(8.0))
                .child(
                    ty::body_large("Hidden message · click to show")
                        .italic()
                        .text_color(meta),
                )
                .child(bubble_footer(app, msg, meta, container_bg)),
            container_bg,
            radius,
            match_state,
            p,
        );
        return stop_bubble_click(
            div()
                .id(SharedString::from(format!("peek-{}", msg.id)))
                .cursor_pointer()
                .on_click(ZaloApp::on_click(Message::PeekMessage(msg.id.clone()), cx))
                .child(card),
        )
        .into_any_element();
    }

    // Stickers stand alone, with the time under them.
    if is_sticker(app, msg) {
        let att = msg.attachment.as_ref().expect("sticker attachment");
        let url = att.display_image_url().unwrap_or_default();
        let mut c = col()
            .gap(px(2.0))
            .when(is_self, |el| el.items_end())
            .when(!is_self, |el| el.items_start());
        if show_sender {
            c = c.child(div().px(px(4.0)).child(sender_label()));
        }
        c = c.child(match app.image(url) {
            Some(image) => img(ImageSource::Render(image))
                .w(px(148.0))
                .h(px(148.0))
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            // Dropped to save memory and on its way back: hold its place.
            None => div().size(px(148.0)).into_any_element(),
        });
        c = c.child(
            div().px(px(4.0)).child(
                ty::label_small(format_clock(msg.ts))
                    .font_weight(ty::REGULAR)
                    .text_color(p.on_surface_variant),
            ),
        );
        return c.into_any_element();
    }

    // Edge-to-edge photo / GIF / video, sized to its true aspect ratio (no cropping) with a time pill.
    if is_frameless_media(app, msg) {
        let att = msg.attachment.as_ref().expect("media attachment");
        let url = att.display_image_url().unwrap_or_default();
        let max_media_w = 280.0_f32.min(max_bubble);
        let max_media_h = 360.0_f32;
        // Prefer actual decoded pixel dimensions over attachment metadata (which can be stale or
        // pre-EXIF-rotation) so images are never stretched or cropped.
        let dims = app.image_size(url).or_else(|| match (att.width, att.height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => Some((w as u32, h as u32)),
            _ => None,
        });
        let (draw_w, draw_h) = dims
            .map(|(w, h)| compute_media_draw_size(w, h, max_media_w, max_media_h))
            .unwrap_or((max_media_w, 200.0));

        let caption_opt = effective_media_caption(msg);
        let caption = caption_opt.as_deref().unwrap_or("");
        let has_caption = !caption.is_empty();
        let has_header = show_sender || msg.quote.is_some();
        let bubble_w = if has_caption || has_header {
            draw_w.max(200.0_f32.min(max_media_w))
        } else {
            draw_w
        };

        let mut c = col().w(px(bubble_w));
        if has_header {
            let mut header = col().gap(px(2.0)).pt(px(8.0)).pb(px(4.0)).px(px(12.0));
            if show_sender {
                header = header.child(sender_label());
            }
            if let Some(q) = &msg.quote {
                header = header.child(quote_block(&q.from_name, &q.text, is_self, content, p));
            }
            c = c.child(header);
        }

        let img_radius = Radius {
            top_left: if has_header { 0.0 } else { radius.top_left },
            top_right: if has_header { 0.0 } else { radius.top_right },
            bottom_right: if has_caption { 0.0 } else { radius.bottom_right },
            bottom_left: if has_caption { 0.0 } else { radius.bottom_left },
        };

        let mut on_click = open_media(att);
        let media_el: AnyElement = {
            let visual = match app.image(url) {
                Some(image) => {
                    let img_el = rounded_image_contain(image, draw_w, draw_h, img_radius);
                    if (bubble_w - draw_w).abs() > 0.5 {
                        with_radius(
                            div()
                                .w(px(bubble_w))
                                .h(px(draw_h))
                                .flex_none()
                                .bg(p.surface_container_high)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(img_el),
                            img_radius,
                        )
                        .into_any_element()
                    } else {
                        img_el
                    }
                }
                // Loading, failed, or dropped to save memory: hold the exact media box.
                None => {
                    let mut place = div()
                        .w(px(bubble_w))
                        .h(px(draw_h))
                        .flex_none()
                        .bg(p.surface_container_high)
                        .flex()
                        .items_center()
                        .justify_center();
                    // A clip plays without its preview.
                    if att.clip_url().is_none() {
                        let (what, to_load) = missing_picture(app, url, p);
                        place = place.child(what);
                        on_click = to_load.unwrap_or(on_click);
                    }
                    with_radius(place, img_radius).into_any_element()
                }
            };
            let picture = media_button(&msg.id, att, visual, on_click, cx);
            if has_caption {
                picture.into_any_element()
            } else {
                let pill_bg = Color::from_rgba(0.0, 0.0, 0.0, 0.5);
                div()
                    .relative()
                    .w(px(bubble_w))
                    .h(px(draw_h))
                    .child(picture)
                    .child(
                        div()
                            .absolute()
                            .right(px(8.0))
                            .bottom(px(8.0))
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded_full()
                            .bg(pill_bg)
                            .child(bubble_footer(app, msg, Color::WHITE, pill_bg)),
                    )
                    .into_any_element()
            }
        };

        c = c.child(media_el);
        if has_caption {
            c = c.child(
                div().px(px(12.0)).py(px(8.0)).child(text_with_footer(
                    highlighted_body_text(&msg.id, cx, caption, content, is_self, &msg.mentions, match_state, p),
                    caption.chars().count(),
                    caption.contains('\n'),
                    bubble_footer(app, msg, meta, container_bg),
                    bubble_w - 24.0,
                )),
            );
        }
        return apply_bubble_card(div().overflow_hidden().child(c), container_bg, radius, match_state, p)
            .into_any_element();
    }

    // Regular bubble.
    let mut inner = col().w_full().min_w(px(0.0));
    if show_sender {
        inner = inner.child(div().pb(px(2.0)).child(sender_label()));
    }
    if let Some(q) = &msg.quote {
        inner = inner.child(
            div()
                .pb(px(6.0))
                .child(quote_block(&q.from_name, &q.text, is_self, content, p)),
        );
    }

    let footer = bubble_footer(app, msg, meta, container_bg);
    if msg.recalled {
        if let Some(original) = msg.kept_original() {
            // "Keep recalled messages": the original stays readable but dimmed, with a tag.
            inner = inner.child(
                row()
                    .gap(px(4.0))
                    .pb(px(4.0))
                    .child(svg_icon(ICON_UNDO, 14.0, meta))
                    .child(ty::label_small("Recalled").italic().text_color(meta)),
            );
            if let Some(att) = &original.attachment {
                inner = inner.child(div().pb(px(4.0)).opacity(0.6).child(view_attachment(
                    app, thread, att, &original, content, p, motion, window, cx,
                )));
            }
            if let Some(text) = effective_attachment_body_text(&original) {
                inner = inner.child(highlighted_body_text(
                    &msg.id, cx, &text,
                    with_alpha(content, 0.6),
                    is_self,
                    &msg.mentions,
                    match_state,
                    p,
                ));
            }
            inner = inner.child(div().w_full().flex().justify_end().pt(px(2.0)).child(footer));
        } else {
            inner = inner.child(text_with_footer(
                ty::body_large("Message recalled")
                    .italic()
                    .text_color(meta)
                    .into_any_element(),
                16,
                false,
                footer,
                max_bubble - 24.0,
            ));
        }
    } else {
        if let Some(att) = &msg.attachment {
            inner = inner.child(
                div().pb(px(4.0)).child(view_attachment(
                    app, thread, att, msg, content, p, motion, window, cx,
                )),
            );
        }
        let body_opt = effective_attachment_body_text(msg);
        let body_text = body_opt.as_deref().unwrap_or("");
        if body_text.is_empty() {
            inner = inner.child(div().w_full().flex().justify_end().child(footer));
        } else {
            inner = inner.child(text_with_footer(
                highlighted_body_text(&msg.id, cx, body_text, content, is_self, &msg.mentions, match_state, p),
                body_text.chars().count(),
                body_text.contains('\n'),
                footer,
                max_bubble - 24.0,
            ));
        }

        if let Some(translated) = app.translations.get(&msg.id) {
            inner = inner.child(
                col()
                    .pt(px(6.0))
                    .gap(px(2.0))
                    .child(
                        row()
                            .gap(px(4.0))
                            .child(svg_icon(ICON_TRANSLATE, 12.0, meta))
                            .child(ty::label_small("Translated").text_color(meta)),
                    )
                    .child(ty::body_medium(translated.clone()).text_color(content)),
            );
        }

        let invite_link = extract_zalo_group_link(body_text);
        if let Some(ref invite) = invite_link {
            inner = inner.child(
                div()
                    .pt(px(8.0))
                    .flex()
                    .flex_row()
                    .child(group_invite_chip(&msg.id, invite.clone(), p, motion, cx)),
            );
        }

        if !is_self {
            let otp = msg
                .otp
                .clone()
                .or_else(|| msg.attachment.as_ref().and_then(|a| a.otp.clone()))
                .or_else(|| extract_otp_code(&msg.text));
            if let Some(code) = otp {
                inner = inner.child(
                    div()
                        .pt(px(8.0))
                        .flex()
                        .flex_row()
                        .child(otp_chip(&msg.id, code, p, motion, cx)),
                );
            }
        }
    }

    apply_bubble_card(
        div()
            .px(px(12.0))
            .py(px(8.0))
            .max_w(px(max_bubble))
            .min_w(px(0.0))
            .overflow_hidden()
            .child(inner),
        container_bg,
        radius,
        match_state,
        p,
    )
    .into_any_element()
}

/// `OtpCopyChip`: tonal pill with a copy icon and the code.
fn otp_chip(
    msg_id: &str,
    code: String,
    p: &M3Palette,
    motion: Motion,
    cx: &Context<ZaloApp>,
) -> Div {
    let label = format!("Copy code {code}");
    stop_bubble_click(
        pressable(
            SharedString::from(format!("otp-{msg_id}")),
            p.on_secondary_container,
        )
        .surface(p.secondary_container)
        .radius(20.0)
        .pressed_radius(12.0)
        .motion(motion)
        .px(px(14.0))
        .py(px(8.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .on_click_msg(Message::CopyText(code), cx)
        .child(svg_icon(ICON_COPY, 16.0, p.on_secondary_container))
        .child(
            ty::label_large(label)
                .text_color(p.on_secondary_container)
                .whitespace_nowrap(),
        ),
    )
}

/// Tonal pill rendered inside a bubble containing a `zalo.me/g/...` link so the user can join in-app.
fn group_invite_chip(
    msg_id: &str,
    invite_link: String,
    p: &M3Palette,
    motion: Motion,
    cx: &Context<ZaloApp>,
) -> Div {
    stop_bubble_click(
        pressable(
            SharedString::from(format!("join-link-{msg_id}")),
            p.on_secondary_container,
        )
        .surface(p.secondary_container)
        .radius(20.0)
        .pressed_radius(12.0)
        .motion(motion)
        .px(px(14.0))
        .py(px(8.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .on_click_msg(Message::OpenExternalUrl(invite_link), cx)
        .child(svg_icon(ICON_LINK, 16.0, p.on_secondary_container))
        .child(
            ty::label_large("Join group")
                .text_color(p.on_secondary_container)
                .whitespace_nowrap(),
        ),
    )
}

/// `Reactions`: round chips under the bubble with a 2px ring in the chat background.
fn reactions_row(
    thread: &ThreadSummary,
    msg: &ChatMessage,
    p: &M3Palette,
    motion: Motion,
    cx: &Context<ZaloApp>,
) -> Div {
    let mut r = row().gap(px(4.0)).flex_wrap();
    for (idx, rx) in msg.reactions.iter().enumerate() {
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
        r = r.child(
            pressable(
                SharedString::from(format!("rx-{}-{idx}", msg.id)),
                fg,
            )
            .surface(bg)
            .radius(999.0)
            .motion(motion)
            .px(px(8.0))
            .py(px(3.0))
            .border_2()
            .border_color(p.chat.chat_bg)
            .on_click_msg(
                Message::SendReaction {
                    tref: thread.thread_ref(),
                    msg_id: msg.id.clone(),
                    reaction: rx.key.clone(),
                    custom: rx.is_custom(),
                },
                cx,
            )
            .child(ty::label_medium(truncate_chars(&label, 18)).text_color(fg)),
        );
    }
    r
}

/// `TypingBubble`: three smoothly pulsing dots in an incoming bubble.
fn typing_bubble(app: &ZaloApp, is_group: bool, who: &str, p: &M3Palette) -> Div {
    let dot_color = p.chat.on_incoming;
    let dots = row().gap(px(5.0)).children((0..3usize).map(move |i| {
        div()
            .size(px(8.0))
            .rounded_full()
            .bg(dot_color)
            .with_animation(
                SharedString::from(format!("typing-dot-{i}")),
                Animation::new(Duration::from_millis(1200)).repeat(),
                move |el, t| {
                    let phase = (t + i as f32 * 0.22) % 1.0;
                    let wave = (phase * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                    el.opacity(0.28 + 0.62 * wave)
                        .relative()
                        .top(px(-2.5 * wave))
                },
            )
    }));

    let bubble = div()
        .px(px(16.0))
        .py(px(14.0))
        .rounded(px(18.0))
        .bg(p.chat.incoming)
        .child(dots);

    let mut r = div().flex().flex_row().items_end();
    if is_group {
        r = r.child(
            div().w(px(36.0)).flex_none().child(avatar(
                who,
                None,
                who,
                false,
                28.0,
                app.settings.hide_avatars,
                p,
            )),
        );
    }
    div().pt(px(8.0)).child(r.child(bubble))
}

// ============================================================================
// Focused-message overlay (long-press / click action menu)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn focused_message_overlay(
    app: &ZaloApp,
    thread: &ThreadSummary,
    msg: &ChatMessage,
    p: &M3Palette,
    motion: Motion,
    max_bubble: f32,
    progress: f32,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let t = progress.clamp(0.0, 1.0);
    let is_group = thread.kind == "group";
    let dismiss = Message::ToggleMessageActions(msg.id.clone());

    let mut stack_col = col()
        .w_full()
        .gap(px(14.0))
        .when(msg.is_self, |el| el.items_end())
        .when(!msg.is_self, |el| el.items_start());

    // ---- Floating quick reactions pill
    if !msg.recalled {
        let mut reacts = row().gap(px(2.0));
        for (rkey, emoji) in QUICK_REACTIONS {
            let mine = msg.reactions.iter().any(|r| r.mine && r.key == rkey);
            let mut btn = pressable(
                SharedString::from(format!("focus-rx-{}-{rkey}", msg.id)),
                p.on_surface,
            )
            .radius(22.0)
            .pressed_radius(14.0)
            .motion(motion)
            .size(px(44.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .on_click_msg(
                Message::SendReaction {
                    tref: thread.thread_ref(),
                    msg_id: msg.id.clone(),
                    reaction: rkey.to_string(),
                    custom: false,
                },
                cx,
            )
            .child(div().text_size(px(24.0)).child(emoji));
            if mine {
                btn = btn.surface(p.primary_container);
            }
            reacts = reacts.child(btn);
        }
        let mut pill_body = col().items_center().gap(px(6.0)).child(reacts);
        if app.settings.custom_reactions {
            let custom_input = app.text_input(
                "chat-custom-react",
                &app.custom_react_input,
                InputOptions::placeholder("Custom emoji or text…"),
                Message::CustomReactInputChanged,
                Some(Message::SendCustomReaction {
                    tref: thread.thread_ref(),
                    msg_id: msg.id.clone(),
                }),
                window,
                cx,
            );
            let can_send_custom = !app.custom_react_input.trim().is_empty();
            let send_btn = filled_icon_button(
                "chat-custom-react-send",
                ICON_SEND,
                32.0,
                p.primary,
                p.on_primary,
                Message::SendCustomReaction {
                    tref: thread.thread_ref(),
                    msg_id: msg.id.clone(),
                },
                cx,
            )
            .motion(motion)
            .disabled(!can_send_custom);
            pill_body = pill_body.child(
                row()
                    .w(px(252.0))
                    .gap(px(6.0))
                    .px(px(4.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .h(px(34.0))
                            .px(px(12.0))
                            .rounded_full()
                            .bg(p.surface_container_highest)
                            .flex()
                            .items_center()
                            .child(bare_input(&custom_input).text_size(px(14.0))),
                    )
                    .child(send_btn),
            );
        }
        stack_col = stack_col.child(
            div()
                .id("focus-react-pill")
                .occlude()
                .max_w_full()
                .overflow_hidden()
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(24.0))
                .bg(p.surface_container_high)
                .shadow(elevation_shadow(p, 3))
                .relative()
                .top(px((1.0 - t) * 14.0))
                .opacity(t)
                .child(pill_body),
        );
    }

    // ---- Elevated preview of the focused bubble, as wide as the bubble in the list (Android's 310dp
    // cap is a phone's bubble width; a wide pane allows more) so it wraps the same way.
    let preview_bubble = bubble(
        app,
        thread,
        msg,
        true,
        true,
        p,
        motion,
        max_bubble,
        SearchMatchState::None,
        window,
        cx,
    );
    let preview_max_h = (app.window_height * 0.48).max(160.0);
    stack_col = stack_col.child(
        div()
            .id("focus-bubble-preview")
            .occlude()
            .max_w_full()
            .max_h(px(preview_max_h))
            .overflow_hidden()
            .rounded(px(20.0))
            .shadow(elevation_shadow(p, 4))
            .opacity(t)
            .child(
                scroll_area("focus-bubble-scroll")
                    .max_h(px(preview_max_h))
                    .child(preview_bubble),
            ),
    );

    // ---- Floating action toolbar (in Android's exact order)
    let mut items: Vec<AnyElement> = Vec::new();
    if !msg.recalled {
        items.push(toolbar_item(
            "tb-reply",
            ICON_REPLY,
            "Reply",
            false,
            Message::StartReply(msg.clone()),
            p,
            motion,
            cx,
        ));
        if let Some(text) = text_to_copy(msg) {
            items.push(toolbar_item(
                "tb-copy",
                ICON_COPY,
                "Copy",
                false,
                Message::CopyText(text),
                p,
                motion,
                cx,
            ));
        }
        items.push(toolbar_item(
            "tb-forward",
            ICON_FORWARD,
            "Forward",
            false,
            Message::OpenForwardModal(vec![msg.id.clone()]),
            p,
            motion,
            cx,
        ));
        let text = shown_text(msg).filter(|text| !text.trim().is_empty());
        if let Some(text) = text.clone().filter(|_| app.settings.translation_enabled) {
            items.push(toolbar_item(
                "tb-translate",
                ICON_TRANSLATE,
                "Translate",
                false,
                Message::TranslateMessage {
                    msg_id: msg.id.clone(),
                    text,
                },
                p,
                motion,
                cx,
            ));
        }
        if app.settings.notes_reminders_enabled {
            items.push(toolbar_item(
                "tb-remind",
                ICON_REMINDER,
                "Remind me",
                false,
                Message::OpenReminderModal {
                    thread_key: thread.key(),
                    thread_name: thread.name.clone(),
                    text: msg.text.clone(),
                },
                p,
                motion,
                cx,
            ));
        }
        if app.settings.saved_messages_enabled {
            items.push(toolbar_item(
                "tb-save",
                ICON_BOOKMARK,
                "Save",
                false,
                Message::BookmarkMessage {
                    thread_key: thread.key(),
                    thread_name: thread.name.clone(),
                    msg: msg.clone(),
                },
                p,
                motion,
                cx,
            ));
        }
        let can_pin_note = app
            .thread_info
            .get(&thread.key())
            .is_none_or(crate::ui::ThreadInfoState::can_pin_note);
        if let Some(text) = text.filter(|_| is_group && can_pin_note) {
            items.push(toolbar_item(
                "tb-pin",
                ICON_PIN_OUTLINED,
                "Pin note",
                false,
                Message::PinMessageAsNote {
                    group_id: thread.id.clone(),
                    text,
                },
                p,
                motion,
                cx,
            ));
        }
    }
    items.push(toolbar_item(
        "tb-select",
        ICON_CHECK_CIRCLE,
        "Select",
        false,
        Message::StartMultiSelect(msg.id.clone()),
        p,
        motion,
        cx,
    ));
    if !msg.recalled && msg.is_self {
        items.push(toolbar_item(
            "tb-recall",
            ICON_UNDO,
            "Recall",
            true,
            Message::RecallMessage {
                tref: thread.thread_ref(),
                msg_id: msg.id.clone(),
            },
            p,
            motion,
            cx,
        ));
    }
    items.push(toolbar_item(
        "tb-delete",
        ICON_DELETE,
        "Delete for me",
        true,
        Message::DeleteMessage {
            tref: thread.thread_ref(),
            msg_id: msg.id.clone(),
        },
        p,
        motion,
        cx,
    ));

    let toolbar = div()
        .id("focus-action-toolbar")
        .occlude()
        .max_w_full()
        .overflow_hidden()
        .px(px(8.0))
        .py(px(4.0))
        .rounded_full()
        .bg(p.surface_container)
        .shadow(elevation_shadow(p, 3))
        .relative()
        .top(px((1.0 - t) * -12.0))
        .opacity(t)
        .child(hscroll_area("focus-toolbar-scroll").children(items));

    stack_col = stack_col.child(toolbar);

    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .id("chat-focus-scrim")
                .occlude()
                .absolute()
                .inset_0()
                .bg(Color::from_rgba(0.0, 0.0, 0.0, 0.55 * t))
                .on_click(ZaloApp::on_click(dismiss, cx)),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.0))
                .child(stack_col),
        )
        .into_any_element()
}

/// `ToolbarActionItem`: a 20px icon over a `labelSmall` label.
#[allow(clippy::too_many_arguments)]
fn toolbar_item(
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    destructive: bool,
    msg: Message,
    p: &M3Palette,
    motion: Motion,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let tint = if destructive { p.error } else { p.on_surface };
    pressable(id, tint)
        .radius(16.0)
        .pressed_radius(10.0)
        .motion(motion)
        .px(px(10.0))
        .py(px(6.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(2.0))
        .flex_none()
        .on_click_msg(msg, cx)
        .child(svg_icon(icon, 20.0, tint))
        .child(ty::label_small(label).text_color(tint).whitespace_nowrap())
        .into_any_element()
}

// ============================================================================
// Attachments & interactive polls
// ============================================================================

/// Card shared by file, link, contact, call and poll attachments: a translucent tint of bubble text.
fn attachment_card(content: impl IntoElement, fg: Color) -> Div {
    div()
        .w_full()
        .min_w(px(0.0))
        .overflow_hidden()
        .px(px(12.0))
        .py(px(10.0))
        .rounded(px(14.0))
        .bg(with_alpha(fg, 0.10))
        .child(content)
}

/// Opens a photo or GIF in the viewer, and a clip in the system's video player.
pub(super) fn open_media(att: &Attachment) -> Message {
    let title = att.title.clone();
    match att.clip_url() {
        Some(clip) => Message::OpenAttachment {
            url: clip.to_string(),
            name: title.unwrap_or_else(|| "Video".to_string()),
            // Without an extension the system wouldn't know what to play it with.
            ext: att.file_ext.clone().or_else(|| Some("mp4".to_string())),
        },
        None => Message::OpenLightbox {
            url: att.remote_href().or_else(|| att.display_image_url()).unwrap_or_default().to_string(),
            title: title.unwrap_or_else(|| "Photo".to_string()),
        },
    }
}

/// Marks a picture as one that plays: a play button in the middle, the length in a corner.
pub(super) fn clip_badges(att: &Attachment, size: f32) -> Vec<Div> {
    if att.clip_url().is_none() {
        return Vec::new();
    }
    let shade = Color::from_rgba(0.0, 0.0, 0.0, 0.55);
    let mut badges = vec![div().absolute().inset_0().flex().items_center().justify_center().child(
        div()
            .size(px(size))
            .rounded_full()
            .bg(shade)
            .flex()
            .items_center()
            .justify_center()
            .child(svg_icon(ICON_PLAY, size * 0.6, Color::WHITE)),
    )];
    if let Some(ms) = att.duration.filter(|&ms| ms > 0) {
        badges.push(
            div()
                .absolute()
                .left(px(8.0))
                .bottom(px(8.0))
                .px(px(8.0))
                .py(px(3.0))
                .rounded_full()
                .bg(shade)
                .child(ty::label_small(format_duration_secs(ms as u64 / 1000)).text_color(Color::WHITE)),
        );
    }
    badges
}

/// What to show in the place of a picture that isn't there (yet), and what a click on it does if
/// that is to load it.
pub(super) fn missing_picture(app: &ZaloApp, url: &str, p: &M3Palette) -> (Div, Option<Message>) {
    let (icon, action) = match app.missing_image(url) {
        Missing::Loading => (ICON_PHOTO, None),
        Missing::Failed => (ICON_BROKEN_IMAGE, Some("Try again")),
        Missing::HeldBack => (ICON_DOWNLOAD, Some("Load")),
    };
    let what = col()
        .items_center()
        .gap(px(4.0))
        .child(svg_icon(icon, 26.0, p.on_surface_variant))
        .children(action.map(|action| ty::label_small(action).text_color(p.on_surface_variant)));
    (what, action.map(|_| Message::LoadMedia(url.to_string())))
}

/// The picture of a photo, GIF or video, which opens it (or loads it, by `on_click`).
fn media_button(
    msg_id: &str,
    att: &Attachment,
    picture: AnyElement,
    on_click: Message,
    cx: &Context<ZaloApp>,
) -> Div {
    stop_bubble_click(
        div()
            .id(SharedString::from(format!("media-img-{msg_id}")))
            .relative()
            .cursor_pointer()
            .on_click(ZaloApp::on_click(on_click, cx))
            .child(picture)
            .children(clip_badges(att, 48.0)),
    )
}

#[allow(clippy::too_many_arguments)]
fn view_attachment(
    app: &ZaloApp,
    thread: &ThreadSummary,
    att: &Attachment,
    msg: &ChatMessage,
    fg: Color,
    p: &M3Palette,
    motion: Motion,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let kind = if att.kind.as_deref() == Some("call") || att.call.is_some() {
        "call"
    } else {
        att.kind.as_deref().unwrap_or("")
    };
    let sub = with_alpha(fg, 0.72);
    match kind {
        "photo" | "gif" | "sticker" | "video" => {
            let picture_url = att.display_image_url();
            if let Some(image) = picture_url.and_then(|url| app.image(url)) {
                let (w, h) = app
                    .image_size(picture_url.unwrap_or_default())
                    .map(|(w, h)| compute_media_draw_size(w, h, 240.0, 240.0))
                    .unwrap_or((240.0, 180.0));
                let visual = rounded_image_contain(image, w, h, Radius::all(14.0));
                return media_button(&msg.id, att, visual, open_media(att), cx).into_any_element();
            }
            let is_clip = att.clip_url().is_some();
            let (icon, label, on_click) = match picture_url {
                _ if is_clip => (ICON_PLAY, "Play video", Some(open_media(att))),
                Some(url) => {
                    let load = Some(Message::LoadMedia(url.to_string()));
                    match app.missing_image(url) {
                        Missing::Loading => (ICON_PHOTO, "Loading media…", None),
                        Missing::Failed => (ICON_BROKEN_IMAGE, "Couldn't load media. Click to try again.", load),
                        Missing::HeldBack => (ICON_DOWNLOAD, "Media not loaded. Click to load.", load),
                    }
                }
                None => (ICON_PHOTO, "Media unavailable", None),
            };
            let line = row()
                .gap(px(8.0))
                .child(svg_icon(icon, 18.0, fg))
                .child(ty::body_medium(label).text_color(fg));
            match on_click {
                Some(on_click) => stop_bubble_click(
                    pressable(SharedString::from(format!("media-{}", msg.id)), fg)
                        .surface(with_alpha(fg, 0.10))
                        .radius(14.0)
                        .motion(motion)
                        .px(px(12.0))
                        .py(px(10.0))
                        .on_click_msg(on_click, cx)
                        .child(line),
                )
                .into_any_element(),
                None => attachment_card(line, fg).into_any_element(),
            }
        }

        "voice" => {
            let att_dur_ms = att.duration.unwrap_or(0).max(0) as u64;
            let href = att.href.clone().unwrap_or_default();
            let snap = app.backend.voice_player.snapshot();
            let is_this = snap.msg_id.as_deref() == Some(msg.id.as_str());
            let is_playing = is_this && snap.playing;
            let is_loading = is_this && snap.loading;
            let total_ms = if is_this && snap.duration_ms > 0 {
                snap.duration_ms
            } else {
                att_dur_ms
            };
            let pos_ms = if is_this { snap.position_ms } else { 0 };
            let progress = if total_ms > 0 {
                (pos_ms as f32 / total_ms as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };

            let play_bg = if msg.is_self {
                p.chat.on_outgoing
            } else {
                p.chat.chat_bg
            };
            let play_icon = if is_playing { ICON_PAUSE } else { ICON_PLAY };
            let play_btn = filled_icon_button(
                SharedString::from(format!("voice-play-{}", msg.id)),
                play_icon,
                40.0,
                play_bg,
                p.chat.outgoing,
                if href.is_empty() {
                    Message::Noop
                } else {
                    Message::ToggleVoicePlayback {
                        msg_id: msg.id.clone(),
                        url: href.clone(),
                        duration_ms: att_dur_ms,
                    }
                },
                cx,
            )
            .disabled(href.is_empty())
            .motion(motion);

            const SEEK_SEGMENTS: usize = 16;
            let track_interactive = !href.is_empty() || is_this;
            let mut hit_row = row().absolute().inset_0().w_full().h_full();
            for i in 0..SEEK_SEGMENTS {
                let fraction = (i as f32 + 0.5) / SEEK_SEGMENTS as f32;
                let seg_msg = if is_this && !is_loading {
                    Message::SeekVoicePlayback {
                        msg_id: msg.id.clone(),
                        fraction,
                    }
                } else if !href.is_empty() {
                    Message::ToggleVoicePlayback {
                        msg_id: msg.id.clone(),
                        url: href.clone(),
                        duration_ms: att_dur_ms,
                    }
                } else {
                    Message::Noop
                };
                let mut seg = div()
                    .id(SharedString::from(format!("voice-seek-{}-{i}", msg.id)))
                    .flex_1()
                    .h_full();
                if track_interactive {
                    seg = seg
                        .cursor_pointer()
                        .on_click(ZaloApp::on_click(seg_msg, cx));
                }
                hit_row = hit_row.child(seg);
            }

            let track = stop_bubble_click(
                div()
                    .relative()
                    .w(px(164.0))
                    .h(px(16.0))
                    .flex()
                    .items_center()
                    .when(track_interactive, |d| d.cursor_pointer())
                    .child(
                        div()
                            .w_full()
                            .h(px(4.0))
                            .rounded_full()
                            .bg(with_alpha(fg, 0.22))
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(if is_loading { 0.35 } else { progress }))
                                    .rounded_full()
                                    .bg(fg),
                            ),
                    )
                    .child(hit_row),
            );

            let time_label = if is_loading {
                "Loading voice…".to_string()
            } else if is_this {
                format!(
                    "{} / {}",
                    format_duration_secs(pos_ms / 1000),
                    format_duration_secs(total_ms / 1000)
                )
            } else {
                format!("Voice message · {}", format_duration_secs(total_ms / 1000))
            };

            let mut meta_row = row()
                .w(px(164.0))
                .justify_between()
                .gap(px(6.0))
                .child(ty::label_small(time_label).text_color(sub));
            if is_this {
                let speed_label = match snap.speed_x100 {
                    150 => "1.5\u{00d7}",
                    200 => "2\u{00d7}",
                    _ => "1\u{00d7}",
                };
                let speed_bg = with_alpha(fg, if snap.speed_x100 != 100 { 0.22 } else { 0.14 });
                let speed_pill = stop_bubble_click(
                    pressable(SharedString::from(format!("voice-speed-{}", msg.id)), fg)
                        .surface(speed_bg)
                        .radius(10.0)
                        .pressed_radius(6.0)
                        .motion(motion)
                        .h(px(20.0))
                        .px(px(7.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click_msg(Message::CycleVoiceSpeed, cx)
                        .child(
                            ty::label_small(speed_label)
                                .font_weight(SEMIBOLD)
                                .text_color(fg)
                                .whitespace_nowrap(),
                        ),
                );
                meta_row = meta_row.child(speed_pill);
            }

            let mut card = row()
                .gap(px(10.0))
                .child(stop_bubble_click(play_btn))
                .child(
                    col()
                        .gap(px(2.0))
                        .child(track)
                        .child(meta_row),
                );

            if is_playing || is_loading {
                // Keep progress bar and elapsed clock refreshing ~6 times/sec while playing,
                // costing zero frames when idle.
                card = card.child(div().size(px(0.0)).with_animation(
                    SharedString::from(format!("voice-tick-{}", msg.id)),
                    Animation::new(Duration::from_millis(500))
                        .repeat()
                        .with_max_fps(6.0),
                    |el, _| el,
                ));
            }

            card.into_any_element()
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
            let badge = div()
                .size(px(40.0))
                .flex_none()
                .rounded(px(10.0))
                .bg(p.primary_container)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    ty::label_small(if ext.is_empty() {
                        "FILE".to_string()
                    } else {
                        truncate_chars(&ext, 4)
                    })
                    .font_weight(BOLD)
                    .text_color(p.on_primary_container),
                );
            let card_inner = row()
                .gap(px(10.0))
                .child(badge)
                .child(
                    col()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(
                            ty::body_medium(truncate_chars(name, 40))
                                .font_weight(MEDIUM)
                                .text_color(fg),
                        )
                        .child(ty::body_small(size).text_color(sub)),
                );
            if href.is_empty() {
                attachment_card(card_inner, fg).into_any_element()
            } else {
                stop_bubble_click(
                    pressable(SharedString::from(format!("file-{}", msg.id)), fg)
                        .surface(with_alpha(fg, 0.10))
                        .radius(14.0)
                        .motion(motion)
                        .px(px(12.0))
                        .py(px(10.0))
                        .on_click_msg(
                            Message::OpenAttachment {
                                url: href,
                                name: name.to_string(),
                                ext: att.file_ext.clone(),
                            },
                            cx,
                        )
                        .child(card_inner),
                )
                .into_any_element()
            }
        }

        "link" | "embed" | "oa" | "zns" => {
            let title = att.title.as_deref().unwrap_or("Link");
            let desc = att.description.as_deref().unwrap_or("");
            let domain = att.domain.as_deref().unwrap_or("");
            let href = att.remote_href().unwrap_or_default().to_string();
            let cta = att.action_label.as_deref().unwrap_or("Open");
            let mut c = col()
                .w_full()
                .min_w(px(0.0))
                .gap(px(4.0))
                .child(
                    ty::body_medium(soft_wrap_long_tokens(title, 22))
                        .font_weight(SEMIBOLD)
                        .text_color(fg),
                );
            if !desc.is_empty() {
                c = c.child(
                    ty::body_small(soft_wrap_long_tokens(&truncate_chars(desc, 200), 22))
                        .text_color(sub),
                );
            }
            if !domain.is_empty() {
                c = c.child(
                    ty::label_small(soft_wrap_long_tokens(domain, 22))
                        .text_color(sub),
                );
            }
            if !href.is_empty() {
                c = c.child(div().pt(px(4.0)).child(stop_bubble_click(
                    button(
                        SharedString::from(format!("link-cta-{}", msg.id)),
                        cta.to_string(),
                        ButtonKind::Tonal,
                        p,
                        Message::OpenExternalUrl(href),
                        cx,
                    )
                    .h(px(34.0))
                    .px(px(14.0))
                    .motion(motion),
                )));
            }
            attachment_card(c, fg).into_any_element()
        }

        "contact" | "card" => {
            let name = att.title.as_deref().unwrap_or("Contact card");
            let uid = att.user_id.clone().unwrap_or_default();
            let phone = att.phone.as_deref().unwrap_or("");
            let mut card = row()
                .gap(px(10.0))
                .child(avatar(
                    name,
                    app.person_image(&uid),
                    &format!("user:{uid}"),
                    false,
                    40.0,
                    app.settings.hide_avatars,
                    p,
                ))
                .child(
                    col()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(ty::body_medium(name.to_string()).font_weight(MEDIUM).text_color(fg))
                        .child(
                            ty::body_small(if phone.is_empty() {
                                "Zalo contact".to_string()
                            } else {
                                phone.to_string()
                            })
                            .text_color(sub),
                        ),
                );
            if !uid.is_empty() {
                card = card.child(stop_bubble_click(
                    button(
                        SharedString::from(format!("contact-msg-{}", msg.id)),
                        "Message",
                        ButtonKind::Tonal,
                        p,
                        Message::OpenUserThread {
                            user_id: uid,
                            name: name.to_string(),
                        },
                        cx,
                    )
                    .h(px(34.0))
                    .px(px(14.0))
                    .motion(motion),
                ));
            }
            attachment_card(card, fg).into_any_element()
        }

        "location" => {
            let title = att.title.as_deref().unwrap_or("Shared location");
            let href = att.remote_href().unwrap_or_default().to_string();
            let mut r = row()
                .gap(px(10.0))
                .child(ty::body_medium(format!("📍 {title}")).text_color(fg));
            if !href.is_empty() {
                r = r.child(stop_bubble_click(
                    button(
                        SharedString::from(format!("loc-map-{}", msg.id)),
                        "Map",
                        ButtonKind::Tonal,
                        p,
                        Message::OpenExternalUrl(href),
                        cx,
                    )
                    .h(px(34.0))
                    .px(px(14.0))
                    .motion(motion),
                ));
            }
            attachment_card(r, fg).into_any_element()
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

            let mut info_col = col()
                .gap(px(1.0))
                .child(ty::body_medium(label).font_weight(MEDIUM).text_color(tint));
            if let Some(dur_ms) = att.duration.filter(|&d| d > 0) {
                let length = format_duration_secs(dur_ms as u64 / 1000);
                info_col = info_col.child(ty::label_small(length).text_color(sub));
            }

            let header = row()
                .gap(px(10.0))
                .child(
                    div()
                        .size(px(36.0))
                        .flex_none()
                        .rounded_full()
                        .bg(with_alpha(fg, 0.12))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(svg_icon(call_icon, 20.0, tint)),
                )
                .child(info_col);

            if thread.kind == "user" {
                let call_back_btn = stop_bubble_click(
                    pressable(
                        SharedString::from(format!("call-back-{}", msg.id)),
                        p.on_secondary_container,
                    )
                    .surface(p.secondary_container)
                    .radius(20.0)
                    .pressed_radius(12.0)
                    .motion(motion)
                    .px(px(12.0))
                    .py(px(6.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .on_click_msg(
                        Message::StartCall {
                            user_id: thread.id.clone(),
                            video,
                        },
                        cx,
                    )
                    .child(svg_icon(call_icon, 16.0, p.on_secondary_container))
                    .child(
                        ty::label_medium("Call back")
                            .font_weight(MEDIUM)
                            .text_color(p.on_secondary_container)
                            .whitespace_nowrap(),
                    ),
                );
                attachment_card(col().gap(px(8.0)).items_start().child(header).child(call_back_btn), fg)
                    .into_any_element()
            } else {
                header.into_any_element()
            }
        }

        "poll" => {
            if let Some(pref) = &att.poll {
                if pref.event.is_some() {
                    // Somebody voted or closed it. The poll itself is further up.
                    return row()
                        .gap(px(6.0))
                        .child(svg_icon(ICON_POLL, 18.0, fg))
                        .child(
                            ty::body_medium(format!("Poll updated: {}", pref.question))
                                .min_w(px(0.0))
                                .text_color(fg),
                        )
                        .into_any_element();
                }
                if let Some(detail) = app.polls.get(&pref.poll_id) {
                    return view_poll_card(app, detail, fg, p, motion, window, cx);
                }
                let pid = pref.poll_id;
                let q = if pref.question.is_empty() {
                    "Group poll".to_string()
                } else {
                    pref.question.clone()
                };
                return attachment_card(
                    col()
                        .gap(px(8.0))
                        .items_start()
                        .child(
                            row()
                                .gap(px(8.0))
                                .child(svg_icon(ICON_POLL, 18.0, fg))
                                .child(ty::body_medium(q).font_weight(SEMIBOLD).text_color(fg)),
                        )
                        .child(stop_bubble_click(
                            button(
                                SharedString::from(format!("poll-fetch-{pid}")),
                                "Show poll",
                                ButtonKind::Tonal,
                                p,
                                Message::ShowPoll(pid),
                                cx,
                            )
                            .h(px(34.0))
                            .px(px(14.0))
                            .motion(motion),
                        )),
                    fg,
                )
                .into_any_element();
            }
            ty::body_medium("Poll").text_color(fg).into_any_element()
        }

        _ => {
            let fallback = att
                .title
                .as_deref()
                .or(att.description.as_deref())
                .unwrap_or("Attachment");
            ty::body_medium(format!("📎 {fallback}"))
                .text_color(fg)
                .into_any_element()
        }
    }
}

fn view_poll_card(
    app: &ZaloApp,
    poll: &PollDetail,
    fg: Color,
    p: &M3Palette,
    motion: Motion,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let sub = with_alpha(fg, 0.72);
    let mut c = col()
        .w(px(280.0))
        .gap(px(8.0))
        .child(
            row()
                .gap(px(8.0))
                .child(svg_icon(ICON_POLL, 18.0, fg))
                .child(ty::title_medium(poll.question.clone()).text_color(fg)),
        )
        .child(
            ty::body_small(format!(
                "{} · {}{}",
                poll.votes_label(),
                if poll.closed || poll.expired {
                    "Closed"
                } else {
                    "Open"
                },
                if poll.anonymous { " · Anonymous" } else { "" }
            ))
            .text_color(sub),
        );

    let can_vote = poll.can_vote && !poll.closed && !poll.expired;
    for opt in &poll.options {
        let pct = poll.share(opt);
        let voted = opt.voted || poll.my_votes.contains(&opt.id);
        let bar_fill = if voted {
            with_alpha(fg, 0.28)
        } else {
            with_alpha(fg, 0.16)
        };

        let opt_btn = pressable(
            SharedString::from(format!("poll-{}-opt-{}", poll.poll_id, opt.id)),
            fg,
        )
        .surface(with_alpha(fg, 0.06))
        .radius(12.0)
        .motion(motion)
        .w_full()
        .h(px(40.0))
        .disabled(!can_vote)
        .on_click_msg(
            Message::VotePollOption {
                poll_id: poll.poll_id,
                option_id: opt.id,
            },
            cx,
        )
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(relative(pct.max(0.01)))
                .rounded(px(12.0))
                .bg(bar_fill),
        )
        .child(
            row()
                .size_full()
                .px(px(10.0))
                .gap(px(8.0))
                .relative()
                .child(svg_icon(
                    if voted { ICON_CHECK_CIRCLE } else { ICON_RECORD },
                    18.0,
                    if voted { fg } else { with_alpha(fg, 0.4) },
                ))
                .child(
                    ty::body_medium(opt.text.clone())
                        .text_color(fg)
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate(),
                )
                .when(!poll.results_hidden, |el| {
                    el.child(
                        ty::label_medium(format!("{}%", (pct * 100.0).round() as i32))
                            .text_color(sub)
                            .whitespace_nowrap(),
                    )
                }),
        );

        c = c.child(stop_bubble_click(opt_btn));
    }

    if poll.can_add_options && !poll.closed && !poll.expired {
        let draft = app
            .poll_new_option
            .get(&poll.poll_id)
            .cloned()
            .unwrap_or_default();
        let pid = poll.poll_id;
        let input = app.text_input(
            SharedString::from(format!("poll-add-opt-{pid}")),
            &draft,
            InputOptions::placeholder("Add option…"),
            move |v| Message::PollNewOptionChanged { poll_id: pid, text: v },
            Some(Message::AddPollOption(pid)),
            window,
            cx,
        );
        c = c.child(stop_bubble_click(
            row()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(36.0))
                        .px(px(12.0))
                        .rounded_full()
                        .bg(p.surface_container_high)
                        .flex()
                        .items_center()
                        .child(bare_input(&input).text_size(px(14.0))),
                )
                .child(
                    button(
                        SharedString::from(format!("poll-add-btn-{pid}")),
                        "Add",
                        ButtonKind::Tonal,
                        p,
                        Message::AddPollOption(pid),
                        cx,
                    )
                    .h(px(36.0))
                    .px(px(14.0))
                    .motion(motion),
                ),
        ));
    }

    if poll.can_close && !poll.closed {
        c = c.child(stop_bubble_click(
            pressable(
                SharedString::from(format!("poll-close-{}", poll.poll_id)),
                fg,
            )
            .radius(999.0)
            .motion(motion)
            .px(px(12.0))
            .py(px(8.0))
            .on_click_msg(Message::LockPoll(poll.poll_id), cx)
            .child(ty::label_large("Close poll").text_color(fg)),
        ));
    }

    c.into_any_element()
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
    fn layout_reuses_rows_until_message_edit_thread_switch_or_album_mode_change() {
        let cache = LayoutCache::default();
        let mut msgs = [photo_msg("a", "u1", false, 10), photo_msg("b", "u1", false, 11)];
        let first = cache.layout(1, 42, &msgs, true);
        assert_eq!(first.display_items.len(), 1);
        let next = cache.layout(1, 42, &msgs, true);
        assert!(Rc::ptr_eq(&first.flags, &next.flags));
        assert!(Rc::ptr_eq(&first.display_items, &next.display_items));
        assert_eq!(cache.layout(1, 42, &msgs, false).display_items.len(), 2);
        assert_eq!(cache.layout(1, 43, &msgs, true).display_items.len(), 1);
        msgs[1] = text_msg("b", "edited", 11);
        assert_eq!(cache.layout(2, 43, &msgs, true).display_items.len(), 2);
        msgs[1] = photo_msg("c", "u1", false, 11);
        assert_eq!(cache.layout(2, 44, &msgs, true).display_items.len(), 1);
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
            photo_msg("p1", "u1", false, base + 1_000), // pairs with p0 -> Album([0, 1])
            captioned,                                  // caption breaks album -> Single(2)
            photo_msg("p3", "u1", false, base + 3_000), // alone before >10s gap -> Single(3)
            photo_msg("p4", "u1", false, base + 15_000), // >10s after p3 -> Single(4)
            recalled,                                   // recalled -> Single(5)
            quoted,                                     // quoted -> Single(6)
            photo_msg("p7", "u2", false, base + 16_000), // different sender -> Single(7)
            photo_msg("p8", "me", true, base + 17_000), // self photo 1
            photo_msg("p9", "me", true, base + 22_000), // self photo 2 (within 10s) -> Album([8, 9])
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
        assert!(flat
            .iter()
            .all(|it| matches!(it, MessageDisplayItem::Single(_))));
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
    fn search_cache_tracks_query_and_same_length_edits() {
        let cache = SearchCache::default();
        let mut msgs = [text_msg("1", "green", 0), text_msg("2", "red", 1)];
        let first = cache.matches(1, 42, &msgs, "red");
        assert_eq!(*first, [1]);
        assert!(Rc::ptr_eq(&first, &cache.matches(1, 42, &msgs, " red ")));
        assert_eq!(*cache.matches(1, 42, &msgs, "green"), [0]);
        msgs[1].text = "green".into();
        assert_eq!(*cache.matches(2, 42, &msgs, "green"), [0, 1]);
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
        assert_eq!(
            compute_in_chat_search_matches(&msgs, "tieng viet"),
            vec![3]
        );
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

    #[test]
    fn media_draw_size_preserves_aspect_without_cropping() {
        // Tall phone screenshot (1080x2400) narrows cleanly instead of clipping top/bottom.
        let (w, h) = compute_media_draw_size(1080, 2400, 280.0, 360.0);
        assert_eq!((w, h), (162.0, 360.0));

        // Standard 4:3 landscape fits full width at true height.
        let (w, h) = compute_media_draw_size(1600, 1200, 280.0, 360.0);
        assert_eq!((w, h), (280.0, 210.0));

        // Very wide banner clamps height to a tappable minimum without exceeding max_w.
        let (w, h) = compute_media_draw_size(2000, 200, 280.0, 360.0);
        assert_eq!((w, h), (280.0, 64.0));
    }

    #[test]
    fn placeholder_captions_strip_and_allow_album_grouping() {
        let base = 1_700_000_000_000i64;
        let mut p1 = photo_msg("p1", "u1", false, base);
        p1.text = "[Photo]".to_string();
        p1.attachment.as_mut().unwrap().title = None;
        let mut p2 = photo_msg("p2", "u1", false, base + 1_000);
        p2.text = "[Photo]".to_string();
        p2.attachment.as_mut().unwrap().title = None;
        let mut p3 = photo_msg("p3", "u1", false, base + 2_000);
        p3.text = "Real caption".to_string();

        assert_eq!(effective_media_caption(&p1), None);
        assert_eq!(effective_media_caption(&p2), None);
        assert_eq!(effective_media_caption(&p3).as_deref(), Some("Real caption"));

        assert_eq!(text_to_copy(&p1), None);
        assert_eq!(text_to_copy(&p3).as_deref(), Some("Real caption"));

        let msgs = vec![p1, p2, p3];
        let flags = compute_bubble_grouping(&msgs);
        let items = group_messages_for_display(&msgs, &flags, true);
        assert_eq!(
            items,
            vec![
                MessageDisplayItem::Album(vec![0, 1]),
                MessageDisplayItem::Single(2),
            ]
        );
    }

    #[test]
    fn copying_a_message_with_a_link_card_gives_what_was_written_or_the_address() {
        let mut link = photo_msg("l1", "u1", false, 1_000);
        let card = link.attachment.as_mut().unwrap();
        (card.kind, card.href) = (Some("link".to_string()), Some("https://example.com/a".to_string()));
        for (text, copied) in [
            ("", "https://example.com/a"),
            ("https://example.com/a", "https://example.com/a"),
            ("Look at https://example.com/a", "Look at https://example.com/a"),
        ] {
            link.text = text.to_string();
            assert_eq!(text_to_copy(&link).as_deref(), Some(copied), "{text}");
        }
    }

    #[test]
    fn drawer_reserves_space_for_chat() {
        assert!(!can_dock_info(1020.0));
        assert!(!can_dock_info(1080.0));
        assert!(can_dock_info(1180.0));
        assert!(can_dock_info(1200.0));
        assert!(can_dock_info(1440.0));
    }

    #[test]
    fn soft_wrap_inserts_breaks_into_long_urls_and_tokens() {
        let short = "Hello world";
        assert_eq!(soft_wrap_long_tokens(short, 22), short);

        let url = "https://cdn.example.com/attachments/1234567890/very_long_filename_without_spaces.png";
        let wrapped = soft_wrap_long_tokens(url, 22);
        assert!(wrapped.contains('\u{200B}'));
        assert_eq!(wrapped.replace('\u{200B}', ""), url);

        let aaa = "A".repeat(60);
        let wrapped_aaa = soft_wrap_long_tokens(&aaa, 22);
        assert!(wrapped_aaa.matches('\u{200B}').count() >= 2);
        assert_eq!(wrapped_aaa.replace('\u{200B}', ""), aaa);
    }
}
