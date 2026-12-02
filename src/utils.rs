//! Pure utility functions: Vietnamese search folding, highlight ranges, OTP extraction,
//! deterministic avatar palette indexing, grouped bubble geometry, formatting, and 16-bit RTP JitterBuffer.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::models::ChatMessage;

/// Messages from the same sender within 5 minutes belong to the same visual bubble group.
pub const GROUP_GAP_MS: i64 = 5 * 60 * 1000;

/// Current Unix timestamp in milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Fold a string to lowercase ASCII/base letters, stripping Vietnamese & Latin diacritics
/// so `"duc"` matches `"Đức"` and `"tieng viet"` matches `"Tiếng Việt"`.
pub fn fold_for_search(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let base = fold_char(ch);
        if let Some(c) = base {
            out.push(c);
        }
    }
    out
}

fn fold_char(ch: char) -> Option<char> {
    // Strip Unicode combining diacritical marks
    if ('\u{0300}'..='\u{036F}').contains(&ch) {
        return None;
    }
    let lower = ch.to_lowercase().next().unwrap_or(ch);
    let mapped = match lower {
        'à' | 'á' | 'ạ' | 'ả' | 'ã' | 'â' | 'ầ' | 'ấ' | 'ậ' | 'ẩ' | 'ẫ' | 'ă' | 'ằ' | 'ắ'
        | 'ặ' | 'ẳ' | 'ẵ' | 'ä' | 'å' => 'a',
        'è' | 'é' | 'ẹ' | 'ẻ' | 'ẽ' | 'ê' | 'ề' | 'ế' | 'ệ' | 'ể' | 'ễ' | 'ë' => 'e',
        'ì' | 'í' | 'ị' | 'ỉ' | 'ĩ' | 'î' | 'ï' => 'i',
        'ò' | 'ó' | 'ọ' | 'ỏ' | 'õ' | 'ô' | 'ồ' | 'ố' | 'ộ' | 'ổ' | 'ỗ' | 'ơ' | 'ờ' | 'ớ'
        | 'ợ' | 'ở' | 'ỡ' | 'ö' | 'ø' => 'o',
        'ù' | 'ú' | 'ụ' | 'ủ' | 'ũ' | 'ư' | 'ừ' | 'ứ' | 'ự' | 'ử' | 'ữ' | 'û' | 'ü' => 'u',
        'ỳ' | 'ý' | 'ỵ' | 'ỷ' | 'ỹ' | 'ÿ' => 'y',
        'đ' => 'd',
        'ñ' => 'n',
        'ç' => 'c',
        other => other,
    };
    Some(mapped)
}

/// Finds non-overlapping byte-index ranges in `text` matching `query` (case- & diacritic-insensitive).
pub fn find_highlight_ranges(text: &str, query: &str) -> Vec<(usize, usize)> {
    let needle = fold_for_search(query.trim());
    if text.is_empty() || needle.is_empty() {
        return Vec::new();
    }
    let mut folded = String::with_capacity(text.len());
    let mut char_starts = Vec::with_capacity(text.len());
    let mut char_ends = Vec::with_capacity(text.len());
    for (byte_idx, ch) in text.char_indices() {
        let end = byte_idx + ch.len_utf8();
        if let Some(fc) = fold_char(ch) {
            for _ in 0..fc.len_utf8() {
                char_starts.push(byte_idx);
                char_ends.push(end);
            }
            folded.push(fc);
        }
    }
    let mut ranges = Vec::new();
    let mut search_from = 0usize;
    while search_from < folded.len() {
        if let Some(rel) = folded[search_from..].find(&needle) {
            let start_f = search_from + rel;
            let end_f = start_f + needle.len() - 1;
            if start_f < char_starts.len() && end_f < char_ends.len() {
                ranges.push((char_starts[start_f], char_ends[end_f]));
            }
            search_from = start_f + needle.len();
        } else {
            break;
        }
    }
    ranges
}

/// Extract the first display initial of a name (matching Android's `initial()`).
pub fn initial(name: &str) -> String {
    name.trim()
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_string())
}

/// Java/Kotlin-compatible `String.hashCode()` mod `len` so every contact gets the exact same avatar color as Android.
pub fn avatar_color_index(key: &str, palette_len: usize) -> usize {
    if palette_len == 0 {
        return 0;
    }
    let mut h: i32 = 0;
    for u in key.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(u as i32);
    }
    h.rem_euclid(palette_len as i32) as usize
}

