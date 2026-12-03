//! Pure-Rust Zero-WebView2 Desktop Backend for Zalỏ for Windows.
//!
//! Coordinates the in-process `EmbeddedCore`, atomic settings store, built-in
//! Android Relay Server, background event & notification pump, scheduled messages
//! & reminders, native voice/video call engine, bounded media cache, and OS tray.

pub mod backup;
pub mod call_media;
pub mod core_manager;
pub mod daemon;
pub mod daemon_ipc;
pub mod events;
pub mod export;
pub mod media_cache;
pub mod relay;
pub mod scheduler;
pub mod settings_store;
pub mod tray;
pub mod updater;
pub mod voice_player;
pub mod windows_hello;

use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use zalo_server::embedded::Body;

use crate::models::{DesktopSettings, ServerSettings};

/// Fallback Tokio runtime used only if `DesktopBackend::new()` is invoked outside an active runtime.
fn fallback_runtime_handle() -> tokio::runtime::Handle {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(8)
            .thread_keep_alive(Duration::from_secs(15))
            .enable_all()
            .thread_name("zalo-backend-rt")
            .build()
            .expect("failed to build fallback Tokio runtime")
    })
    .handle()
    .clone()
}

/// Events broadcast from the Rust backend to the native Iced UI.
#[derive(Debug, Clone)]
pub enum BackendEvent {
    ZaloRaw(String),
    RelayStatusChanged(relay::RelayStatusDto),
    IncomingCallWake {
        call_id: String,
        caller_name: String,
        video: bool,
    },
    CallVideoFrame {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    TrayAction(tray::TrayCommand),
    Toast(String),
}

/// On-disk storage usage grouped into Messages, Media Cache, Logs, and Other.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageBreakdown {
    pub messages_bytes: u64,
    pub media_cache_bytes: u64,
    pub media_cache_files: usize,
    pub logs_bytes: u64,
    pub other_bytes: u64,
}

impl StorageBreakdown {
    pub fn total_bytes(&self) -> u64 {
        self.messages_bytes + self.media_cache_bytes + self.logs_bytes + self.other_bytes
    }
}

/// Primary backend facade shared across the native desktop UI.
#[derive(Clone)]
pub struct DesktopBackend {
    pub core: Arc<core_manager::CoreManager>,
    pub settings: Arc<settings_store::SettingsStore>,
    pub relay: Arc<relay::RelayManager>,
    pub scheduler: Arc<scheduler::SchedulerStore>,
    pub presence: Arc<events::PresenceState>,
    pub call_media: Arc<call_media::NativeCallEngine>,
    pub voice_player: Arc<voice_player::VoicePlayer>,
    pub media_cache: Arc<media_cache::MediaCache>,
    http_client: reqwest::Client,
    event_tx: broadcast::Sender<BackendEvent>,
}

impl Default for DesktopBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopBackend {
    /// Initializes all backend directories, stores, managers, and resident background services.
    pub fn new() -> Self {
        let root_dir = settings_store::resolve_app_root_dir();
        Self::with_root_dir(root_dir)
    }

    /// Returns a cloned handle to the shared HTTP client.
    pub fn http_client(&self) -> reqwest::Client {
        self.http_client.clone()
    }

    /// Initializes the backend rooted at a specific directory (useful for portable mode and tests).
    pub fn with_root_dir(root_dir: std::path::PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root_dir);
        let recordings_dir = root_dir.join("recordings");
        let cache_dir = root_dir.join("media_cache");

        let settings = Arc::new(settings_store::SettingsStore::open(&root_dir));
        let core = Arc::new(core_manager::CoreManager::new(
            root_dir.clone(),
            Arc::clone(&settings),
        ));
        let relay = Arc::new(relay::RelayManager::new(
            Arc::clone(&core),
            Arc::clone(&settings),
        ));
        let scheduler = Arc::new(scheduler::SchedulerStore::open(&root_dir));
        let presence = Arc::new(events::PresenceState::new());
        let call_media = Arc::new(call_media::NativeCallEngine::new(recordings_dir));
        let voice_player = Arc::new(voice_player::VoicePlayer::new());
        let media_cache = Arc::new(media_cache::MediaCache::new(cache_dir));

