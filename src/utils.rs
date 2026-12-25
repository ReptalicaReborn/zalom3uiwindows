//! Pure utility functions: Vietnamese search folding, highlight ranges, OTP extraction,
//! deterministic avatar palette indexing, grouped bubble geometry, formatting, and 16-bit RTP JitterBuffer.

use std::collections::BTreeMap;
use std::ops::Range;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::backend::events::os_utc_offset_secs;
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

/// The local UTC offset in seconds (east positive) at a Unix time in seconds.
type UtcOffset<'a> = &'a dyn Fn(i64) -> i32;

/// Days since 1970-01-01 on the local calendar.
fn local_day(ts_ms: i64, offset: UtcOffset) -> i64 {
    let secs = ts_ms.div_euclid(1000);
    (secs + i64::from(offset(secs))).div_euclid(86_400)
}

/// Format an epoch-ms timestamp as local 24-hour `HH:MM`.
pub fn format_clock(ts_ms: i64) -> String {
    format_clock_at(ts_ms, &os_utc_offset_secs)
}

fn format_clock_at(ts_ms: i64, offset: UtcOffset) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let secs = ts_ms.div_euclid(1000);
    let sod = (secs + i64::from(offset(secs))).rem_euclid(86_400);
    let (h, m) = (sod / 3600, (sod % 3600) / 60);
    format!("{h:02}:{m:02}")
}

/// `HH:MM`, with the date unless it's today.
pub fn format_when(ts_ms: i64, now: i64) -> String {
    format_when_at(ts_ms, now, &os_utc_offset_secs)
}

fn format_when_at(ts_ms: i64, now: i64, offset: UtcOffset) -> String {
    let clock = format_clock_at(ts_ms, offset);
    let day = local_day(ts_ms, offset);
    if day == local_day(now, offset) {
        return clock;
    }
    let (_, month, day) = civil_from_days(day);
    format!("{day:02}/{month:02} {clock}")
}

/// Compact thread-list timestamp (`HH:MM`, `Yesterday`, or `DD/MM`).
pub fn format_thread_time(ts_ms: i64, now: i64) -> String {
    format_thread_time_at(ts_ms, now, &os_utc_offset_secs)
}

fn format_thread_time_at(ts_ms: i64, now: i64, offset: UtcOffset) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let d_msg = local_day(ts_ms, offset);
    let d_now = local_day(now, offset);
    if d_msg == d_now {
        format_clock_at(ts_ms, offset)
    } else if d_msg + 1 == d_now {
        "Yesterday".to_string()
    } else {
        let (_, month, day) = civil_from_days(d_msg);
        format!("{day:02}/{month:02}")
    }
}

/// Format a day divider label (`Today`, `Yesterday`, or `DD/MM/YYYY`).
pub fn format_day_divider(ts_ms: i64, now: i64) -> String {
    format_day_divider_at(ts_ms, now, &os_utc_offset_secs)
}

fn format_day_divider_at(ts_ms: i64, now: i64, offset: UtcOffset) -> String {
    let d_msg = local_day(ts_ms, offset);
    let d_now = local_day(now, offset);
    if d_msg == d_now {
        "Today".to_string()
    } else if d_msg + 1 == d_now {
        "Yesterday".to_string()
    } else {
        format_date_at(ts_ms, offset)
    }
}

/// `DD/MM/YYYY`.
pub fn format_date(ts_ms: i64) -> String {
    format_date_at(ts_ms, &os_utc_offset_secs)
}

fn format_date_at(ts_ms: i64, offset: UtcOffset) -> String {
    let (year, month, day) = civil_from_days(local_day(ts_ms, offset));
    format!("{day:02}/{month:02}/{year}")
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
    compute_bubble_grouping_at(messages, &os_utc_offset_secs)
}

