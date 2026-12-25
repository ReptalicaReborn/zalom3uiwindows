//! Saves chat attachments to the user's Downloads folder under their real name and opens them.
//!
//! Zalo's CDN links end in a hash, so handing them to the browser saves a file with a meaningless
//! name and no extension that then has to be found and opened by hand.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use futures_util::StreamExt;
use image::ImageFormat;
use tokio::io::AsyncWriteExt;

use crate::backend::media_cache::{cache_key_for_url, validate_media_url};
use crate::backend::settings_store::{atomic_write_bytes_no_sync, rename_when_free};

/// Longest file name written, in UTF-8 bytes (most filesystems stop at 255; this leaves room for
/// a ` (n)` suffix).
const MAX_NAME_BYTES: usize = 180;
/// Used when an attachment has no usable name.
const FALLBACK_NAME: &str = "attachment";

/// File types that run code when opened. Someone else chose what is in the file, so these are
/// shown in their folder instead of being launched by one click in a chat.
const RUNNABLE_EXTENSIONS: &[&str] = &[
    // Windows
    "appinstaller", "application", "appref-ms", "appx", "appxbundle", "bat", "chm", "cmd", "com",
    "cpl", "diagcab", "dll", "exe", "gadget", "hta", "inf", "iso", "img", "jar", "js", "jse",
    "library-ms", "lnk", "msc", "msi", "msix", "msixbundle", "msp", "mst", "ocx", "pif", "ps1",
    "ps1xml", "psc1", "psd1", "psm1", "rdp", "reg", "scf", "scr", "sct", "search-ms",
    "settingcontent-ms", "shb", "shs", "sys", "theme", "themepack", "url", "vb", "vbe", "vbs",
    "vhd", "vhdx", "ws", "wsc", "wsf", "wsh", "xll",
    // Linux and cross-platform
    "appimage", "bash", "bin", "csh", "deb", "desktop", "elf", "fish", "flatpakref", "flatpakrepo",
    "ksh", "pl", "py", "pyc", "pyw", "pyz", "rb", "rpm", "run", "sh", "snap", "so", "tcl", "zsh",
];

/// Downloads attachments and remembers where each one went, so opening it again is instant.
pub struct Downloads {
    client: reqwest::Client,
    index_path: PathBuf,
    /// URL key -> saved file. Loaded from `index_path` on creation.
    index: Mutex<HashMap<String, PathBuf>>,
}

impl Downloads {
    pub fn new(root_dir: &Path) -> Self {
        // No overall timeout: a big file on a slow connection may take minutes. A stalled one
        // still fails through the read timeout.
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self::with_client(root_dir, client)
    }

    fn with_client(root_dir: &Path, client: reqwest::Client) -> Self {
        let index_path = root_dir.join("downloads.json");
        let index = fs::read(&index_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            client,
            index_path,
            index: Mutex::new(index),
        }
    }

    /// Saves the attachment at `url` to the Downloads folder, or finds the copy saved earlier.
    pub async fn fetch(&self, url: &str, name: &str, ext: Option<&str>) -> Result<PathBuf, String> {
        self.fetch_into(&downloads_dir(), url, name, ext).await
    }

    async fn fetch_into(
        &self,
        dir: &Path,
        url: &str,
        name: &str,
        ext: Option<&str>,
    ) -> Result<PathBuf, String> {
        let parsed = validate_media_url(url)?;
        let key = cache_key_for_url(parsed.as_str());
        if let Some(path) = self.saved_path(&key) {
            return Ok(path);
        }

        let resp = self
            .client
            .get(parsed.clone())
            .send()
            .await
            .map_err(|e| format!("Download failed: {}", e.without_url()))?;
        if !resp.status().is_success() {
            return Err(format!("Download failed: HTTP {}", resp.status().as_u16()));
        }
        let ext = ext
            .map(str::to_string)
            .or_else(|| url_extension(&parsed))
            .or_else(|| image_extension(&resp).map(str::to_string));
        let file_name = file_name_for(name, ext.as_deref());

        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
        let part = dir.join(format!(".zalo-{}-{}.part", std::process::id(), &key[..16]));
        let saved = match write_body(resp, &part).await {
            Ok(()) => move_to_free_name(&part, dir, &file_name)
                .map_err(|e| format!("Couldn't save {file_name}: {e}")),
            Err(err) => Err(err),
        };
        if saved.is_err() {
            let _ = tokio::fs::remove_file(&part).await;
        }
        let path = saved?;
        mark_from_internet(&path);
        self.remember(key, path.clone());
        Ok(path)
    }