        let http_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let (event_tx, _) = broadcast::channel(512);

        let backend = Self {
            core,
            settings,
            relay,
            scheduler,
            presence,
            call_media,
            voice_player,
            media_cache,
            http_client,
            event_tx,
        };

        let rt_handle =
            tokio::runtime::Handle::try_current().unwrap_or_else(|_| fallback_runtime_handle());
        let _enter = rt_handle.enter();

        let desktop_settings = backend.load_desktop_settings();
        if desktop_settings.server.on_device {
            if let Err(err) = backend.core.start() {
                tracing::error!("Failed to auto-start EmbeddedCore: {err}");
            }
        }

        // Auto-start built-in Android Relay if previously enabled.
        let relay_clone = Arc::clone(&backend.relay);
        let event_tx_relay = backend.event_tx.clone();
        tokio::spawn(async move {
            relay_clone.maybe_autostart().await;
            if let Ok(status) = relay_clone.get_status() {
                if status.running {
                    let _ = event_tx_relay.send(BackendEvent::RelayStatusChanged(status));
                }
            }
        });

        // Resident event loop + 5-second scheduler loop.
        events::spawn_event_loop(
            Arc::clone(&backend.core),
            Arc::clone(&backend.presence),
            backend.event_tx.clone(),
        );
        scheduler::spawn_scheduler_loop(
            Arc::clone(&backend.core),
            Arc::clone(&backend.scheduler),
            backend.event_tx.clone(),
        );

        backend
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<BackendEvent> {
        self.event_tx.subscribe()
    }

    pub fn emit_event(&self, ev: BackendEvent) {
        let _ = self.event_tx.send(ev);
    }

    /// Loads strongly-typed `DesktopSettings` from `settings.json` (falling back to defaults).
    pub fn load_desktop_settings(&self) -> DesktopSettings {
        let raw = self.settings.load();
        serde_json::from_value::<DesktopSettings>(raw).unwrap_or_default()
    }

    /// Saves strongly-typed `DesktopSettings` atomically while preserving `relayConfig` & `serverSettings`.
    pub fn save_desktop_settings(&self, s: &DesktopSettings) -> Result<(), String> {
        let val = serde_json::to_value(s)
            .map_err(|e| format!("Failed to serialize desktop settings: {e}"))?;
        self.settings.save(val)
    }

    /// Enables or disables launch-at-login (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` on Windows).
    pub fn set_autostart(&self, enabled: bool, start_minimized: bool) -> Result<(), String> {
        apply_windows_autostart(enabled, start_minimized)
    }

    /// Reads the OS accent color (`#RRGGBB`) on Windows DWM, or `None` elsewhere.
    pub fn system_accent_hex(&self) -> Option<String> {
        core_manager::CoreManager::get_system_accent()
    }

    fn remote_url(server: &ServerSettings, path_and_query: &str) -> Result<String, String> {
        let base = server.server_url.trim().trim_end_matches('/');
        if base.is_empty() {
            return Err("Remote server URL is not configured".to_string());
        }
        let path = if path_and_query.starts_with('/') {
            path_and_query.to_string()
        } else {
            format!("/{path_and_query}")
        };
        Ok(format!("{base}{path}"))
    }

    fn extract_error_message(status: u16, bytes: &[u8]) -> String {
        if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
            if let Some(err) = v
                .get("error")
                .or_else(|| v.get("message"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return format!("HTTP {status}: {err}");
            }
        }
        let text = String::from_utf8_lossy(bytes).trim().to_string();
        if text.is_empty() {
            format!("HTTP {status}")
        } else {
            format!("HTTP {status}: {text}")
        }
    }