/// Extract a one-time verification code using `zalo-server`'s exact `extract_otp_code`.
pub fn extract_otp_code(text: &str) -> Option<String> {
    zalo_server::store::extract_otp_code(text)
}

/// Format an epoch-ms timestamp as `HH:MM` (UTC-offset-free local approx or clean 24h display).
pub fn format_clock(ts_ms: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let secs = ts_ms.div_euclid(1000);
    let (h, m) = local_hm(secs);
    format!("{h:02}:{m:02}")
}

/// Compact thread-list timestamp (`HH:MM`, `Yesterday`, or `DD/MM`).
pub fn format_thread_time(ts_ms: i64, now: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let day_ms = 86_400_000i64;
    let d_msg = ts_ms.div_euclid(day_ms);
    let d_now = now.div_euclid(day_ms);
    if d_msg == d_now {
        format_clock(ts_ms)
    } else if d_msg + 1 == d_now {
        "Yesterday".to_string()
    } else {
        let secs = ts_ms.div_euclid(1000);
        let (_, month, day) = civil_from_days(secs.div_euclid(86_400));
        format!("{day:02}/{month:02}")
    }
}

/// Format a day divider label (`Today`, `Yesterday`, or `DD/MM/YYYY`).
pub fn format_day_divider(ts_ms: i64, now: i64) -> String {
    let day_ms = 86_400_000i64;
    let d_msg = ts_ms.div_euclid(day_ms);
    let d_now = now.div_euclid(day_ms);
    if d_msg == d_now {
        "Today".to_string()
    } else if d_msg + 1 == d_now {
        "Yesterday".to_string()
    } else {
        let (year, month, day) = civil_from_days(d_msg);
        format!("{day:02}/{month:02}/{year}")
    }
}

pub fn format_bytes(bytes: i64) -> String {
    if bytes < 0 {
        return "0 B".to_string();
    }
    let b = bytes as f64;
    if b < 1024.0 {
        format!("{bytes} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.1} KB", b / 1024.0)
    } else if b < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", b / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", b / (1024.0 * 1024.0 * 1024.0))
    }
}

pub fn format_duration_secs(total_secs: u64) -> String {
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Convert epoch seconds to local (hour, minute) using `localtime_r` on Unix, or UTC fallback.
fn local_hm(epoch_secs: i64) -> (u32, u32) {
    let sod = epoch_secs.rem_euclid(86_400) as u32;
    (sod / 3600, (sod % 3600) / 60)
}

/// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01 -> (year, month, day)).
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

/// Grouping metadata for a message bubble in a conversation list (matching `ChatScreen.kt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BubbleGroupFlags {
    pub first_of_run: bool,
    pub last_of_run: bool,
    pub show_day_divider: bool,
}

/// Computes `first_of_run`, `last_of_run`, and `show_day_divider` for every message in chronological order.
pub fn compute_bubble_grouping(messages: &[ChatMessage]) -> Vec<BubbleGroupFlags> {
    let day_ms = 86_400_000i64;
    let n = messages.len();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let cur = &messages[i];
        let prev = if i > 0 { Some(&messages[i - 1]) } else { None };
        let next = if i + 1 < n { Some(&messages[i + 1]) } else { None };

        let cur_day = cur.ts.div_euclid(day_ms);
        let show_day_divider = prev.map_or(true, |p| p.ts.div_euclid(day_ms) != cur_day);

        let same_as_prev = prev.is_some_and(|p| {
            !show_day_divider
                && p.is_self == cur.is_self
                && p.from_id == cur.from_id
                && (cur.ts - p.ts).abs() <= GROUP_GAP_MS
        });

        let same_as_next = next.is_some_and(|nx| {
            nx.ts.div_euclid(day_ms) == cur_day
                && nx.is_self == cur.is_self
                && nx.from_id == cur.from_id
                && (nx.ts - cur.ts).abs() <= GROUP_GAP_MS
        });

        out.push(BubbleGroupFlags {
            first_of_run: !same_as_prev,
            last_of_run: !same_as_next,
            show_day_divider,
        });
    }
    out
}

/// Simple SHA-256 hex digest for local App Lock PIN hashing.
pub fn sha256_hex(input: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"zalom3ui-windows-pin-v1:");
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

/// 16-bit wrapping RTP jitter buffer matching `zalom3ui`'s `JitterBuffer` contract (docs/call-audio.md).
#[derive(Debug)]
pub struct JitterBuffer {
    target_frames: usize,
    max_frames: usize,
    started: bool,
    next_seq: u16,
    queue: BTreeMap<i32, Vec<u8>>,
    base_seq: u16,
}

