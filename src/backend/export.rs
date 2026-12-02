//! Thread history export to plain text (`.txt`) or self-contained `.zip`
//! (transcript + JSON metadata + downloaded photo attachments).

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Write};
use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};
use zalo_server::embedded::Body;

use crate::backend::core_manager::{sanitize_filename, CoreManager};
use crate::backend::settings_store::atomic_write_bytes;

const PAGE_LIMIT: usize = 200;
const MAX_PAGES: usize = 100;

/// Fetches all available messages for `(kind, id)` via `EmbeddedCore::request`,
/// deduplicated and sorted chronologically ascending.
pub async fn fetch_all_thread_messages(
    core_mgr: &CoreManager,
    kind: &str,
    id: &str,
) -> Result<Vec<Value>, String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut all: Vec<Value> = Vec::new();
    let mut before: Option<i64> = None;

    for _ in 0..MAX_PAGES {
        let path = match before {
            Some(ts) => format!("/api/threads/{kind}/{id}/messages?limit={PAGE_LIMIT}&before={ts}"),
            None => format!("/api/threads/{kind}/{id}/messages?limit={PAGE_LIMIT}"),
        };
        let res = core_mgr.request("GET", &path, None, Body::new()).await?;
        if res.status != 200 {
            let msg = String::from_utf8_lossy(&res.body);
            return Err(format!(
                "Failed to fetch messages for {kind}/{id} (HTTP {}): {msg}",
                res.status
            ));
        }

        let val: Value = serde_json::from_slice(&res.body)
            .map_err(|e| format!("Invalid messages JSON from core: {e}"))?;
        let batch = val
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if batch.is_empty() {
            break;
        }

        let mut added = 0usize;
        let mut oldest_ts: Option<i64> = None;
        for m in batch {
            if let Some(ts) = m.get("ts").and_then(Value::as_i64) {
                oldest_ts = Some(match oldest_ts {
                    Some(cur) => cur.min(ts),
                    None => ts,
                });
            }
            let msg_id = m
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("anon-{}", all.len()));
            if seen.insert(msg_id) {
                all.push(m);
                added += 1;
            }
        }

        if added == 0 {
            break;
        }
        match oldest_ts {
            Some(ts) if before != Some(ts) => before = Some(ts),
            _ => break,
        }
        if added < PAGE_LIMIT {
            break;
        }
    }

    all.sort_by_key(|m| m.get("ts").and_then(Value::as_i64).unwrap_or(0));
    Ok(all)
}

/// Formats an epoch millisecond timestamp as UTC `YYYY-MM-DD HH:MM:SS` without external date crates.
pub fn format_utc_timestamp(ts_ms: i64) -> String {
    let secs = ts_ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sec_of_day = secs.rem_euclid(86_400);
    let hour = sec_of_day / 3600;
    let minute = (sec_of_day % 3600) / 60;
    let second = sec_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm (Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02}:{second:02} UTC")
}