fn compute_bubble_grouping_at(messages: &[ChatMessage], offset: UtcOffset) -> Vec<BubbleGroupFlags> {
    let days: Vec<i64> = messages.iter().map(|m| local_day(m.ts, offset)).collect();
    // Those stand between the bubbles.
    let notices: Vec<bool> = messages.iter().map(|m| m.notice().is_some()).collect();
    let n = messages.len();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let cur = &messages[i];
        let prev = if i > 0 { Some(&messages[i - 1]) } else { None };
        let next = if i + 1 < n { Some(&messages[i + 1]) } else { None };

        let show_day_divider = i == 0 || days[i - 1] != days[i];

        let same_as_prev = prev.is_some_and(|p| {
            !show_day_divider
                && !notices[i]
                && !notices[i - 1]
                && p.is_self == cur.is_self
                && p.from_id == cur.from_id
                && (cur.ts - p.ts).abs() <= GROUP_GAP_MS
        });

        let same_as_next = next.is_some_and(|nx| {
            days[i + 1] == days[i]
                && !notices[i]
                && !notices[i + 1]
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

/// Puts the numbered sound packets of a call in order and hands out one per 20 ms, like the
/// `JitterBuffer` of `zalom3ui` (docs/call-audio.md).
///
/// It first collects `target_frames` packets, so that small delays don't cause gaps.
#[derive(Debug)]
pub struct JitterBuffer {
    target_frames: usize,
    max_frames: usize,
    playing: bool,
    /// The number of the packet to hand out next, counting on where the 16-bit ones start over.
    next: i64,
    packets: BTreeMap<i64, Vec<u8>>,
    /// How often in a row nothing was left.
    dry_pops: u32,
}

impl JitterBuffer {
    /// After a second without anything to play it starts over with whatever comes next. The sender
    /// may have paused, or everything arrives later than before and would be too late forever.
    const DRY_RESET: u32 = 50;

    pub fn new(target_frames: usize, max_frames: usize) -> Self {
        let target_frames = target_frames.max(1);
        Self {
            target_frames,
            max_frames: max_frames.max(target_frames),
            playing: false,
            next: 0,
            packets: BTreeMap::new(),
            dry_pops: 0,
        }
    }

    pub fn push(&mut self, seq: u16, packet: Vec<u8>) {
        if !self.playing && self.packets.is_empty() {
            self.next = i64::from(seq);
        }
        let at = self.next + i64::from(seq.wrapping_sub(self.next as u16) as i16);
        let max_frames = self.max_frames as i64;
        if self.playing && at < self.next {
            // Its time has passed.
            return;
        }
        if self.playing && at - self.next > 3 * max_frames {
            // The sender started over.
            self.reset();
        }
        self.packets.entry(at).or_insert(packet);
        if !self.playing {
            self.packets.retain(|other, _| (other - at).abs() <= max_frames);
            if let Some((&first, _)) = self.packets.first_key_value() {
                self.next = first;
            }
            self.playing = self.packets.len() >= self.target_frames;
        }
    }

    /// Whether [`pop`](Self::pop) hands out packets, and `None` stands for a lost one.
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// The next packet in order, or `None` if it didn't arrive or while collecting.
    pub fn pop(&mut self) -> Option<Vec<u8>> {
        if !self.playing {
            return None;
        }
        if self.packets.len() > self.max_frames {
            // Too far behind: go on with the newest ones.
            if let Some(&start) = self.packets.keys().nth(self.packets.len() - self.target_frames) {
                self.packets = self.packets.split_off(&start);
                self.next = start;
            }
        }
        let packet = self.packets.remove(&self.next);
        self.next += 1;
        self.dry_pops = if self.packets.is_empty() { self.dry_pops + 1 } else { 0 };
        if self.dry_pops >= Self::DRY_RESET {
            self.reset();
        }
        packet
    }

    pub fn reset(&mut self) {
        self.playing = false;
        self.dry_pops = 0;
        self.packets.clear();
    }

    pub fn len(&self) -> usize {
        self.packets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packets.is_empty()
    }
}

/// Maximum number of header bytes read from disk when sniffing image dimensions.
const MAX_IMAGE_HEADER_BYTES: u64 = 64 * 1024;

/// Reads `(width, height)` from image header bytes without decoding pixels.
///
/// Supports PNG (`IHDR`), GIF (`GIF87a`/`GIF89a`), JPEG (`SOF0..SOF15`, skipping
/// `APPn`/`EXIF`/`COM` segments cleanly), and WebP (`VP8 `, `VP8L`, `VP8X`).
pub fn read_image_dimensions_from_bytes(data: &[u8]) -> Option<(u32, u32)> {
    // 1. PNG: 8-byte signature + 4-byte chunk length + "IHDR" + 4-byte width BE + 4-byte height BE.
    if data.len() >= 24
        && data[0..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
        && &data[12..16] == b"IHDR"
    {
        let w = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
        let h = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
        return (w > 0 && h > 0).then_some((w, h));
    }

    // 2. GIF: "GIF87a" or "GIF89a" + 2-byte width LE + 2-byte height LE.
    if data.len() >= 10 && (&data[0..6] == b"GIF87a" || &data[0..6] == b"GIF89a") {
        let w = u16::from_le_bytes([data[6], data[7]]) as u32;
        let h = u16::from_le_bytes([data[8], data[9]]) as u32;
        return (w > 0 && h > 0).then_some((w, h));
    }

    // 3. JPEG: SOI (0xFF 0xD8), then scan 0xFF markers until SOF0..SOF15.
    if data.len() >= 4 && data[0] == 0xFF && data[1] == 0xD8 {
        let mut i = 2usize;
        while i < data.len() {
            if data[i] != 0xFF {
                return None;
            }
            while i < data.len() && data[i] == 0xFF {
                i += 1;
            }
            if i >= data.len() {
                return None;
            }
            let marker = data[i];
            i += 1;

            // Standalone markers with no length field.
            match marker {
                0x00 | 0x01 | 0xD0..=0xD8 => continue,
                0xD9 | 0xDA => return None, // EOI or Start-Of-Scan before any SOF
                _ => {}
            }

            if i + 2 > data.len() {
                return None;
            }
            let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
            if seg_len < 2 {
                return None;
            }

            // SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15 (excluding DHT 0xC4, JPG 0xC8, DAC 0xCC).
            let is_sof = matches!(
                marker,
                0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
            );
            if is_sof {
                if seg_len < 7 || i + 7 > data.len() {
                    return None;
                }
                let h = u16::from_be_bytes([data[i + 3], data[i + 4]]) as u32;
                let w = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }

            // Skip segment payload cleanly (seg_len includes the 2-byte length field).
            i = i.checked_add(seg_len)?;
        }
        return None;
    }

    // 4. WebP: "RIFF" + 4-byte file size + "WEBP" followed by RIFF chunks (VP8 / VP8L / VP8X).
    if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        let mut pos = 12usize;
        while pos + 8 <= data.len() {
            let chunk_id = &data[pos..pos + 4];
            let chunk_size = u32::from_le_bytes([
                data[pos + 4],
                data[pos + 5],
                data[pos + 6],
                data[pos + 7],
            ]) as usize;
            let payload = &data[pos + 8..];

            match chunk_id {
                b"VP8 " => {
                    if payload.len() < 10 {
                        return None;
                    }
                    // Keyframe bit (bit 0 == 0) + VP8 start code 0x9D 0x01 0x2A.
                    if (payload[0] & 0x01) != 0
                        || payload[3] != 0x9D
                        || payload[4] != 0x01
                        || payload[5] != 0x2A
                    {
                        return None;
                    }
                    let w = (u16::from_le_bytes([payload[6], payload[7]]) & 0x3FFF) as u32;
                    let h = (u16::from_le_bytes([payload[8], payload[9]]) & 0x3FFF) as u32;
                    return (w > 0 && h > 0).then_some((w, h));
                }
                b"VP8L" => {
                    if payload.len() < 5 || payload[0] != 0x2F {
                        return None;
                    }
                    let bits = u32::from_le_bytes([
                        payload[1],
                        payload[2],
                        payload[3],
                        payload[4],
                    ]);
                    let w = (bits & 0x3FFF) + 1;
                    let h = ((bits >> 14) & 0x3FFF) + 1;
                    return Some((w, h));
                }
                b"VP8X" => {
                    if payload.len() < 10 {
                        return None;
                    }
                    let w = (payload[4] as u32
                        | ((payload[5] as u32) << 8)
                        | ((payload[6] as u32) << 16))
                        + 1;
                    let h = (payload[7] as u32
                        | ((payload[8] as u32) << 8)
                        | ((payload[9] as u32) << 16))
                        + 1;
                    return Some((w, h));
                }
                _ => {
                    // RIFF chunks are padded to an even byte boundary.
                    let padded = chunk_size.checked_add(chunk_size & 1)?;
                    pos = pos.checked_add(8)?.checked_add(padded)?;
                }
            }
        }
    }

    None
}

/// Reads `(width, height)` from an image file on disk by inspecting at most the first 64 KiB.
pub fn read_image_dimensions_from_file(path: &std::path::Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let cap = file
        .metadata()
        .ok()
        .map(|m| m.len().min(MAX_IMAGE_HEADER_BYTES) as usize)
        .unwrap_or(4096);
    let mut buf = Vec::with_capacity(cap);
    file.take(MAX_IMAGE_HEADER_BYTES).read_to_end(&mut buf).ok()?;
    read_image_dimensions_from_bytes(&buf)
}

/// Extracts and normalizes a Zalo group invite link from arbitrary pasted text or a URL.
///
/// Accepts full URLs (`https://zalo.me/g/<code>`, `http://zalo.me/g/<code>`,
/// `https://chat.zalo.me/g/<code>`), scheme-less links (`zalo.me/g/<code>`), links with query
/// parameters/fragments, or a link embedded in a sentence, and returns canonical
/// `https://zalo.me/g/<code>`.
pub fn extract_zalo_group_link(raw: &str) -> Option<String> {
    const MARKER: &str = "zalo.me/g/";
    let lower = raw.to_ascii_lowercase();
    let mut search_from = 0;
    while let Some(rel) = lower[search_from..].find(MARKER) {
        let start = search_from + rel;
        search_from = start + MARKER.len();

        // Guard against lookalike domains such as `evilzalo.me/g/...`: the character immediately
        // before `zalo.me/g/` must be start-of-string, `.`, `/`, whitespace, or punctuation.
        if start > 0 {
            let prev = lower.as_bytes()[start - 1];
            if prev.is_ascii_alphanumeric() || prev == b'-' {
                continue;
            }
        }

        let rest = &raw[start + MARKER.len()..];
        let slug: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if slug.len() >= 4 {
            return Some(format!("https://zalo.me/g/{slug}"));
        }
    }
    None
}

/// Maps raw `/api/groups/join-link` error text into a user-friendly message plus whether the
/// outcome represents a soft success (e.g. join request queued for admin approval, Zalo code 240).
pub fn format_join_group_link_error(err: &str) -> (String, bool) {
    let cleaned = err
        .trim()
        .strip_prefix("HTTP 502:")
        .or_else(|| err.trim().strip_prefix("HTTP 400:"))
        .or_else(|| err.trim().strip_prefix("HTTP 500:"))
        .unwrap_or(err.trim())
        .trim();
    let lower = cleaned.to_ascii_lowercase();

    if lower.contains("240")
        || lower.contains("approval")
        || lower.contains("pending")
        || lower.contains("duyệt")
        || lower.contains("duyet")
    {
        return (
            "Join request sent — waiting for group admin approval.".to_string(),
            true,
        );
    }
    if lower.contains("178")
        || lower.contains("already")
        || lower.contains("đã tham gia")
        || lower.contains("da tham gia")
    {
        return ("You're already a member of this group.".to_string(), false);
    }
    if lower.contains("invalid")
        || lower.contains("expired")
        || lower.contains("not found")
        || lower.contains("không tồn tại")
        || lower.contains("hết hạn")
    {
        return (
            "This invite link is invalid or has expired.".to_string(),
            false,
        );
    }
    if cleaned.is_empty() || lower.contains("unknown zalo error") {
        return (
            "Could not join group. The invite link may be invalid, expired, or require approval."
                .to_string(),
            false,
        );
    }
    (format!("Could not join group: {cleaned}"), false)
}

/// If `text` is a single standalone `http://` or `https://` URL (no surrounding words), returns
/// that URL so the client can send it via `/api/threads/{kind}/{id}/link` for a rich link preview.
pub fn extract_standalone_http_url(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.len() < 3 || (!host.contains('.') && !host.starts_with("localhost")) {
        return None;
    }
    Some(trimmed.to_string())
}

/// Finds all `http://` and `https://` URLs inside `text`, returning `(byte_start, byte_end, url)`
/// with trailing sentence punctuation stripped.
pub fn extract_http_urls(text: &str) -> Vec<(usize, usize, String)> {
    let lower = text.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lower.len() {
        let next_https = lower[i..].find("https://").map(|o| i + o);
        let next_http = lower[i..].find("http://").map(|o| i + o);
        let start = match (next_https, next_http) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => break,
        };
        let mut end = text[start..]
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\''))
            .map(|o| start + o)
            .unwrap_or(text.len());
        while end > start {
            let last = text[start..end].chars().next_back().unwrap_or(' ');
            let strip = matches!(last, '.' | ',' | ';' | ':' | '!' | '?')
                || (last == ')'
                    && text[start..end].matches(')').count()
                        > text[start..end].matches('(').count())
                || (last == ']'
                    && text[start..end].matches(']').count()
                        > text[start..end].matches('[').count());
            if strip {
                end -= last.len_utf8();
            } else {
                break;
            }
        }
        let candidate = &text[start..end];
        if extract_standalone_http_url(candidate).is_some() {
            out.push((start, end, candidate.to_string()));
        }
        i = end.max(start + 7);
    }
    out
}