    async fn dispatch_raw(
        &self,
        server: &ServerSettings,
        method: &str,
        path_and_query: &str,
        body: Option<Value>,
    ) -> Result<(u16, Vec<u8>), String> {
        if server.on_device {
            if self.core.current().is_none() {
                self.core.start()?;
            }
            let (ct, req_body) = match body {
                Some(v) => (Some("application/json"), Body::from(v.to_string().into_bytes())),
                None => (None, Body::new()),
            };
            let res = self
                .core
                .request(method, path_and_query, ct, req_body)
                .await?;
            Ok((res.status, res.body.to_vec()))
        } else {
            let url = Self::remote_url(server, path_and_query)?;
            let http_method = reqwest::Method::from_bytes(method.as_bytes())
                .map_err(|e| format!("Invalid HTTP method '{method}': {e}"))?;
            let mut req = self.http_client.request(http_method, &url);
            let token = server.token.trim();
            if !token.is_empty() {
                req = req.header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"));
            }
            if let Some(v) = body {
                req = req.json(&v);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| format!("Request to {url} failed: {e}"))?;
            let status = resp.status().as_u16();
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| format!("Failed to read response from {url}: {e}"))?;
            Ok((status, bytes.to_vec()))
        }
    }

    /// Sends an API request (in-process `EmbeddedCore` or remote server) and deserializes JSON.
    pub async fn request_json<T: DeserializeOwned>(
        &self,
        server: &ServerSettings,
        method: &str,
        path_and_query: &str,
        body: Option<Value>,
    ) -> Result<T, String> {
        let (status, bytes) = self
            .dispatch_raw(server, method, path_and_query, body)
            .await?;
        if !(200..300).contains(&status) {
            return Err(Self::extract_error_message(status, &bytes));
        }
        serde_json::from_slice(&bytes)
            .map_err(|e| format!("Failed to decode JSON from {path_and_query}: {e}"))
    }

    /// Sends an API request expecting an empty / status-only 2xx response.
    pub async fn request_empty(
        &self,
        server: &ServerSettings,
        method: &str,
        path_and_query: &str,
        body: Option<Value>,
    ) -> Result<(), String> {
        let (status, bytes) = self
            .dispatch_raw(server, method, path_and_query, body)
            .await?;
        if !(200..300).contains(&status) {
            return Err(Self::extract_error_message(status, &bytes));
        }
        Ok(())
    }

    /// Sends an API request and returns the UTF-8 response text.
    pub async fn request_text(
        &self,
        server: &ServerSettings,
        method: &str,
        path_and_query: &str,
    ) -> Result<String, String> {
        let (status, bytes) = self
            .dispatch_raw(server, method, path_and_query, None)
            .await?;
        if !(200..300).contains(&status) {
            return Err(Self::extract_error_message(status, &bytes));
        }
        Ok(String::from_utf8_lossy(&bytes).to_string())
    }

    /// Uploads a local file to an attachment/media endpoint (file-backed in-process or streamed HTTP).
    pub async fn upload_file(
        &self,
        server: &ServerSettings,
        path_and_query: &str,
        content_type: &str,
        file_path: &Path,
    ) -> Result<Value, String> {
        let effective_path =
            maybe_append_image_dimensions(path_and_query, content_type, file_path);

        let (status, bytes) = if server.on_device {
            if self.core.current().is_none() {
                self.core.start()?;
            }
            let res = self
                .core
                .request_file("POST", &effective_path, Some(content_type), file_path)
                .await?;
            (res.status, res.body.to_vec())
        } else {
            let url = Self::remote_url(server, &effective_path)?;
            let data = tokio::fs::read(file_path)
                .await
                .map_err(|e| format!("Failed to read {}: {e}", file_path.display()))?;
            let mut req = self
                .http_client
                .post(&url)
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .body(data);
            let token = server.token.trim();
            if !token.is_empty() {
                req = req.header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"));
            }
            let resp = req
                .send()
                .await
                .map_err(|e| format!("Upload to {url} failed: {e}"))?;
            let status = resp.status().as_u16();
            let body = resp
                .bytes()
                .await
                .map_err(|e| format!("Failed to read upload response: {e}"))?;
            (status, body.to_vec())
        };

        if !(200..300).contains(&status) {
            return Err(Self::extract_error_message(status, &bytes));
        }
        if bytes.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_slice(&bytes)
            .map_err(|e| format!("Failed to parse upload JSON response: {e}"))
    }

    /// Computes an on-disk storage breakdown across the app root directory:
    /// - `zalo/messages/` -> `messages_bytes`
    /// - `media_cache/` (via `self.media_cache.disk_stats()`) -> `media_cache_bytes` & `media_cache_files`
    /// - `*.log` / `*.jsonl` -> `logs_bytes`
    /// - remaining files -> `other_bytes`
    pub fn storage_breakdown(&self) -> StorageBreakdown {
        compute_storage_breakdown(self.core.root_dir(), &self.media_cache)
    }

    /// Clears the in-memory and on-disk media cache, returning total disk bytes freed.
    pub fn clear_media_cache(&self) -> Result<u64, String> {
        self.media_cache.clear_all()
    }

    /// Updates local active-thread presence and notifies the backend (`PUT /api/presence`).
    pub async fn set_presence(
        &self,
        server: &ServerSettings,
        kind: Option<String>,
        id: Option<String>,
    ) {
        self.presence.set_active(kind.clone(), id.clone());
        let body = json!({ "kind": kind, "id": id });
        let _ = self
            .request_empty(server, "PUT", "/api/presence", Some(body))
            .await;
    }

    /// Spawns a reconnecting WebSocket client for Remote Server mode (`ws(s)://<server>/ws`),
    /// forwarding all text event frames as `BackendEvent::ZaloRaw`.
    pub fn spawn_remote_ws(&self, server: ServerSettings) -> JoinHandle<()> {
        let event_tx = self.event_tx.clone();
        let presence = Arc::clone(&self.presence);

        tokio::spawn(async move {
            let base = server.server_url.trim().trim_end_matches('/');
            if base.is_empty() {
                return;
            }
            let ws_base = if let Some(rest) = base.strip_prefix("https://") {
                format!("wss://{rest}")
            } else if let Some(rest) = base.strip_prefix("http://") {
                format!("ws://{rest}")
            } else if base.starts_with("ws://") || base.starts_with("wss://") {
                base.to_string()
            } else {
                format!("ws://{base}")
            };
            let ws_url = format!("{ws_base}/ws");

            let mut backoff = Duration::from_secs(1);

            loop {
                let mut req = match ws_url.as_str().into_client_request() {
                    Ok(r) => r,
                    Err(err) => {
                        tracing::warn!("Invalid remote WebSocket URL {ws_url}: {err}");
                        return;
                    }
                };
                let token = server.token.trim();
                if !token.is_empty() {
                    if let Ok(val) = HeaderValue::from_str(&format!("Bearer {token}")) {
                        req.headers_mut().insert("Authorization", val);
                    }
                }

                match tokio_tungstenite::connect_async(req).await {
                    Ok((mut ws_stream, _)) => {
                        backoff = Duration::from_secs(1);
                        while let Some(msg) = ws_stream.next().await {
                            match msg {
                                Ok(WsMessage::Text(text)) => {
                                    let raw = text.to_string();
                                    if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                                        if val.get("type").and_then(Value::as_str) == Some("status")
                                        {
                                            if let Some(st) =
                                                val.pointer("/status/state").and_then(Value::as_str)
                                            {
                                                presence.set_connection_state(st);
                                            }
                                        }
                                    }
                                    let _ = event_tx.send(BackendEvent::ZaloRaw(raw));
                                }
                                Ok(WsMessage::Ping(payload)) => {
                                    let _ = ws_stream.send(WsMessage::Pong(payload)).await;
                                }
                                Ok(WsMessage::Close(_)) | Err(_) => break,
                                Ok(_) => {}
                            }
                        }
                    }
                    Err(err) => {
                        tracing::debug!("Remote WebSocket connect error ({ws_url}): {err}");
                    }
                }

                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(15));
            }
        })
    }
}