    fn saved_path(&self, key: &str) -> Option<PathBuf> {
        let index = self.index.lock().unwrap_or_else(|e| e.into_inner());
        index.get(key).filter(|p| p.is_file()).cloned()
    }

    fn remember(&self, key: String, path: PathBuf) {
        let mut index = self.index.lock().unwrap_or_else(|e| e.into_inner());
        // Forget files that have since been moved or deleted, so the index can't grow forever.
        index.retain(|_, p| p.is_file());
        index.insert(key, path);
        if let Ok(bytes) = serde_json::to_vec(&*index) {
            if let Err(e) = atomic_write_bytes_no_sync(&self.index_path, &bytes) {
                tracing::warn!("Couldn't save the downloads index: {e}");
            }
        }
    }
}

/// Opens a saved attachment in its default app, or shows its folder if opening it would run code.
/// Returns the message to show the user.
pub fn open_saved(path: &Path) -> Result<String, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if is_runnable(path) {
        let dir = path.parent().unwrap_or(path);
        open::that_detached(dir).map_err(|e| format!("Couldn't open {}: {e}", dir.display()))?;
        return Ok(format!(
            "Saved {name} to {}. It can run code, so open it yourself if you trust it.",
            dir.display()
        ));
    }
    open::that_detached(path)
        .map_err(|e| format!("Saved to {}, but couldn't open it: {e}", path.display()))?;
    Ok(format!("Saved to {}", path.display()))
}

fn is_runnable(path: &Path) -> bool {
    match path.extension() {
        Some(ext) => {
            let ext = ext.to_string_lossy().to_ascii_lowercase();
            RUNNABLE_EXTENSIONS.contains(&ext.as_str())
        }
        // Without an extension Linux decides by content, which may be a script or program.
        None => true,
    }
}

fn downloads_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(std::env::temp_dir)
}

async fn write_body(resp: reqwest::Response, part: &Path) -> Result<(), String> {
    let write_err = |e: io::Error| format!("Couldn't write {}: {e}", part.display());
    let mut file = tokio::fs::File::create(part).await.map_err(write_err)?;
    let mut body = resp.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|e| format!("Download interrupted: {}", e.without_url()))?;
        file.write_all(&chunk).await.map_err(write_err)?;
    }
    file.flush().await.map_err(write_err)
}

/// Moves `part` to `dir/file_name`, or to `name (1).ext` and so on: never over an existing file.
fn move_to_free_name(part: &Path, dir: &Path, file_name: &str) -> io::Result<PathBuf> {
    let (stem, ext) = split_extension(file_name);
    for n in 0..10_000u32 {
        let dest = match (n, ext) {
            (0, _) => dir.join(file_name),
            (n, Some(ext)) => dir.join(format!("{stem} ({n}).{ext}")),
            (n, None) => dir.join(format!("{stem} ({n})")),
        };
        // `create_new` claims the name atomically; the rename then replaces our own empty file.
        match fs::File::options().write(true).create_new(true).open(&dest) {
            Ok(claimed) => {
                drop(claimed);
                if let Err(e) = rename_when_free(part, &dest) {
                    let _ = fs::remove_file(&dest);
                    return Err(e);
                }
                return Ok(dest);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many files with this name",
    ))
}

/// Tags the file as downloaded, as browsers do, so SmartScreen and Office's Protected View apply.
#[cfg(windows)]
fn mark_from_internet(path: &Path) {
    let mut stream = path.as_os_str().to_os_string();
    stream.push(":Zone.Identifier");
    // Fails harmlessly on filesystems without alternate data streams (FAT, some network drives).
    let _ = fs::write(PathBuf::from(stream), "[ZoneTransfer]\r\nZoneId=3\r\n");
}

#[cfg(not(windows))]
fn mark_from_internet(_path: &Path) {}

/// Splits off a plausible extension: 1-10 letters or digits with at least one letter, so
/// `notes v1.2` has none.
fn split_extension(name: &str) -> (&str, Option<&str>) {
    match name.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && ext.len() <= 10
                && ext.bytes().all(|b| b.is_ascii_alphanumeric())
                && ext.bytes().any(|b| b.is_ascii_alphabetic()) =>
        {
            (stem, Some(ext))
        }
        _ => (name, None),
    }
}