/// The `@name` or `/shortcut` that is being typed at the end of `text`: where it starts, and what
/// follows the `marker`. In addresses, dates and links the marker doesn't start a word.
pub fn typed_token(text: &str, marker: char) -> Option<(usize, &str)> {
    let start = text.rfind(marker)?;
    let token = &text[start + marker.len_utf8()..];
    let starts_a_word = text[..start].chars().next_back().is_none_or(char::is_whitespace);
    (starts_a_word && !token.starts_with(char::is_whitespace) && !token.contains('\n')).then_some((start, token))
}

/// Fills in the placeholders of a text, such as `{name}`, with what `value` has for them. Those it
/// doesn't know stay as they are.
pub fn fill_placeholders(text: &str, value: impl Fn(&str) -> Option<String>) -> String {
    let mut filled = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        filled.push_str(&rest[..start]);
        rest = &rest[start..];
        let known = rest.find('}').and_then(|end| Some((end, value(&rest[1..end].to_lowercase())?)));
        match known {
            Some((end, value)) => {
                filled.push_str(&value);
                rest = &rest[end + 1..];
            }
            None => {
                filled.push('{');
                rest = &rest[1..];
            }
        }
    }
    filled + rest
}

/// Finds the mentions `(uid, name)` selected from the `@mention` picker that still appear as
/// `@<name>` in `text`: whom each is of, and where in `text` it is.
pub fn find_mentions<'a>(text: &str, picked: &'a [(String, String)]) -> Vec<(&'a str, Range<usize>)> {
    let mut found: Vec<(&str, Range<usize>)> = Vec::new();
    // The longest names first: "@An" is also the start of "@An Nguyễn".
    let mut picked: Vec<_> = picked.iter().collect();
    picked.sort_by_key(|(_, name)| std::cmp::Reverse(name.len()));
    for (uid, name) in picked {
        if uid.is_empty() || name.is_empty() {
            continue;
        }
        let needle = format!("@{name}");
        let mut search_from = 0;
        while let Some(rel) = text[search_from..].find(&needle) {
            let place = search_from + rel..search_from + rel + needle.len();
            search_from = place.end;
            let overlaps = found.iter().any(|(_, other)| place.start < other.end && place.end > other.start);
            if overlaps || text[place.end..].starts_with(char::is_alphanumeric) {
                continue;
            }
            found.push((uid, place));
            break;
        }
    }
    found.sort_by_key(|(_, place)| place.start);
    found
}

