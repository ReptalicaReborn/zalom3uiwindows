//! Thread history export to plain text (`.txt`) or self-contained `.zip`
//! (transcript + JSON metadata + downloaded photo attachments).

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Write};
use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::backend::core_manager::{sanitize_filename, CoreManager};
use crate::backend::settings_store::atomic_write_bytes;
use crate::models::{shown_text, ChatMessage};

const PAGE_LIMIT: usize = 200;
const MAX_PAGES: usize = 100;
/// A picture bigger than this is left out of a `.zip`.
const MAX_PICTURE_BYTES: usize = 25 * 1024 * 1024;

/// Fetches all the messages that the core has of `(kind, id)`, each one once and the oldest first.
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
        let (status, body) = core_mgr.api("GET", &path, None).await?;
        if status != 200 {
            let msg = String::from_utf8_lossy(&body);
            return Err(format!("Failed to fetch messages for {kind}/{id} (HTTP {status}): {msg}"));
        }

        let val: Value = serde_json::from_slice(&body)
            .map_err(|e| format!("Invalid messages JSON from core: {e}"))?;
        let batch = val
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let more = batch.len() >= PAGE_LIMIT;
        let oldest = batch.iter().filter_map(|m| m.get("ts").and_then(Value::as_i64)).min();
        for m in batch {
            let msg_id = m
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("anon-{}", all.len()));
            if seen.insert(msg_id) {
                all.push(m);
            }
        }

        let Some(oldest) = oldest.filter(|_| more) else {
            break;
        };
        // More messages may be from the very moment of the oldest one here, and `before` excludes
        // that. If they fill a whole page, there is no way to get at the rest of them.
        let next = [oldest + 1, oldest].into_iter().find(|ts| before.is_none_or(|before| *ts < before));
        if next.is_none() {
            break;
        }
        before = next;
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

/// Who wrote a message.
fn sender_of(msg: &Value) -> &str {
    if ChatMessage::from_core(msg).notice().is_some() {
        return "Zalo";
    }
    if msg.get("isSelf").and_then(Value::as_bool).unwrap_or(false) {
        return "You";
    }
    let field = |name: &str| msg.get(name).and_then(Value::as_str).filter(|s| !s.is_empty());
    field("fromName").or(field("fromId")).unwrap_or("Unknown")
}