/// A safe file name from the sender's `name`, adding `ext` when the name has no extension.
fn file_name_for(name: &str, ext: Option<&str>) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            // Direction overrides can disguise `gpj.exe` as `exe.jpg`.
            '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    // Leading dots hide a file on Linux; Windows drops trailing dots and spaces.
    let cleaned = cleaned
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace());

    let (stem, own_ext) = split_extension(cleaned);
    let ext = own_ext.or_else(|| {
        let ext = ext?.trim().trim_start_matches('.');
        (!ext.is_empty() && ext.len() <= 10 && ext.bytes().all(|b| b.is_ascii_alphanumeric()))
            .then_some(ext)
    });

    let mut end = stem.len().min(MAX_NAME_BYTES);
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let mut stem = stem[..end].trim_end().to_string();
    if stem.is_empty() {
        stem = FALLBACK_NAME.to_string();
    }
    // `CON`, `NUL.txt`, `COM1`... are devices on Windows, whatever follows the first dot.
    let device = stem.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let numbered_device = device.len() == 4
        && (device.starts_with("COM") || device.starts_with("LPT"))
        && device.ends_with(|c: char| c.is_ascii_digit());
    if numbered_device || matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        stem.insert(0, '_');
    }
    match ext {
        Some(ext) => format!("{stem}.{ext}"),
        None => stem,
    }
}

/// The file name to suggest for a photo titled `title`, whose content goes with `extension`.
pub fn photo_name(title: &str, extension: Option<&str>) -> String {
    let title = title.trim();
    let stem = match split_extension(title) {
        (stem, Some(own)) if own.eq_ignore_ascii_case("jxl") || ImageFormat::from_extension(own).is_some() => stem,
        _ => title,
    };
    let stem = if stem.is_empty() { "Photo" } else { stem };
    match extension {
        Some(extension) => file_name_for(&format!("{stem}.{extension}"), None),
        None => file_name_for(title, None),
    }
}

fn url_extension(url: &url::Url) -> Option<String> {
    let last = url.path_segments()?.next_back()?;
    split_extension(last).1.map(str::to_string)
}

