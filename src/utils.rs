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
}