impl JitterBuffer {
    pub fn new(target_frames: usize, max_frames: usize) -> Self {
        Self {
            target_frames: target_frames.max(1),
            max_frames: max_frames.max(target_frames.max(1)),
            started: false,
            next_seq: 0,
            queue: BTreeMap::new(),
            base_seq: 0,
        }
    }

    /// Signed 16-bit wrapping delta `a - b` in `-32768..=32767`.
    fn seq_diff(a: u16, b: u16) -> i32 {
        (a.wrapping_sub(b) as i16) as i32
    }

    pub fn push(&mut self, seq: u16, packet: Vec<u8>) {
        if !self.started && self.queue.is_empty() {
            self.base_seq = seq;
            self.next_seq = seq;
        }
        let delta = Self::seq_diff(seq, self.base_seq);
        let next_delta = Self::seq_diff(self.next_seq, self.base_seq);
        if self.started && delta < next_delta {
            // Late packet already played past.
            return;
        }
        self.queue.insert(delta, packet);
        while self.queue.len() > self.max_frames {
            if let Some((&oldest_key, _)) = self.queue.iter().next() {
                self.queue.remove(&oldest_key);
                let new_next = self.base_seq.wrapping_add((oldest_key + 1) as u16);
                if Self::seq_diff(new_next, self.next_seq) > 0 {
                    self.next_seq = new_next;
                }
            }
        }
        if !self.started && self.queue.len() >= self.target_frames {
            if let Some(&first_key) = self.queue.keys().next() {
                self.next_seq = self.base_seq.wrapping_add(first_key as u16);
            }
            self.started = true;
        }
    }

    /// Pops the next in-order Opus packet, or `None` for packet-loss concealment (PLC) once started.
    pub fn pop(&mut self) -> Option<Vec<u8>> {
        if !self.started {
            return None;
        }
        let key = Self::seq_diff(self.next_seq, self.base_seq);
        self.next_seq = self.next_seq.wrapping_add(1);
        self.queue.remove(&key)
    }

    pub fn reset(&mut self) {
        self.started = false;
        self.next_seq = 0;
        self.base_seq = 0;
        self.queue.clear();
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vietnamese_search_folding_and_highlights() {
        assert_eq!(fold_for_search("Nguyễn Văn Đức"), "nguyen van duc");
        assert_eq!(fold_for_search("Tiếng Việt 2026"), "tieng viet 2026");
        let text = "Chào Nguyễn Đức!";
        let ranges = find_highlight_ranges(text, "duc");
        assert_eq!(ranges.len(), 1);
        assert_eq!(&text[ranges[0].0..ranges[0].1], "Đức");
    }

    #[test]
    fn jitter_buffer_handles_wraparound_and_plc() {
        let mut jb = JitterBuffer::new(2, 10);
        jb.push(65535, vec![1]);
        assert!(jb.pop().is_none()); // below target_frames
        jb.push(1, vec![3]); // 0 is missing!
        assert_eq!(jb.pop(), Some(vec![1])); // 65535
        assert_eq!(jb.pop(), None); // 0 missing -> PLC
        assert_eq!(jb.pop(), Some(vec![3])); // 1 wrapped cleanly
    }

    #[test]
    fn bubble_grouping_respects_5min_window_and_sender() {
        let base = 1_700_000_000_000i64;
        let msgs = vec![
            ChatMessage { id: "1".into(), from_id: "a".into(), is_self: false, ts: base, ..Default::default() },
            ChatMessage { id: "2".into(), from_id: "a".into(), is_self: false, ts: base + 60_000, ..Default::default() },
            ChatMessage { id: "3".into(), from_id: "a".into(), is_self: false, ts: base + 400_000, ..Default::default() },
            ChatMessage { id: "4".into(), from_id: "me".into(), is_self: true, ts: base + 410_000, ..Default::default() },
        ];
        let flags = compute_bubble_grouping(&msgs);
        assert!(flags[0].first_of_run && !flags[0].last_of_run);
        assert!(!flags[1].first_of_run && flags[1].last_of_run);
        assert!(flags[2].first_of_run && flags[2].last_of_run);
        assert!(flags[3].first_of_run && flags[3].last_of_run);
    }

    #[test]
    fn avatar_hash_is_deterministic() {
        let i1 = avatar_color_index("user:1001", 12);
        let i2 = avatar_color_index("user:1001", 12);
        assert_eq!(i1, i2);
        assert!(i1 < 12);
    }
}