/// Extension for a picture whose link has none.
fn image_extension(resp: &reqwest::Response) -> Option<&'static str> {
    let content_type = resp.headers().get(reqwest::header::CONTENT_TYPE)?.to_str().ok()?;
    match content_type.split(';').next()?.trim() {
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::AsyncReadExt;

    fn temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid_like()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn uuid_like() -> String {
        hex::encode(rand::random::<[u8; 8]>())
    }

    /// Serves `body` with `status` for every request; returns its address and a request counter.
    async fn serve(status: &'static str, body: &'static [u8]) -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut req = Vec::new();
                let mut buf = [0u8; 1024];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                counter.fetch_add(1, Ordering::SeqCst);
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(body).await;
                let _ = sock.shutdown().await;
            }
        });
        (addr, hits)
    }

    fn downloads(root: &Path) -> Downloads {
        Downloads::with_client(root, reqwest::Client::builder().no_proxy().build().unwrap())
    }

    #[test]
    fn keeps_real_names_and_adds_a_missing_extension() {
        assert_eq!(file_name_for("Đề cương ôn tập.docx", Some("docx")), "Đề cương ôn tập.docx");
        assert_eq!(file_name_for("report", Some(".pdf")), "report.pdf");
        assert_eq!(file_name_for("notes v1.2", Some("txt")), "notes v1.2.txt");
        assert_eq!(file_name_for("photo.jpeg", Some("jpg")), "photo.jpeg");
        assert_eq!(file_name_for("", Some("zip")), "attachment.zip");
        assert_eq!(file_name_for("plain", None), "plain");
    }

    #[test]
    fn hostile_names_cannot_leave_the_folder_or_disguise_themselves() {
        assert_eq!(file_name_for("../../.bashrc", None), "_.._.bashrc");
        assert_eq!(file_name_for("C:\\Windows\\a.txt", None), "C__Windows_a.txt");
        assert_eq!(file_name_for("a\u{202E}gpj.exe", None), "a_gpj.exe");
        assert_eq!(file_name_for("nul.txt", None), "_nul.txt");
        assert_eq!(file_name_for("COM1", Some("pdf")), "_COM1.pdf");
        assert_eq!(file_name_for("a", Some("../x")), "a");
        let long = file_name_for(&"ệ".repeat(500), Some("pdf"));
        assert!(long.len() <= MAX_NAME_BYTES + 4 && long.ends_with("ệ.pdf"));
    }

    #[test]
    fn a_saved_photo_is_named_after_its_title_and_content() {
        for (title, extension, name) in [
            ("Photo", Some("jpg"), "Photo.jpg"),
            ("IMG_1.JXL", Some("jpg"), "IMG_1.jpg"),
            ("beach.png", Some("webp"), "beach.webp"),
            ("Đà Lạt 12.2024", Some("jpg"), "Đà Lạt 12.2024.jpg"),
            (" ", Some("png"), "Photo.png"),
            ("scan.heic", None, "scan.heic"),
        ] {
            assert_eq!(photo_name(title, extension), name);
        }
    }

    #[test]
    fn programs_and_scripts_are_not_launched() {
        for name in ["a.exe", "a.EXE", "a.pdf.lnk", "a.sh", "a.desktop", "no-extension"] {
            assert!(is_runnable(Path::new(name)), "{name}");
        }
        for name in ["a.pdf", "a.docx", "a.txt", "a.jpg", "a.zip"] {
            assert!(!is_runnable(Path::new(name)), "{name}");
        }
    }

    #[tokio::test]
    async fn saves_under_the_real_name_and_reuses_the_copy_after_a_restart() {
        let root = temp_dir("zalo-dl");
        let dir = root.join("Downloads");
        let (addr, hits) = serve("200 OK", b"hello").await;
        let url = format!("http://{addr}/0a1b2c3d4e5f");

        let path = downloads(&root).fetch_into(&dir, &url, "bài tập.pdf", None).await.unwrap();
        assert_eq!(path, dir.join("bài tập.pdf"));
        assert_eq!(fs::read(&path).unwrap(), b"hello");

        let reopened = downloads(&root);
        let again = reopened.fetch_into(&dir, &url, "bài tập.pdf", None).await.unwrap();
        assert_eq!(again, path);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Deleted by the user: downloaded again.
        fs::remove_file(&path).unwrap();
        reopened.fetch_into(&dir, &url, "bài tập.pdf", None).await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn never_overwrites_an_existing_file() {
        let root = temp_dir("zalo-dl-keep");
        fs::write(root.join("report.pdf"), b"mine").unwrap();
        let (addr, _) = serve("200 OK", b"theirs").await;
        let url = format!("http://{addr}/x");
        let path = downloads(&root).fetch_into(&root, &url, "report", Some("pdf")).await.unwrap();
        assert_eq!(path, root.join("report (1).pdf"));
        assert_eq!(fs::read(root.join("report.pdf")).unwrap(), b"mine");
        assert_eq!(fs::read(&path).unwrap(), b"theirs");
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn an_expired_link_leaves_nothing_behind() {
        let root = temp_dir("zalo-dl-gone");
        let (addr, _) = serve("404 Not Found", b"gone").await;
        let url = format!("http://{addr}/x");
        let err = downloads(&root).fetch_into(&root, &url, "a.pdf", None).await.unwrap_err();
        assert!(err.contains("404"), "{err}");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&root);
    }
}