/// The mentions that [`find_mentions`] finds as Zalo sends them: `(uid, pos_utf16, len_utf16)`.
pub fn compute_utf16_mentions(text: &str, picked: &[(String, String)]) -> Vec<(String, usize, usize)> {
    let utf16_len = |text: &str| text.encode_utf16().count();
    find_mentions(text, picked)
        .into_iter()
        .map(|(uid, place)| (uid.to_string(), utf16_len(&text[..place.start]), utf16_len(&text[place])))
        .collect()
}

/// Converts a UTF-16 `(pos, len)` span (as sent by Zalo in `Mention`) into a valid UTF-8 byte
/// range `(start, end)` inside `text`.
pub fn utf16_span_to_utf8_range(
    text: &str,
    pos_utf16: usize,
    len_utf16: usize,
) -> Option<(usize, usize)> {
    if len_utf16 == 0 {
        return None;
    }
    let end_utf16 = pos_utf16.checked_add(len_utf16)?;
    let mut cur_utf16 = 0usize;
    let mut byte_start = None;
    let mut byte_end = None;
    for (byte_idx, ch) in text.char_indices() {
        if cur_utf16 == pos_utf16 {
            byte_start = Some(byte_idx);
        }
        cur_utf16 += ch.len_utf16();
        if cur_utf16 == end_utf16 {
            byte_end = Some(byte_idx + ch.len_utf8());
            break;
        }
        if cur_utf16 > end_utf16 {
            break;
        }
    }
    match (byte_start, byte_end) {
        (Some(s), Some(e)) if s < e => Some((s, e)),
        _ => None,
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
    fn a_call_is_heard_again_after_a_gap() {
        let mut jb = JitterBuffer::new(3, 25);
        let sound = |n: u16| n.to_be_bytes().to_vec();
        let heard = |jb: &mut JitterBuffer, arrived: std::ops::Range<u16>| {
            arrived
                .filter_map(|n| {
                    jb.push(n, sound(n));
                    jb.pop()
                })
                .count()
        };
        assert!(heard(&mut jb, 0..100) > 90);

        // The sender stops for two seconds and goes on counting where it was.
        for _ in 0..100 {
            jb.pop();
        }
        assert!(!jb.is_playing());
        assert!(heard(&mut jb, 100..200) > 90);

        // From here on everything takes 200 ms longer.
        for _ in 0..10 {
            jb.pop();
        }
        assert!(heard(&mut jb, 200..400) > 140);

        // A burst doesn't delay the sound for the rest of the call.
        for n in 400..440 {
            jb.push(n, sound(n));
        }
        assert_eq!(jb.pop(), Some(sound(437)));

        // Another stream.
        jb.push(9000, sound(9000));
        assert!(!jb.is_playing() && jb.pop().is_none());
        jb.push(9002, sound(9002));
        jb.push(9001, sound(9001));
        assert_eq!((jb.pop(), jb.pop(), jb.pop()), (Some(sound(9000)), Some(sound(9001)), Some(sound(9002))));
    }

    #[test]
    fn a_long_call_has_no_gap_where_the_numbers_start_over() {
        let mut jb = JitterBuffer::new(3, 25);
        let mut next = 0;
        for n in 0..70_000u32 {
            jb.push(n as u16, n.to_be_bytes().to_vec());
            if let Some(packet) = jb.pop() {
                assert_eq!(packet, u32::to_be_bytes(next));
                next += 1;
            }
        }
        assert_eq!(next, 70_000 - 2);
    }

    #[test]
    fn a_mention_is_not_taken_for_a_shorter_name() {
        let pick = |uid: &str, name: &str| (uid.to_string(), name.to_string());
        let picked = [pick("1", "An"), pick("2", "An Nguyễn")];
        assert_eq!(
            compute_utf16_mentions("@An Nguyễn hỏi @An", &picked),
            [("2".to_string(), 0, 10), ("1".to_string(), 15, 3)]
        );
        // The rest of a mention that was edited is no mention.
        assert_eq!(compute_utf16_mentions("@Anh ơi", &picked), []);
        // Someone picked once is mentioned once.
        assert_eq!(find_mentions("Đi @An, @An N", &picked), [("1", "Đi ".len().."Đi @An".len())]);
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
    fn a_notice_of_zalo_is_not_part_of_a_run() {
        let msg = |msg_type: &str| ChatMessage { from_id: "a".into(), msg_type: msg_type.into(), ..Default::default() };
        let flags = compute_bubble_grouping(&[msg("webchat"), msg("chat.call.feedback"), msg("webchat")]);
        assert!(flags.iter().all(|flag| flag.first_of_run && flag.last_of_run));
    }

    #[test]
    fn clocks_and_days_follow_the_local_timezone() {
        let vn = |_: i64| 7 * 3600;
        // 2023-11-14 22:13:20 UTC is already 05:13 on the 15th in Vietnam.
        let ts = 1_700_000_000_000i64;
        let hour = 3_600_000i64;
        assert_eq!(format_clock_at(ts, &vn), "05:13");
        assert_eq!(format_clock_at(ts, &|_| -5 * 3600), "17:13");

        // 10 hours later is another UTC day but the same local one.
        assert_eq!(format_day_divider_at(ts, ts + 10 * hour, &vn), "Today");
        assert_eq!(format_thread_time_at(ts, ts + 10 * hour, &vn), "05:13");
        // 6 hours earlier is the same UTC day but the local day before.
        assert_eq!(format_day_divider_at(ts - 6 * hour, ts, &vn), "Yesterday");
        assert_eq!(format_thread_time_at(ts, ts + 72 * hour, &vn), "15/11");
        assert_eq!(format_day_divider_at(ts, ts + 72 * hour, &vn), "15/11/2023");

        assert_eq!(format_when_at(ts + hour, ts, &vn), "06:13");
        assert_eq!(format_when_at(ts + 24 * hour, ts, &vn), "16/11 05:13");
    }

    #[test]
    fn day_dividers_split_at_local_midnight() {
        let vn = |_: i64| 7 * 3600;
        let msg = |ts| ChatMessage { from_id: "a".into(), ts, ..Default::default() };
        let divided = |midnight: i64| {
            let msgs = [msg(midnight - 60_000), msg(midnight + 60_000)];
            compute_bubble_grouping_at(&msgs, &vn)[1].show_day_divider
        };
        let utc_midnight = 1_700_006_400_000i64;
        assert!(!divided(utc_midnight)); // 07:00 in Vietnam
        assert!(divided(utc_midnight - 7 * 3_600_000)); // 00:00 in Vietnam
    }

    #[test]
    fn avatar_hash_is_deterministic() {
        let i1 = avatar_color_index("user:1001", 12);
        let i2 = avatar_color_index("user:1001", 12);
        assert_eq!(i1, i2);
        assert!(i1 < 12);
    }

    #[test]
    fn reads_png_dimensions_from_header() {
        let mut png = Vec::new();
        png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1920u32.to_be_bytes());
        png.extend_from_slice(&1080u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        assert_eq!(read_image_dimensions_from_bytes(&png), Some((1920, 1080)));
    }

    #[test]
    fn reads_gif_dimensions_from_header() {
        let mut gif87 = b"GIF87a".to_vec();
        gif87.extend_from_slice(&320u16.to_le_bytes());
        gif87.extend_from_slice(&240u16.to_le_bytes());
        assert_eq!(read_image_dimensions_from_bytes(&gif87), Some((320, 240)));

        let mut gif89 = b"GIF89a".to_vec();
        gif89.extend_from_slice(&640u16.to_le_bytes());
        gif89.extend_from_slice(&480u16.to_le_bytes());
        assert_eq!(read_image_dimensions_from_bytes(&gif89), Some((640, 480)));
    }

    #[test]
    fn reads_jpeg_dimensions_skipping_exif_and_com_segments() {
        let mut jpg = vec![0xFF, 0xD8]; // SOI
        // APP1 EXIF segment containing a decoy 0xFF 0xC0 sequence inside its payload.
        let mut exif_payload = b"Exif\0\0".to_vec();
        exif_payload.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x01, 0x00, 0x02]);
        let exif_len = (exif_payload.len() + 2) as u16;
        jpg.extend_from_slice(&[0xFF, 0xE1]);
        jpg.extend_from_slice(&exif_len.to_be_bytes());
        jpg.extend_from_slice(&exif_payload);

        // COM segment
        jpg.extend_from_slice(&[0xFF, 0xFE]);
        jpg.extend_from_slice(&6u16.to_be_bytes());
        jpg.extend_from_slice(b"note");

        // Actual SOF0 segment with extra 0xFF fill byte
        jpg.extend_from_slice(&[0xFF, 0xFF, 0xC0]);
        jpg.extend_from_slice(&11u16.to_be_bytes());
        jpg.push(8); // precision
        jpg.extend_from_slice(&720u16.to_be_bytes()); // height
        jpg.extend_from_slice(&1280u16.to_be_bytes()); // width
        jpg.extend_from_slice(&[1, 1, 0x11, 0]);

        assert_eq!(read_image_dimensions_from_bytes(&jpg), Some((1280, 720)));

        // Also test progressive SOF2
        let mut prog = vec![0xFF, 0xD8, 0xFF, 0xC2];
        prog.extend_from_slice(&11u16.to_be_bytes());
        prog.push(8);
        prog.extend_from_slice(&600u16.to_be_bytes());
        prog.extend_from_slice(&800u16.to_be_bytes());
        prog.extend_from_slice(&[1, 1, 0x11, 0]);
        assert_eq!(read_image_dimensions_from_bytes(&prog), Some((800, 600)));
    }

    #[test]
    fn reads_webp_vp8_vp8l_and_vp8x_dimensions() {
        // Lossy VP8
        let mut vp8 = b"RIFF".to_vec();
        vp8.extend_from_slice(&22u32.to_le_bytes());
        vp8.extend_from_slice(b"WEBP");
        vp8.extend_from_slice(b"VP8 ");
        vp8.extend_from_slice(&10u32.to_le_bytes());
        vp8.extend_from_slice(&[0x00, 0x00, 0x00]); // keyframe tag (bit 0 = 0)
        vp8.extend_from_slice(&[0x9D, 0x01, 0x2A]); // start code
        vp8.extend_from_slice(&1024u16.to_le_bytes());
        vp8.extend_from_slice(&768u16.to_le_bytes());
        assert_eq!(read_image_dimensions_from_bytes(&vp8), Some((1024, 768)));

        // Lossless VP8L
        let w_minus_1: u32 = 512 - 1;
        let h_minus_1: u32 = 384 - 1;
        let packed: u32 = (w_minus_1 & 0x3FFF) | ((h_minus_1 & 0x3FFF) << 14);
        let mut vp8l = b"RIFF".to_vec();
        vp8l.extend_from_slice(&17u32.to_le_bytes());
        vp8l.extend_from_slice(b"WEBP");
        vp8l.extend_from_slice(b"VP8L");
        vp8l.extend_from_slice(&5u32.to_le_bytes());
        vp8l.push(0x2F);
        vp8l.extend_from_slice(&packed.to_le_bytes());
        assert_eq!(read_image_dimensions_from_bytes(&vp8l), Some((512, 384)));

        // Extended VP8X
        let w24: u32 = 2560 - 1;
        let h24: u32 = 1440 - 1;
        let mut vp8x = b"RIFF".to_vec();
        vp8x.extend_from_slice(&22u32.to_le_bytes());
        vp8x.extend_from_slice(b"WEBP");
        vp8x.extend_from_slice(b"VP8X");
        vp8x.extend_from_slice(&10u32.to_le_bytes());
        vp8x.extend_from_slice(&[0x10, 0x00, 0x00, 0x00]); // flags + reserved
        vp8x.extend_from_slice(&[(w24 & 0xFF) as u8, ((w24 >> 8) & 0xFF) as u8, ((w24 >> 16) & 0xFF) as u8]);
        vp8x.extend_from_slice(&[(h24 & 0xFF) as u8, ((h24 >> 8) & 0xFF) as u8, ((h24 >> 16) & 0xFF) as u8]);
        assert_eq!(read_image_dimensions_from_bytes(&vp8x), Some((2560, 1440)));
    }

    #[test]
    fn rejects_invalid_or_non_image_data_and_reads_from_file() {
        assert_eq!(read_image_dimensions_from_bytes(b""), None);
        assert_eq!(read_image_dimensions_from_bytes(b"hello world"), None);
        assert_eq!(read_image_dimensions_from_bytes(&[0x89, b'P', b'N', b'G']), None);
        assert_eq!(read_image_dimensions_from_bytes(&[0xFF, 0xD8, 0xFF, 0xD9]), None);
        assert_eq!(read_image_dimensions_from_bytes(b"RIFF\x00\x00\x00\x00WAVE"), None);

        // Verify read_image_dimensions_from_file reads header from a large file (>64 KiB) cleanly.
        let path = std::env::temp_dir().join(format!(
            "zalo-img-dim-test-{}-{}.png",
            std::process::id(),
            now_ms()
        ));
        let mut png = Vec::with_capacity(80 * 1024);
        png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&400u32.to_be_bytes());
        png.extend_from_slice(&300u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        png.resize(80 * 1024, 0u8);
        std::fs::write(&path, &png).unwrap();

        assert_eq!(read_image_dimensions_from_file(&path), Some((400, 300)));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn extracts_and_normalizes_zalo_group_invite_links() {
        assert_eq!(
            extract_zalo_group_link("https://zalo.me/g/demo123").as_deref(),
            Some("https://zalo.me/g/demo123")
        );
        assert_eq!(
            extract_zalo_group_link("  zalo.me/g/AbCd_123-x?src=qr  ").as_deref(),
            Some("https://zalo.me/g/AbCd_123-x")
        );
        assert_eq!(
            extract_zalo_group_link("Join our team: http://chat.zalo.me/g/team99!").as_deref(),
            Some("https://zalo.me/g/team99")
        );
        assert_eq!(extract_zalo_group_link("https://evilzalo.me/g/demo123"), None);
        assert_eq!(extract_zalo_group_link("https://zalo.me/g/ab"), None);
        assert_eq!(extract_zalo_group_link("not a link at all"), None);
    }

    #[test]
    fn maps_join_group_link_errors_to_friendly_messages() {
        let (msg, soft_ok) = format_join_group_link_error("HTTP 502: Error 240 waiting approval");
        assert!(soft_ok);
        assert!(msg.contains("admin approval"));

        let (msg, soft_ok) = format_join_group_link_error("HTTP 502: code 178");
        assert!(!soft_ok);
        assert!(msg.contains("already a member"));

        let (msg, soft_ok) = format_join_group_link_error("HTTP 502: Unknown Zalo error");
        assert!(!soft_ok);
        assert!(msg.contains("invalid, expired"));
    }

    #[test]
    fn detects_standalone_and_inline_http_urls() {
        assert_eq!(
            extract_standalone_http_url("  https://example.com/docs?q=1  ").as_deref(),
            Some("https://example.com/docs?q=1")
        );
        assert_eq!(extract_standalone_http_url("check https://example.com"), None);
        assert_eq!(extract_standalone_http_url("https://localhost"), Some("https://localhost".into()));
        assert_eq!(extract_standalone_http_url("not a url"), None);

        let text = "See (https://example.com/a(b)) and http://foo.bar/baz.";
        let urls = extract_http_urls(text);
        assert_eq!(urls.len(), 2);
        assert_eq!(urls[0].2, "https://example.com/a(b)");
        assert_eq!(urls[1].2, "http://foo.bar/baz");
        assert_eq!(&text[urls[0].0..urls[0].1], "https://example.com/a(b)");
        assert_eq!(&text[urls[1].0..urls[1].1], "http://foo.bar/baz");
    }

    #[test]
    fn finds_the_name_or_shortcut_being_typed() {
        assert_eq!(typed_token("@", '@'), Some((0, "")));
        assert_eq!(typed_token("Chào @Đức A", '@'), Some((6, "Đức A")), "names have spaces");
        assert_eq!(typed_token("ok\n/dc", '/'), Some((3, "dc")));
        for text in ["", "hi", "an@example", "@ An", "@An\nhi"] {
            assert_eq!(typed_token(text, '@'), None, "{text}");
        }
        for text in ["1/2", "https://example.com/a", "/ dc"] {
            assert_eq!(typed_token(text, '/'), None, "{text}");
        }
    }

    #[test]
    fn placeholders_are_filled_in_and_other_braces_left_alone() {
        let fill = |text: &str| fill_placeholders(text, |name| (name == "name").then(|| "Lan {me}".to_string()));
        assert_eq!(fill("Chào {name}, {Name}!"), "Chào Lan {me}, Lan {me}!");
        for text in ["", "{", "}{", "{names}", "{ name }", "fn main() { 1 }", "{đ"] {
            assert_eq!(fill(text), text);
        }
        assert_eq!(fill("{ {name}"), "{ Lan {me}");
    }

    #[test]
    fn computes_and_maps_utf16_mentions_with_emoji_and_vietnamese() {
        // 🚀 takes 2 UTF-16 code units; "Đức" takes 3 UTF-16 code units.
        let text = "🚀 Chào @Đức Nguyễn nha!";
        let picked = vec![("u42".to_string(), "Đức Nguyễn".to_string())];
        let mentions = compute_utf16_mentions(text, &picked);
        assert_eq!(mentions.len(), 1);
        let (uid, pos, len) = &mentions[0];
        assert_eq!(uid, "u42");
        let (s, e) = utf16_span_to_utf8_range(text, *pos, *len).expect("valid utf8 range");
        assert_eq!(&text[s..e], "@Đức Nguyễn");
    }
}