/// Applies launch-at-login (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` on Windows).
pub(crate) fn apply_windows_autostart(enabled: bool, start_minimized: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_WRITE};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let run_key = hkcu
            .open_subkey_with_flags(
                "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
                KEY_WRITE,
            )
            .map_err(|e| format!("Failed to open Windows Run registry key: {e}"))?;

        if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("Failed to locate current executable: {e}"))?;
            let cmd = format_autostart_command(&exe, start_minimized);
            run_key
                .set_value("Zalom3UI", &cmd)
                .map_err(|e| format!("Failed to write Windows autostart entry: {e}"))?;
        } else if let Err(err) = run_key.delete_value("Zalom3UI") {
            if err.kind() != std::io::ErrorKind::NotFound {
                return Err(format!("Failed to remove Windows autostart entry: {err}"));
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (enabled, start_minimized);
        Ok(())
    }
}

/// Computes an on-disk storage breakdown across the app root directory.
pub(crate) fn compute_storage_breakdown(
    root_dir: &Path,
    media_cache: &media_cache::MediaCache,
) -> StorageBreakdown {
    let messages_dir = root_dir.join("zalo").join("messages");
    let media_cache_dir = media_cache.cache_dir();
    let (media_cache_bytes, media_cache_files) = media_cache.disk_stats();

    let mut breakdown = StorageBreakdown {
        media_cache_bytes,
        media_cache_files,
        ..StorageBreakdown::default()
    };

    fn walk(
        dir: &Path,
        messages_dir: &Path,
        media_cache_dir: &Path,
        out: &mut StorageBreakdown,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path == media_cache_dir {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                walk(&path, messages_dir, media_cache_dir, out);
            } else if ft.is_file() {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                if path.starts_with(messages_dir) {
                    out.messages_bytes = out.messages_bytes.saturating_add(size);
                } else if path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("log") || ext.eq_ignore_ascii_case("jsonl")
                    })
                {
                    out.logs_bytes = out.logs_bytes.saturating_add(size);
                } else {
                    out.other_bytes = out.other_bytes.saturating_add(size);
                }
            }
        }
    }

    walk(root_dir, &messages_dir, media_cache_dir, &mut breakdown);
    breakdown
}

