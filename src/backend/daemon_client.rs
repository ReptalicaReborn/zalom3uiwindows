//! Loopback HTTP/1.1 + WebSocket client used by the GUI process (`--ui`) to communicate with the
//! headless background tray daemon (`--daemon`).
//!
//! Security & reliability guarantees:
//! - Always connects over loopback (`127.0.0.1:<port>`) with `.no_proxy()` so corporate/system
//!   HTTP proxies never intercept local daemon IPC.
//! - Attaches `Authorization: Bearer <token>` on every HTTP request and WebSocket handshake
//!   (never sending an `Origin` header).
//! - Automatically reloads `<root_dir>/daemon.lock` and reconnects with exponential backoff
//!   (`300ms` → `5s`) if the daemon restarts on a new port/token.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use url::form_urlencoded;

use crate::backend::core_manager::TRANSFER_TIMEOUT;
use crate::backend::daemon_ipc::{
    read_daemon_lock, AppLockState, DaemonBootstrapDto, DaemonHealthDto, DaemonLock, DaemonPush,
    GuiPush,
};
use crate::backend::events::PresenceState;
use crate::backend::relay::{RelayQrDto, RelayStatusDto};
use crate::backend::{BackendEvent, StorageBreakdown};
use crate::models::{ConcealedChats, DesktopSettings};

/// Longer than what the daemon asks for the window may take: signing in or answering a call can
/// keep it busy for most of a minute, and it gives up on a remote server by itself.
const HTTP_TIMEOUT: Duration = Duration::from_secs(90);
const WS_BACKOFF_INITIAL: Duration = Duration::from_millis(300);
const WS_BACKOFF_MAX: Duration = Duration::from_secs(5);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClearCacheResponse {
    freed_bytes: u64,
    breakdown: StorageBreakdown,
}

/// Thread-safe, cheaply cloneable client talking to the running headless daemon over loopback
/// HTTP/1.1 and `/daemon/ws`.
#[derive(Clone)]
pub struct DaemonClient {
    root_dir: PathBuf,
    lock: Arc<RwLock<DaemonLock>>,
    http: reqwest::Client,
    gui_push_tx: Arc<RwLock<Option<mpsc::UnboundedSender<GuiPush>>>>,
}