/// What a message says. `media_files` has the names of the exported files by message.
fn content_of(msg: &Value, media_files: &HashMap<String, String>) -> String {
    let message = ChatMessage::from_core(msg);
    if message.recalled {
        return "[Message recalled]".to_string();
    }
    if let Some(notice) = message.notice() {
        return notice;
    }
    let mut parts: Vec<String> = Vec::new();
    let text = shown_text(&message).unwrap_or_default();
    let text = text.trim();
    if !text.is_empty() {
        parts.push(text.to_string());
    }
    if let Some(att) = msg.get("attachment").filter(|att| !att.is_null()) {
        let field = |name: &str| att.get(name).and_then(Value::as_str).filter(|s| !s.is_empty());
        let kind = field("kind").unwrap_or("attachment");
        let file = msg.get("id").and_then(Value::as_str).and_then(|id| media_files.get(id));
        let title = field("title").filter(|title| title.trim() != text);
        parts.push(match file.map(String::as_str).or(title) {
            Some(name) => format!("[{kind}: {name}]"),
            None => format!("[{kind}]"),
        });
    }
    if parts.is_empty() {
        parts.push("[Empty message]".to_string());
    }
    parts.join(" ")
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
        let (time_str, sender) = (format_utc_timestamp(ts), sender_of(msg));
        out.push_str(&format!("[{time_str}] {sender}: {}\n", content_of(msg, media_files)));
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

/// Where the picture of an attachment can be downloaded, the best quality first.
fn picture_urls(att: &Value) -> impl Iterator<Item = &str> {
    ["href", "remoteHref", "thumb"]
        .into_iter()
        .filter_map(|field| att.get(field)?.as_str())
        .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
}

/// Downloads a picture as a file to keep, with the extension that goes with it.
async fn download_picture(client: &reqwest::Client, url: &str) -> Option<(Vec<u8>, String)> {
    let resp = client.get(url).send().await.ok()?.error_for_status().ok()?;
    let content_type = resp.headers().get(reqwest::header::CONTENT_TYPE);
    // What this app can't show may still be a picture.
    let subtype = content_type
        .and_then(|value| value.to_str().ok()?.trim().strip_prefix("image/"))
        .map(|rest| rest.chars().take_while(char::is_ascii_alphanumeric).collect::<String>())
        .filter(|subtype| !subtype.is_empty());
    let bytes = resp.bytes().await.ok()?;
    if bytes.len() > MAX_PICTURE_BYTES {
        return None;
    }
    let (file, extension) =
        tokio::task::spawn_blocking(move || crate::image_file::for_keeping(bytes.to_vec())).await.ok()?;
    let extension = extension.map(str::to_string).or(subtype)?;
    (!file.is_empty()).then_some((file, extension))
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
        let cls = if is_self { "msg self" } else { "msg" };
        html.push_str(&format!(
            "<div class=\"{cls}\"><div class=\"hdr\"><strong>{}</strong> · {}</div><div class=\"txt\">{}</div></div>",
            escape_html(sender_of(msg)),
            escape_html(&time_str),
            escape_html(&content_of(msg, &HashMap::new()))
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
            // No limit to how long it takes in all: a big photo may take a slow connection minutes.
            let client = reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .read_timeout(Duration::from_secs(10))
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
                for url in picture_urls(att) {
                    if let Some((file, ext)) = download_picture(&client, url).await {
                        idx += 1;
                        let msg_id = msg.get("id").and_then(Value::as_str).unwrap_or("msg").to_string();
                        let safe_id = sanitize_filename(&msg_id);
                        media_blobs.push((msg_id, format!("media/{idx:04}-{safe_id}.{ext}"), file));
                        break;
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
    use crate::backend::stand_in_core::StandInCore;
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

    #[test]
    fn the_web_page_tells_of_attachments_too() {
        let messages = [
            json!({ "id": "1", "ts": 1, "fromName": "Lan", "text": "", "attachment": { "kind": "file", "title": "a<b.pdf" } }),
            json!({ "id": "2", "ts": 2, "isSelf": true, "text": "Look", "attachment": { "kind": "photo", "title": null } }),
            json!({ "id": "3", "ts": 3, "fromId": "7", "text": "gone", "recalled": true }),
        ];
        let html = format_transcript_html("Lan", "user", "1", &messages);
        for text in [">[file: a&lt;b.pdf]<", ">Look [photo]<", ">[Message recalled]<", "<strong>7</strong>"] {
            assert!(html.contains(text), "{text} in {html}");
        }
        assert!(!html.contains("gone"));
    }

    #[test]
    fn a_transcript_names_an_attachment_once() {
        let photo = |id: &str, title: Value| {
            json!({ "id": id, "fromName": "Lan", "text": "[Photo]", "attachment": { "kind": "photo", "title": title } })
        };
        let messages = [
            json!({ "id": "1", "fromName": "Lan", "text": "[File] a.pdf", "attachment": { "kind": "file", "title": "a.pdf" } }),
            photo("2", Value::Null),
            photo("3", json!("At the lake")),
            json!({ "id": "4", "fromName": "Lan", "text": "", "msgType": "chat.call.feedback" }),
        ];
        let lines = |files: &HashMap<String, String>| {
            let transcript = format_transcript_txt("Lan", "user", "1", &messages, files);
            transcript.lines().filter_map(|line| Some(line.split_once("UTC] ")?.1.to_string())).collect::<Vec<_>>()
        };
        let mut files = HashMap::new();
        assert_eq!(
            lines(&files),
            ["Lan: [file: a.pdf]", "Lan: [photo]", "Lan: At the lake [photo]", "Zalo: Call audio issue?"]
        );
        files.insert("3".to_string(), "media/0001-3.jpg".to_string());
        assert_eq!(lines(&files)[2], "Lan: At the lake [photo: media/0001-3.jpg]");
    }

    #[test]
    fn a_picture_without_a_link_to_the_original_is_saved_from_its_preview() {
        let preview = json!({ "href": null, "thumb": "https://cdn.example/small.jpg" });
        let urls = |att: &Value| picture_urls(att).map(str::to_string).collect::<Vec<_>>();
        assert_eq!(urls(&preview), ["https://cdn.example/small.jpg"]);
        let uploading = json!({ "href": "C:\\photo.jpg", "thumb": "https://cdn.example/small.jpg" });
        assert_eq!(urls(&uploading), ["https://cdn.example/small.jpg"]);
        let both = json!({ "href": "https://cdn.example/big.jpg", "thumb": "https://cdn.example/small.jpg" });
        assert_eq!(urls(&both), ["https://cdn.example/big.jpg", "https://cdn.example/small.jpg"]);
        assert!(urls(&json!({ "href": "photo.jpg" })).is_empty());
    }

    #[tokio::test]
    async fn an_export_has_every_message_once() {
        let dir = temp_dir("zalo-export-all");
        let store = zalo_server::store::ChatStore::open(dir.join("zalo"));
        // Five at a time in the same millisecond, as in an album, and the pages end between them.
        const COUNT: i64 = 498;
        for n in 0..COUNT {
            let message = json!({ "id": format!("m{n:03}"), "threadId": "100", "threadKind": "user",
                                  "ts": 1_700_000_000_000 + n / 5, "text": "hi" });
            assert!(store.add_message(serde_json::from_value(message).unwrap()));
        }
        store.flush();
        let core_mgr = CoreManager::new(dir.clone(), Arc::new(SettingsStore::open(&dir)));
        core_mgr.start().unwrap();
        let messages = fetch_all_thread_messages(&core_mgr, "user", "100").await.unwrap();
        let mut ids: Vec<_> = messages.iter().map(|m| m["id"].as_str().unwrap().to_string()).collect();
        ids.sort();
        assert_eq!(ids, (0..COUNT).map(|n| format!("m{n:03}")).collect::<Vec<_>>());
        assert!(messages.is_sorted_by_key(|m| m["ts"].as_i64()));
        core_mgr.stop().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_chat_on_a_remote_server_can_be_exported() {
        let dir = temp_dir("zalo-export-remote");
        let server = StandInCore::start().await;
        let settings = SettingsStore::open(&dir);
        settings.save(server.settings()).unwrap();
        let core_mgr = CoreManager::new(dir.clone(), Arc::new(settings));
        // However many there are of the same moment, it comes to an end.
        let page: Vec<_> = (0..PAGE_LIMIT).map(|n| json!({ "id": n.to_string(), "ts": 5, "text": "hi" })).collect();
        server.reply("GET /api/threads/user/1/messages", 200, json!({ "messages": page }));
        let path = dir.join("chat.json");
        export_chat(&core_mgr, "user", "1", "Lan", "json", &path).await.unwrap();
        let exported: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(exported["messages"].as_array().unwrap().len(), PAGE_LIMIT);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn exported_photos_open_in_other_programs() {
        use crate::image_file::samples;

        let dir = temp_dir("zalo-export-photos");
        let server = StandInCore::start().await;
        let settings = SettingsStore::open(&dir);
        settings.save(server.settings()).unwrap();
        let core_mgr = CoreManager::new(dir.clone(), Arc::new(settings));
        let jpeg_xl = server.serve("jpeg-xl", 200, &samples::jpeg_as_jpeg_xl());
        let gone = server.serve("gone", 404, b"");
        let preview = server.serve("preview", 200, &samples::jpeg());
        let web_page = server.serve("web-page", 200, b"<html></html>");
        let photo = |id: &str, href: &str, thumb: &str| {
            json!({ "id": id, "ts": 1, "attachment": { "kind": "photo", "href": href, "thumb": thumb } })
        };
        let messages = [photo("a", &jpeg_xl, &gone), photo("b", &gone, &preview), photo("c", &web_page, &gone)];
        server.reply("GET /api/threads/user/1/messages", 200, json!({ "messages": messages }));
        let path = dir.join("chat.zip");
        export_chat(&core_mgr, "user", "1", "Lan", "zip", &path).await.unwrap();

        let mut archive = ZipArchive::new(Cursor::new(fs::read(&path).unwrap())).unwrap();
        for name in ["media/0001-a.jpg", "media/0002-b.jpg"] {
            let mut file = Vec::new();
            archive.by_name(name).unwrap().read_to_end(&mut file).unwrap();
            assert_eq!(file, samples::jpeg(), "{name}");
        }
        assert_eq!(archive.len(), 4);
        let _ = fs::remove_dir_all(&dir);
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