/// Formats the Windows Run registry command line for launching Zalỏ at sign-in.
pub fn format_autostart_command(exe_path: &Path, start_minimized: bool) -> String {
    if start_minimized {
        format!("\"{}\" --minimized", exe_path.display())
    } else {
        format!("\"{}\"", exe_path.display())
    }
}

pub(crate) fn maybe_append_image_dimensions(
    path_and_query: &str,
    content_type: &str,
    file_path: &Path,
) -> String {
    let is_image = content_type
        .trim()
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("image/"));
    if is_image
        && path_and_query.contains("/attachments")
        && !path_and_query.contains("width=")
        && !path_and_query.contains("height=")
    {
        if let Some((w, h)) = crate::utils::read_image_dimensions_from_file(file_path) {
            let sep = if path_and_query.contains('?') { '&' } else { '?' };
            return format!("{path_and_query}{sep}width={w}&height={h}");
        }
    }
    path_and_query.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(prefix: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn desktop_backend_requests_embedded_core_and_persists_settings() {
        let dir = temp_dir("zalo-desktop-backend");
        let backend = DesktopBackend::with_root_dir(dir.clone());

        let mut settings = backend.load_desktop_settings();
        settings.eco_tray_mode = false;
        settings.hide_official_accounts = true;
        backend.save_desktop_settings(&settings).unwrap();

        let reloaded = backend.load_desktop_settings();
        assert!(!reloaded.eco_tray_mode);
        assert!(reloaded.hide_official_accounts);

        let server = ServerSettings::default();
        let status: crate::models::SessionStatus = backend
            .request_json(&server, "GET", "/api/status", None)
            .await
            .unwrap();
        assert_eq!(status.state, "logged_out");

        backend
            .set_presence(&server, Some("user".into()), Some("100".into()))
            .await;
        assert_eq!(
            backend.presence.active(),
            Some(("user".to_string(), "100".to_string()))
        );

        backend.core.stop().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn maybe_append_image_dimensions_appends_only_when_appropriate() {
        let dir = temp_dir("zalo-upload-dims");
        let png_path = dir.join("sample.png");
        let mut png = Vec::new();
        png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&640u32.to_be_bytes());
        png.extend_from_slice(&480u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        std::fs::write(&png_path, &png).unwrap();

        // With existing query string
        assert_eq!(
            maybe_append_image_dimensions(
                "/api/threads/user/123/attachments?name=sample.png",
                "image/png",
                &png_path
            ),
            "/api/threads/user/123/attachments?name=sample.png&width=640&height=480"
        );
        // Without query string
        assert_eq!(
            maybe_append_image_dimensions(
                "/api/threads/user/123/attachments",
                "image/png",
                &png_path
            ),
            "/api/threads/user/123/attachments?width=640&height=480"
        );
        // Already has width/height -> unchanged
        assert_eq!(
            maybe_append_image_dimensions(
                "/api/threads/user/123/attachments?width=10&height=20",
                "image/png",
                &png_path
            ),
            "/api/threads/user/123/attachments?width=10&height=20"
        );
        // Non-image content-type -> unchanged
        assert_eq!(
            maybe_append_image_dimensions(
                "/api/threads/user/123/attachments?name=sample.png",
                "application/octet-stream",
                &png_path
            ),
            "/api/threads/user/123/attachments?name=sample.png"
        );
        // Non-attachments endpoint -> unchanged
        assert_eq!(
            maybe_append_image_dimensions("/api/profile/avatar", "image/png", &png_path),
            "/api/profile/avatar"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn storage_breakdown_and_clear_media_cache_classify_and_free_correctly() {
        let dir = temp_dir("zalo-storage-breakdown");
        let backend = DesktopBackend::with_root_dir(dir.clone());
        backend.core.stop().unwrap();

        // Reset directory contents so only our fixture files exist.
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = entry.path();
            if p.is_dir() {
                let _ = std::fs::remove_dir_all(&p);
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }

        // Messages tier: zalo/messages/
        let threads_dir = dir.join("zalo").join("messages").join("threads");
        std::fs::create_dir_all(&threads_dir).unwrap();
        std::fs::write(dir.join("zalo").join("messages").join("meta.json"), vec![1u8; 100])
            .unwrap();
        std::fs::write(threads_dir.join("abcd.json"), vec![2u8; 250]).unwrap();

        // Media cache tier: media_cache/
        let cache_dir = dir.join("media_cache");
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(cache_dir.join("img1.bin"), vec![3u8; 400]).unwrap();
        std::fs::write(cache_dir.join("img2.bin"), vec![4u8; 600]).unwrap();

        // Logs tier: *.log / *.jsonl
        std::fs::write(dir.join("desktop.log"), vec![5u8; 80]).unwrap();
        std::fs::write(dir.join("zalo").join("events.jsonl"), vec![6u8; 120]).unwrap();

        // Other tier: remaining files
        std::fs::write(dir.join("settings.json"), vec![7u8; 55]).unwrap();

        let breakdown = backend.storage_breakdown();
        assert_eq!(
            breakdown,
            StorageBreakdown {
                messages_bytes: 350,
                media_cache_bytes: 1000,
                media_cache_files: 2,
                logs_bytes: 200,
                other_bytes: 55,
            }
        );
        assert_eq!(breakdown.total_bytes(), 1605);

        // Clear media cache -> frees 1000 bytes, leaves messages/logs/other intact.
        let freed = backend.clear_media_cache().unwrap();
        assert_eq!(freed, 1000);

        let after = backend.storage_breakdown();
        assert_eq!(
            after,
            StorageBreakdown {
                messages_bytes: 350,
                media_cache_bytes: 0,
                media_cache_files: 0,
                logs_bytes: 200,
                other_bytes: 55,
            }
        );
        assert_eq!(after.total_bytes(), 605);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_autostart_command_quotes_path_and_appends_minimized_flag() {
        let exe = Path::new(r"C:\Program Files\Zalo\zalom3ui-windows.exe");
        assert_eq!(
            format_autostart_command(exe, false),
            r#""C:\Program Files\Zalo\zalom3ui-windows.exe""#
        );
        assert_eq!(
            format_autostart_command(exe, true),
            r#""C:\Program Files\Zalo\zalom3ui-windows.exe" --minimized"#
        );
    }
}