impl DaemonClient {
    /// Creates a new `DaemonClient` bound to `root_dir` and the discovered `DaemonLock`.
    ///
    /// Explicitly disables system/environment proxies (`.no_proxy()`) so corporate proxies never
    /// intercept `127.0.0.1` loopback IPC requests.
    pub fn new(root_dir: PathBuf, lock: DaemonLock) -> Self {
        let http = reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .no_proxy()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            root_dir,
            lock: Arc::new(RwLock::new(lock)),
            http,
            gui_push_tx: Arc::new(RwLock::new(None)),
        }
    }

    /// Returns a snapshot of the currently active `DaemonLock` (port + bearer token).
    pub fn current_lock(&self) -> DaemonLock {
        self.lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Updates the active `DaemonLock` (e.g. after detecting a restarted daemon).
    pub fn update_lock(&self, next: DaemonLock) {
        let mut guard = self
            .lock
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = next;
    }

    /// Returns `(ws_url, bearer_token)` targeting the daemon's `/ws/call-audio` binary proxy.
    pub fn ws_call_audio_target(&self) -> (String, String) {
        let lock = self.current_lock();
        (lock.ws_url("/ws/call-audio"), lock.token)
    }

    /// Queues a `GuiPush` frame to be sent over the active `/daemon/ws` connection without
    /// blocking. Silently drops the frame if no WS loop is currently attached.
    pub fn send_gui_push(&self, msg: GuiPush) {
        if let Ok(guard) = self.gui_push_tx.read() {
            if let Some(tx) = guard.as_ref() {
                let _ = tx.send(msg);
            }
        }
    }

    /// Fetches `GET /daemon/health`.
    pub async fn health(&self) -> Result<DaemonHealthDto, String> {
        self.request_json("GET", "/daemon/health", None).await
    }

    /// Fetches the single-round-trip cold-start snapshot from `GET /daemon/bootstrap`.
    pub async fn bootstrap(&self) -> Result<DaemonBootstrapDto, String> {
        self.request_json("GET", "/daemon/bootstrap", None).await
    }

    /// Sends an authenticated HTTP request to the daemon and returns `(status_code, body_bytes)`.
    pub async fn request_raw(
        &self,
        method: &str,
        path_and_query: &str,
        body_json: Option<Value>,
    ) -> Result<(u16, Vec<u8>), String> {
        self.request_raw_within(HTTP_TIMEOUT, method, path_and_query, body_json).await
    }

    async fn request_raw_within(
        &self,
        timeout: Duration,
        method: &str,
        path_and_query: &str,
        body_json: Option<Value>,
    ) -> Result<(u16, Vec<u8>), String> {
        let lock = self.current_lock();
        let path = if path_and_query.starts_with('/') {
            path_and_query.to_string()
        } else {
            format!("/{path_and_query}")
        };
        let url = format!("{}{path}", lock.http_base_url());
        let http_method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|e| format!("Invalid HTTP method '{method}': {e}"))?;

        let mut req = self.http.request(http_method, &url).bearer_auth(&lock.token).timeout(timeout);
        if let Some(body) = body_json {
            req = req.json(&body);
        }

        let resp = req
            .send()
            .await
            .map_err(|e| format!("Daemon request {method} {path} failed: {e}"))?;
        let status = resp.status().as_u16();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("Failed to read daemon response for {method} {path}: {e}"))?;
        Ok((status, bytes.to_vec()))
    }

    /// Sends an authenticated HTTP request and deserializes a 2xx JSON response into `T`.
    pub async fn request_json<T: DeserializeOwned>(
        &self,
        method: &str,
        path_and_query: &str,
        body_json: Option<Value>,
    ) -> Result<T, String> {
        let (status, bytes) = self.request_raw(method, path_and_query, body_json).await?;
        if !(200..300).contains(&status) {
            return Err(extract_error_message(status, &bytes));
        }
        serde_json::from_slice(&bytes)
            .map_err(|e| format!("Failed to decode JSON from {path_and_query}: {e}"))
    }

    /// Has the daemon write, read or send a file of any size, and returns what it answers.
    async fn transfer(&self, path: &str, body: Value) -> Result<Value, String> {
        let (status, bytes) =
            self.request_raw_within(TRANSFER_TIMEOUT, "POST", path, Some(body)).await?;
        if !(200..300).contains(&status) {
            return Err(extract_error_message(status, &bytes));
        }
        if bytes.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_slice(&bytes).map_err(|e| format!("Failed to decode JSON from {path}: {e}"))
    }

    /// Sends an authenticated HTTP request expecting any 2xx response without decoding a body.
    pub async fn request_empty(
        &self,
        method: &str,
        path_and_query: &str,
        body_json: Option<Value>,
    ) -> Result<(), String> {
        let (status, bytes) = self.request_raw(method, path_and_query, body_json).await?;
        if !(200..300).contains(&status) {
            return Err(extract_error_message(status, &bytes));
        }
        Ok(())
    }

    /// Sends an authenticated HTTP request and returns a 2xx response body as UTF-8 text.
    pub async fn request_text(
        &self,
        method: &str,
        path_and_query: &str,
    ) -> Result<String, String> {
        let (status, bytes) = self.request_raw(method, path_and_query, None).await?;
        if !(200..300).contains(&status) {
            return Err(extract_error_message(status, &bytes));
        }
        Ok(String::from_utf8_lossy(&bytes).to_string())
    }

    /// Instructs the daemon to upload a local file (`POST /daemon/upload-local-file`) directly
    /// from disk without copying file bytes over loopback IPC.
    pub async fn upload_local_file(
        &self,
        endpoint: &str,
        content_type: &str,
        file_path: &Path,
    ) -> Result<Value, String> {
        let body = json!({
            "endpoint": endpoint,
            "contentType": content_type,
            "filePath": file_path.to_string_lossy(),
            // The way to it if its name isn't Unicode.
            "rawPath": file_path.to_str().is_none().then_some(file_path.as_os_str()),
        });
        self.transfer("/daemon/upload-local-file", body).await
    }

    /// Fetches `GET /daemon/settings`.
    pub async fn get_settings(&self) -> Result<DesktopSettings, String> {
        self.request_json("GET", "/daemon/settings", None).await
    }

    /// Persists updated settings via `PUT /daemon/settings`.
    pub async fn save_settings(
        &self,
        settings: &DesktopSettings,
    ) -> Result<DesktopSettings, String> {
        let body = serde_json::to_value(settings)
            .map_err(|e| format!("Failed to serialize settings: {e}"))?;
        self.request_json("PUT", "/daemon/settings", Some(body))
            .await
    }

    /// Asks the daemon to open or focus the GUI window (`POST /daemon/open-window`), returning
    /// the currently attached GUI PID if one is registered.
    pub async fn open_window(&self, wake_call_id: Option<String>) -> Result<Option<u32>, String> {
        let body = json!({ "wakeCallId": wake_call_id });
        let val: Value = self
            .request_json("POST", "/daemon/open-window", Some(body))
            .await?;
        let gui_pid = val
            .get("guiPid")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());
        Ok(gui_pid)
    }

    /// Requests a graceful full shutdown of the daemon (`POST /daemon/quit`).
    pub async fn quit_daemon(&self) -> Result<(), String> {
        self.request_empty("POST", "/daemon/quit", None).await
    }

    /// Restarts the daemon's in-process `EmbeddedCore` (`POST /daemon/core/restart`).
    pub async fn restart_core(&self) -> Result<bool, String> {
        let val: Value = self
            .request_json("POST", "/daemon/core/restart", None)
            .await?;
        Ok(val.get("started").and_then(Value::as_bool).unwrap_or(false))
    }

    /// Fetches the daemon core startup log (`GET /daemon/logs/startup`).
    pub async fn startup_log(&self) -> Result<String, String> {
        self.request_text("GET", "/daemon/logs/startup").await
    }

    /// Lists scheduled messages (`GET /daemon/scheduled`).
    pub async fn scheduled_list(&self) -> Result<Value, String> {
        self.request_json("GET", "/daemon/scheduled", None).await
    }

    /// Adds a scheduled message (`POST /daemon/scheduled`).
    pub async fn scheduled_add(&self, item: Value) -> Result<Value, String> {
        self.request_json("POST", "/daemon/scheduled", Some(item))
            .await
    }

    /// Removes a scheduled message by ID (`DELETE /daemon/scheduled/{id}`).
    pub async fn scheduled_remove(&self, id: &str) -> Result<(), String> {
        let path = format!("/daemon/scheduled/{}", encode_path_segment(id));
        self.request_empty("DELETE", &path, None).await
    }

    /// Lists desktop reminders (`GET /daemon/reminders`).
    pub async fn reminders_list(&self) -> Result<Value, String> {
        self.request_json("GET", "/daemon/reminders", None).await
    }

    /// Adds a desktop reminder (`POST /daemon/reminders`).
    pub async fn reminders_add(&self, item: Value) -> Result<Value, String> {
        self.request_json("POST", "/daemon/reminders", Some(item))
            .await
    }

    /// Removes a desktop reminder by ID (`DELETE /daemon/reminders/{id}`).
    pub async fn reminders_remove(&self, id: &str) -> Result<(), String> {
        let path = format!("/daemon/reminders/{}", encode_path_segment(id));
        self.request_empty("DELETE", &path, None).await
    }

    /// Fetches the built-in Android Relay status (`GET /daemon/relay/status`).
    pub async fn relay_status(&self) -> Result<RelayStatusDto, String> {
        self.request_json("GET", "/daemon/relay/status", None).await
    }

    /// Updates Android Relay configuration (`POST /daemon/relay/configure`).
    pub async fn relay_configure(
        &self,
        enabled: bool,
        host: Option<String>,
        port: Option<u16>,
        custom_url: Option<String>,
        regenerate_token: Option<bool>,
    ) -> Result<RelayStatusDto, String> {
        let body = json!({
            "enabled": enabled,
            "host": host,
            "port": port,
            "customUrl": custom_url,
            "regenerateToken": regenerate_token,
        });
        self.request_json("POST", "/daemon/relay/configure", Some(body))
            .await
    }

    /// Generates a pairing URI and SVG QR code for `url` (`GET /daemon/relay/qr?url=...`).
    pub async fn relay_qr(&self, url: &str) -> Result<RelayQrDto, String> {
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("url", url)
            .finish();
        self.request_json("GET", &format!("/daemon/relay/qr?{query}"), None)
            .await
    }

    /// Exports an encrypted backup archive (`POST /daemon/backup/export`).
    pub async fn export_backup(&self, password: &str, path: &Path) -> Result<String, String> {
        let body = json!({
            "password": password,
            "path": path.to_string_lossy(),
        });
        let val = self.transfer("/daemon/backup/export", body).await?;
        val.get("path")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "Daemon returned missing backup export path".to_string())
    }

    /// Restores an encrypted backup archive (`POST /daemon/backup/restore`).
    pub async fn restore_backup(&self, password: &str, path: &Path) -> Result<(), String> {
        let body = json!({
            "password": password,
            "path": path.to_string_lossy(),
        });
        self.transfer("/daemon/backup/restore", body).await.map(|_| ())
    }

    /// Exports a chat transcript to disk (`POST /daemon/export/chat`).
    pub async fn export_chat(
        &self,
        kind: &str,
        id: &str,
        thread_name: &str,
        format: &str,
        dest_path: &Path,
    ) -> Result<String, String> {
        let body = json!({
            "kind": kind,
            "id": id,
            "threadName": thread_name,
            "format": format,
            "destPath": dest_path.to_string_lossy(),
        });
        let val = self.transfer("/daemon/export/chat", body).await?;
        val.get("path")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "Daemon returned missing chat export path".to_string())
    }

    /// Fetches on-disk storage usage (`GET /daemon/storage`).
    pub async fn storage_breakdown(&self) -> Result<StorageBreakdown, String> {
        self.request_json("GET", "/daemon/storage", None).await
    }

    /// Clears the daemon's media cache (`POST /daemon/cache/clear`), returning
    /// `(freed_bytes, updated_breakdown)`.
    pub async fn clear_media_cache(&self) -> Result<(u64, StorageBreakdown), String> {
        let resp: ClearCacheResponse = self
            .request_json("POST", "/daemon/cache/clear", None)
            .await?;
        Ok((resp.freed_bytes, resp.breakdown))
    }

    /// Fetches RAM-only app lock state (`GET /daemon/lock-state`).
    pub async fn get_lock_state(&self) -> Result<AppLockState, String> {
        self.request_json("GET", "/daemon/lock-state", None).await
    }

    /// Updates RAM-only app lock state (`PUT /daemon/lock-state`).
    pub async fn put_lock_state(&self, state: &AppLockState) -> Result<AppLockState, String> {
        let body = serde_json::to_value(state)
            .map_err(|e| format!("Failed to serialize lock state: {e}"))?;
        self.request_json("PUT", "/daemon/lock-state", Some(body))
            .await
    }

    /// Spawns the bidirectional `/daemon/ws` background loop that:
    /// - Authenticates with `Authorization: Bearer <token>`,
    /// - Registers the GUI process ID (`GuiPush::RegisterGui`),
    /// - Translates incoming `DaemonPush` frames into `BackendEvent`s on `event_tx`, keeping track
    ///   of the call that is on, and of the hidden chats, in `presence`,
    /// - Forwards outgoing `GuiPush` frames queued via [`Self::send_gui_push`],
    /// - Reloads `<root_dir>/daemon.lock` and reconnects with exponential backoff (`300ms` → `5s`)
    ///   after disconnects, emitting `DaemonDisconnected` (once per drop) and `DaemonReconnected`,
    ///   and telling the daemon again what it forgot about this window.
    pub fn spawn_ws_loop(
        &self,
        event_tx: broadcast::Sender<BackendEvent>,
        presence: Arc<PresenceState>,
    ) -> JoinHandle<()> {
        let (push_tx, mut push_rx) = mpsc::unbounded_channel::<GuiPush>();
        {
            let mut guard = self
                .gui_push_tx
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = Some(push_tx);
        }

        let root_dir = self.root_dir.clone();
        let lock = Arc::clone(&self.lock);

        tokio::spawn(async move {
            let mut backoff = WS_BACKOFF_INITIAL;
            let mut attempt: u64 = 0;
            let mut disconnected_emitted = false;
            // The daemon takes these back when the connection ends.
            let mut last_presence: Option<GuiPush> = None;
            let mut last_call: Option<GuiPush> = None;

            loop {
                if attempt > 0 {
                    if let Some(fresh_lock) = read_daemon_lock(&root_dir) {
                        let mut guard = lock
                            .write()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        *guard = fresh_lock;
                    }
                }
                attempt = attempt.saturating_add(1);

                let current = lock
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                let ws_url = current.ws_url("/daemon/ws");

                let mut req = match ws_url.as_str().into_client_request() {
                    Ok(r) => r,
                    Err(err) => {
                        tracing::warn!("Invalid daemon IPC WebSocket URL {ws_url}: {err}");
                        return;
                    }
                };
                if let Ok(val) = HeaderValue::from_str(&format!("Bearer {}", current.token)) {
                    req.headers_mut().insert("Authorization", val);
                }

                match tokio_tungstenite::connect_async(req).await {
                    Ok((mut ws_stream, _)) => {
                        let register = GuiPush::RegisterGui {
                            pid: std::process::id(),
                        };
                        let mut registered = true;
                        for msg in [Some(&register), last_presence.as_ref(), last_call.as_ref()] {
                            let Some(text) = msg.and_then(|msg| serde_json::to_string(msg).ok()) else {
                                continue;
                            };
                            registered = ws_stream.send(WsMessage::Text(text.into())).await.is_ok();
                            if !registered {
                                break;
                            }
                        }

                        if registered {
                            backoff = WS_BACKOFF_INITIAL;
                            if disconnected_emitted {
                                let _ = event_tx.send(BackendEvent::DaemonReconnected);
                                disconnected_emitted = false;
                            }

                            loop {
                                tokio::select! {
                                    incoming = ws_stream.next() => {
                                        match incoming {
                                            Some(Ok(WsMessage::Text(text))) => {
                                                match serde_json::from_str::<DaemonPush>(&text) {
                                                    Ok(push) => {
                                                        if let DaemonPush::ZaloRaw { raw } = &push {
                                                            presence.track_raw_call(raw);
                                                        }
                                                        match map_daemon_push(push) {
                                                            Ok(event) => _ = event_tx.send(event),
                                                            Err(chats) => presence.set_concealed(chats),
                                                        }
                                                    }
                                                    Err(err) => {
                                                        tracing::debug!("Ignoring unparseable daemon WS frame: {err}");
                                                    }
                                                }
                                            }
                                            Some(Ok(WsMessage::Ping(payload))) => {
                                                if ws_stream.send(WsMessage::Pong(payload)).await.is_err() {
                                                    break;
                                                }
                                            }
                                            Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                                            Some(Ok(_)) => {}
                                        }
                                    }
                                    outgoing = push_rx.recv() => {
                                        match outgoing {
                                            Some(gui_push) => {
                                                let text = serde_json::to_string(&gui_push);
                                                match gui_push {
                                                    GuiPush::Presence { .. } => last_presence = Some(gui_push),
                                                    GuiPush::CallActive { .. } => last_call = Some(gui_push),
                                                    _ => {}
                                                }
                                                if let Ok(text) = text {
                                                    if ws_stream.send(WsMessage::Text(text.into())).await.is_err() {
                                                        break;
                                                    }
                                                }
                                            }
                                            None => {
                                                let _ = ws_stream.close(None).await;
                                                return;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Err(err) => {
                        tracing::debug!("Daemon IPC WebSocket connect error ({ws_url}): {err}");
                    }
                }

                if push_rx.is_closed() {
                    return;
                }

                if !disconnected_emitted {
                    let _ = event_tx.send(BackendEvent::DaemonDisconnected);
                    disconnected_emitted = true;
                }

                tokio::time::sleep(backoff).await;
                if push_rx.is_closed() {
                    return;
                }
                backoff = (backoff * 2).min(WS_BACKOFF_MAX);
            }
        })
    }
}

/// The event a push stands for, or which chats are hidden in Zalo: the window follows that in its
/// [`PresenceState`], in which nothing gets lost.
fn map_daemon_push(push: DaemonPush) -> Result<BackendEvent, ConcealedChats> {
    Ok(match push {
        DaemonPush::ConcealedChats { chats } => return Err(chats),
        DaemonPush::ZaloRaw { raw } => BackendEvent::ZaloRaw(raw),
        DaemonPush::RelayStatus { status } => BackendEvent::RelayStatusChanged(status),
        DaemonPush::IncomingCallWake {
            call_id,
            caller_name,
            video,
        } => BackendEvent::IncomingCallWake {
            call_id,
            caller_name,
            video,
        },
        DaemonPush::Toast { message } => BackendEvent::Toast(message),
        DaemonPush::ActivateWindow { wake_call_id } => {
            BackendEvent::ActivateWindow { wake_call_id }
        }
        DaemonPush::NotificationClicked { chat } => BackendEvent::NotificationClicked { chat },
        DaemonPush::SettingsChanged { settings } => BackendEvent::SettingsSynced(settings),
        DaemonPush::Resync => BackendEvent::Resync,
        DaemonPush::Quit => BackendEvent::DaemonQuit,
    })
}

pub(crate) fn extract_error_message(status: u16, bytes: &[u8]) -> String {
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

fn encode_path_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    use crate::backend::core_manager::CoreManager;
    use crate::backend::daemon_ipc::{
        start_daemon_ipc, DaemonCommand, DaemonIpcHandle, DAEMON_PROTOCOL_VERSION,
    };
    use crate::backend::events::PresenceState;
    use crate::backend::media_cache::MediaCache;
    use crate::backend::relay::RelayManager;
    use crate::backend::scheduler::SchedulerStore;
    use crate::backend::settings_store::SettingsStore;
    use crate::backend::stand_in_core::eventually;

    fn temp_dir(prefix: &str) -> PathBuf {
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

    pub(crate) async fn spawn_test_ipc(
        dir: &Path,
    ) -> (DaemonIpcHandle, mpsc::UnboundedReceiver<DaemonCommand>) {
        let settings = Arc::new(SettingsStore::open(dir));
        let core = Arc::new(CoreManager::new(dir.to_path_buf(), Arc::clone(&settings)));
        let _ = core.start();
        let relay = Arc::new(RelayManager::new(Arc::clone(&core), Arc::clone(&settings)));
        let scheduler = Arc::new(SchedulerStore::open(dir));
        let presence = Arc::new(PresenceState::new());
        let media_cache = Arc::new(MediaCache::new(dir.join("media_cache")));
        let (event_tx, _) = broadcast::channel(64);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();

        let handle = start_daemon_ipc(
            dir.to_path_buf(),
            core,
            settings,
            relay,
            scheduler,
            presence,
            media_cache,
            event_tx,
            cmd_tx,
        )
        .await
        .expect("start_daemon_ipc should succeed");
        (handle, cmd_rx)
    }

    async fn recv_matching<F>(
        rx: &mut broadcast::Receiver<BackendEvent>,
        timeout: Duration,
        mut pred: F,
    ) -> Option<BackendEvent>
    where
        F: FnMut(&BackendEvent) -> bool,
    {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(ev)) if pred(&ev) => return Some(ev),
                Ok(Ok(_)) => continue,
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => return None,
            }
        }
    }

    #[tokio::test]
    async fn daemon_client_http_roundtrip_against_live_ipc() {
        let dir = temp_dir("zalo-daemon-client-http");
        let (handle, mut cmd_rx) = spawn_test_ipc(&dir).await;
        let client = DaemonClient::new(dir.clone(), handle.lock.clone());

        assert_eq!(client.current_lock(), handle.lock);
        assert_eq!(
            client.ws_call_audio_target(),
            (
                handle.lock.ws_url("/ws/call-audio"),
                handle.lock.token.clone()
            )
        );

        // Health
        let health = client.health().await.expect("health should succeed");
        assert_eq!(health.protocol_version, DAEMON_PROTOCOL_VERSION);
        assert_eq!(health.pid, std::process::id());
        assert_eq!(health.gui_pid, None);

        // Bootstrap
        let boot = client.bootstrap().await.expect("bootstrap should succeed");
        assert!(boot.status.is_object());
        assert!(boot.threads.is_array() || boot.threads.is_object());

        // Settings save + get
        let mut updated_settings = boot.settings;
        updated_settings.start_minimized = true;
        updated_settings.notification_sound = false;
        let saved = client
            .save_settings(&updated_settings)
            .await
            .expect("save_settings should succeed");
        assert!(saved.start_minimized);
        assert!(!saved.notification_sound);
        let fetched_settings = client
            .get_settings()
            .await
            .expect("get_settings should succeed");
        assert!(fetched_settings.start_minimized);
        assert!(!fetched_settings.notification_sound);

        // Lock state put + get
        let next_lock_state = AppLockState {
            explicitly_locked: true,
            ever_unlocked: true,
            last_activity_ms: 987_654,
        };
        let put_state = client
            .put_lock_state(&next_lock_state)
            .await
            .expect("put_lock_state should succeed");
        assert_eq!(put_state, next_lock_state);
        let got_state = client
            .get_lock_state()
            .await
            .expect("get_lock_state should succeed");
        assert_eq!(got_state, next_lock_state);

        // Scheduled add + list + remove
        let added_sched = client
            .scheduled_add(json!({
                "id": "sched-client-1",
                "text": "hello scheduled",
                "sendAt": 9_999_999_999_999i64
            }))
            .await
            .expect("scheduled_add should succeed");
        assert_eq!(added_sched["id"], "sched-client-1");

        let sched_list = client
            .scheduled_list()
            .await
            .expect("scheduled_list should succeed");
        assert!(sched_list
            .as_array()
            .is_some_and(|arr| arr.iter().any(|item| item["id"] == "sched-client-1")));

        client
            .scheduled_remove("sched-client-1")
            .await
            .expect("scheduled_remove should succeed");
        let sched_after = client
            .scheduled_list()
            .await
            .expect("scheduled_list after remove should succeed");
        assert!(sched_after
            .as_array()
            .is_some_and(|arr| arr.iter().all(|item| item["id"] != "sched-client-1")));

        // Reminders add + list + remove
        let added_rem = client
            .reminders_add(json!({
                "id": "rem-client-1",
                "title": "ping teammate",
                "remindAt": 9_999_999_999_999i64
            }))
            .await
            .expect("reminders_add should succeed");
        assert_eq!(added_rem["id"], "rem-client-1");

        let rem_list = client
            .reminders_list()
            .await
            .expect("reminders_list should succeed");
        assert!(rem_list
            .as_array()
            .is_some_and(|arr| arr.iter().any(|item| item["id"] == "rem-client-1")));

        client
            .reminders_remove("rem-client-1")
            .await
            .expect("reminders_remove should succeed");
        let rem_after = client
            .reminders_list()
            .await
            .expect("reminders_list after remove should succeed");
        assert!(rem_after
            .as_array()
            .is_some_and(|arr| arr.iter().all(|item| item["id"] != "rem-client-1")));

        // Relay status + QR (verifies query URL encoding)
        let relay = client
            .relay_status()
            .await
            .expect("relay_status should succeed");
        assert!(!relay.urls.is_empty());

        let qr_url = "http://192.168.1.42:3000/relay?foo=1&bar=2";
        let qr = client
            .relay_qr(qr_url)
            .await
            .expect("relay_qr should succeed");
        assert!(qr.pairing_uri.starts_with("zalom3ui://connect?url="));
        assert!(qr.qr_svg.contains("<svg"));

        // Storage breakdown & cache clear
        let breakdown = client
            .storage_breakdown()
            .await
            .expect("storage_breakdown should succeed");
        assert!(breakdown.total_bytes() >= breakdown.media_cache_bytes);

        let (_freed, post_clear) = client
            .clear_media_cache()
            .await
            .expect("clear_media_cache should succeed");
        assert_eq!(post_clear.media_cache_files, 0);

        // Startup log
        let _log = client
            .startup_log()
            .await
            .expect("startup_log should succeed");

        // Open window command
        let gui_pid = client
            .open_window(Some("call-7".to_string()))
            .await
            .expect("open_window should succeed");
        assert_eq!(gui_pid, None);
        assert_eq!(
            cmd_rx.recv().await,
            Some(DaemonCommand::OpenWindow {
                wake_call_id: Some("call-7".to_string())
            })
        );

        // Quit daemon command
        client
            .quit_daemon()
            .await
            .expect("quit_daemon should succeed");
        assert_eq!(cmd_rx.recv().await, Some(DaemonCommand::Quit));

        handle.state.core.stop().unwrap();
        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn daemon_client_ws_loop_registers_pid_forwards_pushes_and_presence() {
        let dir = temp_dir("zalo-daemon-client-ws");
        let (handle, _cmd_rx) = spawn_test_ipc(&dir).await;
        let client = DaemonClient::new(dir.clone(), handle.lock.clone());

        let (event_tx, mut event_rx) = broadcast::channel(64);
        let ws_task = client.spawn_ws_loop(event_tx, Arc::new(PresenceState::new()));

        // Wait for WS handshake + GuiPush::RegisterGui
        for _ in 0..80 {
            if handle.state.attached_gui_pid() == Some(std::process::id()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(handle.state.attached_gui_pid(), Some(std::process::id()));

        // Send GuiPush::Presence and verify daemon PresenceState updates
        client.send_gui_push(GuiPush::Presence {
            focused: true,
            kind: Some("group".to_string()),
            id: Some("g-77".to_string()),
        });
        for _ in 0..80 {
            if handle.state.presence.is_window_focused()
                && handle.state.presence.active()
                    == Some(("group".to_string(), "g-77".to_string()))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(handle.state.presence.is_window_focused());
        assert_eq!(
            handle.state.presence.active(),
            Some(("group".to_string(), "g-77".to_string()))
        );

        // Push DaemonPush::ActivateWindow and assert GUI receives BackendEvent::ActivateWindow
        handle.state.push_to_gui(DaemonPush::ActivateWindow {
            wake_call_id: Some("call-99".to_string()),
        });
        let activate_ev = recv_matching(&mut event_rx, Duration::from_secs(2), |ev| {
            matches!(ev, BackendEvent::ActivateWindow { .. })
        })
        .await
        .expect("should receive BackendEvent::ActivateWindow");
        assert!(matches!(
            activate_ev,
            BackendEvent::ActivateWindow {
                wake_call_id: Some(ref id)
            } if id == "call-99"
        ));

        // Push DaemonPush::Quit and assert GUI receives BackendEvent::DaemonQuit
        handle.state.push_to_gui(DaemonPush::Quit);
        let quit_ev = recv_matching(&mut event_rx, Duration::from_secs(2), |ev| {
            matches!(ev, BackendEvent::DaemonQuit)
        })
        .await
        .expect("should receive BackendEvent::DaemonQuit");
        assert!(matches!(quit_ev, BackendEvent::DaemonQuit));

        ws_task.abort();
        let _ = ws_task.await;
        handle.state.core.stop().unwrap();
        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_new_daemon_learns_what_the_window_shows() {
        let dir = temp_dir("zalo-daemon-client-again");
        let (first, _commands) = spawn_test_ipc(&dir).await;
        let client = DaemonClient::new(dir.clone(), first.lock.clone());
        let (event_tx, mut events) = broadcast::channel(64);
        let connection = client.spawn_ws_loop(event_tx, Arc::new(PresenceState::new()));
        client.send_gui_push(GuiPush::Presence {
            focused: true,
            kind: Some("user".to_string()),
            id: Some("1".to_string()),
        });
        let knows = |daemon: &DaemonIpcHandle| {
            let presence = &daemon.state.presence;
            presence.is_window_focused() && presence.active() == Some(("user".to_string(), "1".to_string()))
        };
        eventually("the daemon knows", || knows(&first)).await;
        first.state.core.stop().unwrap();
        first.shutdown().await;

        let (second, _commands) = spawn_test_ipc(&dir).await;
        eventually("the one after it knows as well", || knows(&second)).await;
        let reconnected = |event: &BackendEvent| matches!(event, BackendEvent::DaemonReconnected);
        assert!(recv_matching(&mut events, Duration::from_secs(2), reconnected).await.is_some());

        connection.abort();
        second.state.core.stop().unwrap();
        second.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
