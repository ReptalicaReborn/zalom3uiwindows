//! Conversation pane (`ChatScreen.kt`) — GPUI port in progress.

use gpui_kit::{div, AnyElement, Context, IntoElement, ParentElement as _, Styled as _, Window};

use crate::ui::theme::M3Palette;
use crate::ui::{Message, ZaloApp};
use crate::models::{ChatMessage, ThreadSummary};
use crate::utils::{fold_for_search, BubbleGroupFlags};
#[cfg(test)]
use crate::utils::compute_bubble_grouping;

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

/// The empty center pane shown before any chat is picked.
pub fn view_no_chat_selected(p: &M3Palette) -> AnyElement {
    let _ = p;
    div().size_full().flex().items_center().justify_center().child("No chat selected (porting to GPUI)").into_any_element()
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
    let _ = (app, thread, p, narrow, window, cx, Message::Noop);
    div().size_full().flex().items_center().justify_center().child("Chat (porting to GPUI)").into_any_element()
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