/// Renders a clean human-readable UTF-8 transcript for a list of messages.
pub fn format_transcript_txt(
    thread_name: &str,
    kind: &str,
    id: &str,
    messages: &[Value],
    media_files: &HashMap<String, String>,
) -> String {
    let mut out = String::new();
    out.push_str(&format!("Zalỏ Chat Export — {thread_name}\n"));
    out.push_str(&format!("Thread: {kind}/{id} · {} messages\n", messages.len()));
    out.push_str(&"=".repeat(64));
    out.push('\n');

    for msg in messages {
        let ts = msg.get("ts").and_then(Value::as_i64).unwrap_or(0);
        let time_str = format_utc_timestamp(ts);
        let is_self = msg.get("isSelf").and_then(Value::as_bool).unwrap_or(false);
        let sender = if is_self {
            "You"
        } else {
            msg.get("fromName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| msg.get("fromId").and_then(Value::as_str))
                .unwrap_or("Unknown")
        };

        let recalled = msg
            .get("recalled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let text = msg.get("text").and_then(Value::as_str).unwrap_or("").trim();

        let mut parts: Vec<String> = Vec::new();
        if recalled {
            parts.push("[Message recalled]".to_string());
        } else {
            if !text.is_empty() {
                parts.push(text.to_string());
            }
            if let Some(att) = msg.get("attachment") {
                if !att.is_null() {
                    let att_kind = att.get("kind").and_then(Value::as_str).unwrap_or("attachment");
                    let title = att
                        .get("title")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty());
                    let msg_id = msg.get("id").and_then(Value::as_str).unwrap_or("");
                    if let Some(local_path) = media_files.get(msg_id) {
                        parts.push(format!("[{att_kind}: {local_path}]"));
                    } else if let Some(t) = title {
                        parts.push(format!("[{att_kind}: {t}]"));
                    } else {
                        parts.push(format!("[{att_kind}]"));
                    }
                }
            }
        }
        if parts.is_empty() {
            parts.push("[Empty message]".to_string());
        }

        out.push_str(&format!("[{time_str}] {sender}: {}\n", parts.join(" ")));
    }

    out
}

/// Builds a `.zip` archive containing `transcript.txt`, `messages.json`, and `media/*` files.
pub fn build_export_zip(
    thread_name: &str,
    kind: &str,
    id: &str,
    messages: &[Value],
    media_blobs: &[(String, String, Vec<u8>)], // (msg_id, zip_rel_path, bytes)
) -> Result<Vec<u8>, String> {
    let media_map: HashMap<String, String> = media_blobs
        .iter()
        .map(|(msg_id, rel, _)| (msg_id.clone(), rel.clone()))
        .collect();
    let transcript = format_transcript_txt(thread_name, kind, id, messages, &media_map);
    let json_bytes = serde_json::to_vec_pretty(messages)
        .map_err(|e| format!("Failed to serialize messages.json: {e}"))?;

    let mut cursor = Cursor::new(Vec::<u8>::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        zip.start_file("transcript.txt", options)
            .map_err(|e| format!("Failed to add transcript.txt: {e}"))?;
        zip.write_all(transcript.as_bytes())
            .map_err(|e| format!("Failed to write transcript.txt: {e}"))?;

        zip.start_file("messages.json", options)
            .map_err(|e| format!("Failed to add messages.json: {e}"))?;
        zip.write_all(&json_bytes)
            .map_err(|e| format!("Failed to write messages.json: {e}"))?;

        for (_, rel_path, bytes) in media_blobs {
            zip.start_file(rel_path, options)
                .map_err(|e| format!("Failed to add {rel_path}: {e}"))?;
            zip.write_all(bytes)
                .map_err(|e| format!("Failed to write {rel_path}: {e}"))?;
        }

        zip.finish()
            .map_err(|e| format!("Failed to finalize export ZIP: {e}"))?;
    }

    Ok(cursor.into_inner())
}

fn extension_for_content_type(ct: &str) -> &'static str {
    let lower = ct.to_ascii_lowercase();
    if lower.contains("png") {
        "png"
    } else if lower.contains("webp") {
        "webp"
    } else if lower.contains("gif") {
        "gif"
    } else {
        "jpg"
    }
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Renders a self-contained HTML transcript for a conversation.
pub fn format_transcript_html(
    thread_name: &str,
    kind: &str,
    id: &str,
    messages: &[Value],
) -> String {
    let mut html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Zalỏ Export — {}</title>\
         <style>body{{font-family:system-ui,-apple-system,Segoe UI,sans-serif;max-width:820px;margin:24px auto;padding:0 16px;background:#fafbfe;color:#111318;}}\
         .meta{{color:#5b6270;margin-bottom:20px;}}.msg{{padding:10px 14px;border-radius:14px;margin:8px 0;background:#eef2fb;}}\
         .msg.self{{background:#dbe6ff;}}.hdr{{font-size:12px;color:#5b6270;margin-bottom:4px;}}.txt{{white-space:pre-wrap;}}</style></head><body>\
         <h1>{}</h1><p class=\"meta\">Thread: {}/{} · {} messages</p>",
        escape_html(thread_name),
        escape_html(thread_name),
        escape_html(kind),
        escape_html(id),
        messages.len()
    );
    for msg in messages {
        let ts = msg.get("ts").and_then(Value::as_i64).unwrap_or(0);
        let time_str = format_utc_timestamp(ts);
        let is_self = msg.get("isSelf").and_then(Value::as_bool).unwrap_or(false);
        let sender = if is_self {
            "You"
        } else {
            msg.get("fromName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| msg.get("fromId").and_then(Value::as_str))
                .unwrap_or("Unknown")
        };
        let recalled = msg
            .get("recalled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let body = if recalled {
            "[Message recalled]".to_string()
        } else {
            msg.get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let cls = if is_self { "msg self" } else { "msg" };
        html.push_str(&format!(
            "<div class=\"{cls}\"><div class=\"hdr\"><strong>{}</strong> · {}</div><div class=\"txt\">{}</div></div>",
            escape_html(sender),
            escape_html(&time_str),
            escape_html(&body)
        ));
    }
    html.push_str("</body></html>");
    html
}

/// Exports a conversation to `.txt`, `.html`, `.json`, or `.zip` (with downloaded photo attachments).
pub async fn export_chat(
    core_mgr: &CoreManager,
    kind: &str,
    id: &str,
    thread_name: &str,
    format: &str,
    dest_path: &Path,
) -> Result<String, String> {
    let messages = fetch_all_thread_messages(core_mgr, kind, id).await?;
    let fmt = format.trim().to_ascii_lowercase();

    match fmt.as_str() {
        "txt" | "text" => {
            let txt = format_transcript_txt(thread_name, kind, id, &messages, &HashMap::new());
            atomic_write_bytes(dest_path, txt.as_bytes())?;
            Ok(dest_path.to_string_lossy().to_string())
        }
        "html" => {
            let html = format_transcript_html(thread_name, kind, id, &messages);
            atomic_write_bytes(dest_path, html.as_bytes())?;
            Ok(dest_path.to_string_lossy().to_string())
        }
        "json" => {
            let json_bytes = serde_json::to_vec_pretty(&serde_json::json!({
                "threadName": thread_name,
                "kind": kind,
                "id": id,
                "messages": messages,
            }))
            .map_err(|e| format!("Failed to serialize JSON export: {e}"))?;
            atomic_write_bytes(dest_path, &json_bytes)?;
            Ok(dest_path.to_string_lossy().to_string())
        }
        "zip" => {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .map_err(|e| format!("Failed to create HTTP client for media export: {e}"))?;

            let mut media_blobs: Vec<(String, String, Vec<u8>)> = Vec::new();
            let mut idx = 0usize;

            for msg in &messages {
                let Some(att) = msg.get("attachment") else {
                    continue;
                };
                let att_kind = att.get("kind").and_then(Value::as_str).unwrap_or("");
                if !matches!(att_kind, "photo" | "image" | "gif") {
                    continue;
                }
                let url = att
                    .get("href")
                    .or_else(|| att.get("remoteHref"))
                    .or_else(|| att.get("thumb"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !(url.starts_with("https://") || url.starts_with("http://")) {
                    continue;
                }
                if let Ok(resp) = client.get(url).send().await {
                    if resp.status().is_success() {
                        let ct = resp
                            .headers()
                            .get(reqwest::header::CONTENT_TYPE)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("image/jpeg")
                            .to_string();
                        if let Ok(bytes) = resp.bytes().await {
                            if !bytes.is_empty() && bytes.len() <= 20 * 1024 * 1024 {
                                idx += 1;
                                let msg_id = msg
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("msg")
                                    .to_string();
                                let ext = extension_for_content_type(&ct);
                                let safe_id = sanitize_filename(&msg_id);
                                let rel = format!("media/{idx:04}-{safe_id}.{ext}");
                                media_blobs.push((msg_id, rel, bytes.to_vec()));
                            }
                        }
                    }
                }
            }

            let zip_bytes = build_export_zip(thread_name, kind, id, &messages, &media_blobs)?;
            atomic_write_bytes(dest_path, &zip_bytes)?;
            Ok(dest_path.to_string_lossy().to_string())
        }
        other => Err(format!(
            "Unsupported export format '{other}'; expected 'txt', 'html', 'json', or 'zip'"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::settings_store::SettingsStore;
    use serde_json::json;
    use std::fs;
    use std::io::Read;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};
    use zip::ZipArchive;

    fn temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn formats_transcript_and_builds_zip_with_media() {
        let messages = vec![
            json!({
                "id": "m1",
                "ts": 1_700_000_000_000i64,
                "fromName": "Alice",
                "isSelf": false,
                "text": "Hello from Zalỏ!"
            }),
            json!({
                "id": "m2",
                "ts": 1_700_000_060_000i64,
                "isSelf": true,
                "text": "Check this photo",
                "attachment": { "kind": "photo" }
            }),
        ];

        let media = vec![(
            "m2".to_string(),
            "media/0001-m2.jpg".to_string(),
            vec![0xFF, 0xD8, 0xFF, 0xD9],
        )];
        let zip_bytes = build_export_zip("Alice", "user", "100", &messages, &media).unwrap();

        let mut archive = ZipArchive::new(Cursor::new(zip_bytes)).unwrap();
        assert_eq!(archive.len(), 3);

        let mut transcript = String::new();
        archive
            .by_name("transcript.txt")
            .unwrap()
            .read_to_string(&mut transcript)
            .unwrap();
        assert!(transcript.contains("Zalỏ Chat Export — Alice"));
        assert!(transcript.contains("2023-11-14 22:13:20 UTC"));
        assert!(transcript.contains("Alice: Hello from Zalỏ!"));
        assert!(transcript.contains("You: Check this photo [photo: media/0001-m2.jpg]"));

        let mut photo_bytes = Vec::new();
        archive
            .by_name("media/0001-m2.jpg")
            .unwrap()
            .read_to_end(&mut photo_bytes)
            .unwrap();
        assert_eq!(photo_bytes, vec![0xFF, 0xD8, 0xFF, 0xD9]);
    }

    #[tokio::test]
    async fn export_chat_end_to_end_against_embedded_core() {
        let dir = temp_dir("zalo-export-e2e");
        let settings = Arc::new(SettingsStore::open(&dir));
        let core_mgr = CoreManager::new(dir.clone(), settings);
        core_mgr.start().unwrap();

        let txt_path = dir.join("chat.txt");
        export_chat(&core_mgr, "user", "100", "Alice", "txt", &txt_path)
            .await
            .unwrap();
        let txt = fs::read_to_string(&txt_path).unwrap();
        assert!(txt.contains("Zalỏ Chat Export — Alice"));

        let html_path = dir.join("chat.html");
        export_chat(&core_mgr, "user", "100", "Alice <Team>", "html", &html_path)
            .await
            .unwrap();
        let html = fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("Alice &lt;Team&gt;"));

        let json_path = dir.join("chat.json");
        export_chat(&core_mgr, "user", "100", "Alice", "json", &json_path)
            .await
            .unwrap();
        let exported_json: Value =
            serde_json::from_str(&fs::read_to_string(&json_path).unwrap()).unwrap();
        assert_eq!(exported_json["threadName"], "Alice");
        assert!(exported_json["messages"].is_array());

        let zip_path = dir.join("chat.zip");
        export_chat(&core_mgr, "user", "100", "Alice", "zip", &zip_path)
            .await
            .unwrap();
        assert!(zip_path.is_file());

        core_mgr.stop().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
