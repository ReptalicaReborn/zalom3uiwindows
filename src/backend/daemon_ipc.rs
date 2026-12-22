//! Local loopback IPC server (`127.0.0.1:0`) for the 2-process headless tray daemon.
//!
//! Security model:
//! - Strictly bound to `127.0.0.1:0` (never exposed on LAN, zero Windows Firewall UAC popups).
//! - Per-boot 256-bit `OsRng` bearer token written atomically to `<root_dir>/daemon.lock`
//!   (owner-only `0600` permissions on Unix; user-private `%LOCALAPPDATA%` on Windows).
//! - Constant-time `Authorization: Bearer <token>` verification (empty token always rejected).
//! - Strict `403 Forbidden` on any request carrying an `Origin` header (blocks browser CSRF
//!   and DNS-rebinding attacks against localhost).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use axum::{Json, Router};
use bytes::Bytes;
use futures_util::StreamExt;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, watch};
use zalo_server::embedded::Body;

use crate::backend::core_manager::CoreManager;
use crate::backend::events::PresenceState;
use crate::backend::media_cache::MediaCache;
use crate::backend::relay::{self, RelayManager, RelayStatusDto};
use crate::backend::scheduler::SchedulerStore;
use crate::backend::settings_store::{atomic_write_bytes, SettingsStore};
use crate::backend::{
    apply_autostart, backup, compute_storage_breakdown, export,
    maybe_append_image_dimensions, BackendEvent, StorageBreakdown,
};
use crate::models::{DesktopSettings, ServerSettings};
use crate::utils::now_ms;

/// Wire protocol version written to `daemon.lock` and returned by `/daemon/health`.
pub const DAEMON_PROTOCOL_VERSION: u32 = 1;

/// Maximum request body size accepted by local daemon IPC (100 MiB, matching `relay.rs`).
const MAX_IPC_BODY_BYTES: usize = 100 * 1024 * 1024;
const WS_HEARTBEAT_SECS: u64 = 25;

/// Metadata persisted atomically at `<root_dir>/daemon.lock` so GUI & CLI launchers can discover
/// and authenticate to the running headless daemon.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DaemonLock {
    pub protocol_version: u32,
    pub pid: u32,
    pub port: u16,
    pub token: String,
    pub started_at_ms: i64,
}

impl DaemonLock {
    /// Returns the HTTP base URL (`http://127.0.0.1:<port>`).
    pub fn http_base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Returns the WebSocket URL for the given path (e.g. `"/daemon/ws"`).
    pub fn ws_url(&self, path: &str) -> String {
        let p = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        };
        format!("ws://127.0.0.1:{}{p}", self.port)
    }
}

/// RAM-only app lock state preserved in the daemon across GUI window closes and reopens.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppLockState {
    pub explicitly_locked: bool,
    pub ever_unlocked: bool,
    pub last_activity_ms: i64,
}

/// Supervisor commands sent from HTTP/IPC handlers to the daemon's main loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonCommand {
    /// Activate the existing GUI window or spawn a new `--ui` process.
    OpenWindow { wake_call_id: Option<String> },
    /// Gracefully flush GUI, stop relay & core, remove lock file, and exit the daemon.
    Quit,
}

/// Control messages pushed from Daemon → GUI over `/daemon/ws`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum DaemonPush {
    ZaloRaw { raw: String },
    RelayStatus { status: RelayStatusDto },
    IncomingCallWake {
        #[serde(rename = "callId")]
        call_id: String,
        #[serde(rename = "callerName")]
        caller_name: String,
        video: bool,
    },
    Toast { message: String },
    ActivateWindow {
        #[serde(rename = "wakeCallId", default)]
        wake_call_id: Option<String>,
    },
    SettingsChanged { settings: DesktopSettings },
    Quit,
}

/// Control messages sent from GUI → Daemon over `/daemon/ws`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum GuiPush {
    RegisterGui {
        pid: u32,
    },
    Presence {
        focused: bool,
        kind: Option<String>,
        id: Option<String>,
    },
    ActivityPing {
        #[serde(rename = "atMs")]
        at_ms: i64,
    },
    CallActive {
        active: bool,
    },
}

/// Response returned by `GET /daemon/health`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DaemonHealthDto {
    pub protocol_version: u32,
    pub pid: u32,
    pub started_at_ms: i64,
    pub gui_pid: Option<u32>,
    pub has_active_call: bool,
    pub unread_count: usize,
    pub connection_state: String,
}

/// Single-round-trip cold-start snapshot returned by `GET /daemon/bootstrap`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonBootstrapDto {
    pub settings: DesktopSettings,
    pub status: Value,
    pub threads: Value,
    pub labels: Value,
    pub core_prefs: Value,
    pub relay_status: Option<RelayStatusDto>,
    pub scheduled: Value,
    pub reminders: Value,
    pub lock_state: AppLockState,
    pub unread_count: usize,
    pub connection_state: String,
}

/// Returns the path to `<root_dir>/daemon.lock`.
pub fn daemon_lock_path(root_dir: &Path) -> PathBuf {
    root_dir.join("daemon.lock")
}

/// Generates a 256-bit cryptographically random hex token using the OS CSPRNG.
pub fn generate_ipc_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Atomically writes `daemon.lock` with restrictive permissions (`0600` on Unix).
pub fn write_daemon_lock(root_dir: &Path, lock: &DaemonLock) -> Result<(), String> {
    let path = daemon_lock_path(root_dir);
    let json_bytes = serde_json::to_vec_pretty(lock)
        .map_err(|e| format!("Failed to serialize daemon.lock: {e}"))?;
    atomic_write_bytes(&path, &json_bytes)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Reads and parses `<root_dir>/daemon.lock`, returning `None` if absent or malformed.
pub fn read_daemon_lock(root_dir: &Path) -> Option<DaemonLock> {
    let bytes = std::fs::read(daemon_lock_path(root_dir)).ok()?;
    let lock: DaemonLock = serde_json::from_slice(&bytes).ok()?;
    if lock.port == 0 || lock.token.is_empty() {
        return None;
    }
    Some(lock)
}

/// Removes `daemon.lock` only if it still belongs to `(expected_pid, expected_token)`.
pub fn remove_daemon_lock_if_owned(root_dir: &Path, expected_pid: u32, expected_token: &str) {
    if let Some(existing) = read_daemon_lock(root_dir) {
        if existing.pid == expected_pid && existing.token == expected_token {
            let _ = std::fs::remove_file(daemon_lock_path(root_dir));
        }
    }
}

/// Shared state for the daemon's local loopback HTTP+WS IPC server.
#[derive(Clone)]
pub struct DaemonIpcState {
    pub root_dir: PathBuf,
    pub core: Arc<CoreManager>,
    pub settings: Arc<SettingsStore>,
    pub relay: Arc<RelayManager>,
    pub scheduler: Arc<SchedulerStore>,
    pub presence: Arc<PresenceState>,
    pub media_cache: Arc<MediaCache>,
    pub http_client: reqwest::Client,
    pub event_tx: broadcast::Sender<BackendEvent>,
    pub push_tx: broadcast::Sender<DaemonPush>,
    pub cmd_tx: mpsc::UnboundedSender<DaemonCommand>,
    pub token: String,
    pub started_at_ms: i64,
    pub gui_pid: Arc<AtomicU32>,
    pub has_active_call: Arc<AtomicBool>,
    pub lock_state: Arc<RwLock<AppLockState>>,
    pub shutdown_rx: watch::Receiver<bool>,
}

impl DaemonIpcState {
    /// Returns the currently attached GUI PID, if any.
    pub fn attached_gui_pid(&self) -> Option<u32> {
        let pid = self.gui_pid.load(Ordering::Acquire);
        (pid != 0).then_some(pid)
    }

    /// Sends a control push message to any connected GUI WebSocket client.
    pub fn push_to_gui(&self, msg: DaemonPush) {
        let _ = self.push_tx.send(msg);
    }

    fn load_desktop_settings(&self) -> Arc<DesktopSettings> {
        self.settings.desktop_settings()
    }
}

/// Handle to the running local IPC listener.
pub struct DaemonIpcHandle {
    pub lock: DaemonLock,
    pub state: DaemonIpcState,
    shutdown_tx: watch::Sender<bool>,
    join: tokio::task::JoinHandle<()>,
}

impl DaemonIpcHandle {
    /// Gracefully stops the IPC server, closes active WebSockets, and removes `daemon.lock`.
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(3), self.join).await;
        remove_daemon_lock_if_owned(&self.state.root_dir, self.lock.pid, &self.lock.token);
    }
}

/// Starts the daemon's local loopback IPC server on `127.0.0.1:0` and writes `daemon.lock`.
#[allow(clippy::too_many_arguments)]
pub async fn start_daemon_ipc(
    root_dir: PathBuf,
    core: Arc<CoreManager>,
    settings: Arc<SettingsStore>,
    relay: Arc<RelayManager>,
    scheduler: Arc<SchedulerStore>,
    presence: Arc<PresenceState>,
    media_cache: Arc<MediaCache>,
    http_client: reqwest::Client,
    event_tx: broadcast::Sender<BackendEvent>,
    cmd_tx: mpsc::UnboundedSender<DaemonCommand>,
) -> Result<DaemonIpcHandle, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed to bind local daemon IPC listener on 127.0.0.1:0: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Failed to inspect local daemon IPC address: {e}"))?
        .port();

    let token = generate_ipc_token();
    let started_at_ms = now_ms();
    let pid = std::process::id();
    let lock = DaemonLock {
        protocol_version: DAEMON_PROTOCOL_VERSION,
        pid,
        port,
        token: token.clone(),
        started_at_ms,
    };

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (push_tx, _) = broadcast::channel(256);

    let state = DaemonIpcState {
        root_dir: root_dir.clone(),
        core,
        settings,
        relay,
        scheduler,
        presence,
        media_cache,
        http_client,
        event_tx,
        push_tx,
        cmd_tx,
        token,
        started_at_ms,
        gui_pid: Arc::new(AtomicU32::new(0)),
        has_active_call: Arc::new(AtomicBool::new(false)),
        lock_state: Arc::new(RwLock::new(AppLockState {
            explicitly_locked: false,
            ever_unlocked: false,
            last_activity_ms: started_at_ms,
        })),
        shutdown_rx: shutdown_rx.clone(),
    };

    let router = build_daemon_router(state.clone());
    let mut server_shutdown = shutdown_rx;
    let join = tokio::spawn(async move {
        let server = axum::serve(listener, router).with_graceful_shutdown(async move {
            let _ = server_shutdown.changed().await;
        });
        if let Err(err) = server.await {
            tracing::warn!("Local daemon IPC server exited with error: {err}");
        }
    });

    write_daemon_lock(&root_dir, &lock)?;
    tracing::info!("Daemon IPC listening on 127.0.0.1:{port} (pid={pid})");

    Ok(DaemonIpcHandle {
        lock,
        state,
        shutdown_tx,
        join,
    })
}

fn build_daemon_router(state: DaemonIpcState) -> Router {
    Router::new()
        // Core / Remote Zalo API & WebSockets
        .route("/api", any(handle_api_proxy))
        .route("/api/{*rest}", any(handle_api_proxy))
        .route("/ws", get(handle_ws_events))
        .route("/ws/call-audio", get(handle_ws_call_audio))
        // Daemon control plane
        .route("/daemon/health", get(handle_health))
        .route("/daemon/bootstrap", get(handle_bootstrap))
        .route("/daemon/ws", get(handle_daemon_ws))
        .route("/daemon/settings", get(handle_get_settings).put(handle_put_settings))
        .route("/daemon/open-window", post(handle_open_window))
        .route("/daemon/quit", post(handle_quit))
        .route("/daemon/core/restart", post(handle_core_restart))
        .route("/daemon/logs/startup", get(handle_startup_log))
        .route(
            "/daemon/scheduled",
            get(handle_scheduled_list).post(handle_scheduled_add),
        )
        .route("/daemon/scheduled/{id}", delete(handle_scheduled_remove))
        .route(
            "/daemon/reminders",
            get(handle_reminders_list).post(handle_reminders_add),
        )
        .route("/daemon/reminders/{id}", delete(handle_reminders_remove))
        .route("/daemon/relay/status", get(handle_relay_status))
        .route("/daemon/relay/configure", post(handle_relay_configure))
        .route("/daemon/relay/qr", get(handle_relay_qr))
        .route("/daemon/backup/export", post(handle_backup_export))
        .route("/daemon/backup/restore", post(handle_backup_restore))
        .route("/daemon/export/chat", post(handle_export_chat))
        .route("/daemon/upload-local-file", post(handle_upload_local_file))
        .route("/daemon/storage", get(handle_storage_breakdown))
        .route("/daemon/cache/clear", post(handle_cache_clear))
        .route(
            "/daemon/lock-state",
            get(handle_get_lock_state).put(handle_put_lock_state),
        )
        .layer(DefaultBodyLimit::max(MAX_IPC_BODY_BYTES))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            daemon_auth_middleware,
        ))
        .with_state(state)
}

async fn daemon_auth_middleware(
    State(state): State<DaemonIpcState>,
    req: Request,
    next: Next,
) -> Response {
    // Reject any browser-originated request (blocks CSRF and DNS-rebinding against localhost).
    if req.headers().contains_key(header::ORIGIN) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Browser Origin header is forbidden on daemon IPC" })),
        )
            .into_response();
    }

    let auth_header = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());

    if !relay::verify_strict_bearer_token(&state.token, auth_header) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized" })),
        )
            .into_response();
    }

    let mut res = next.run(req).await;
    res.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    res.headers_mut()
        .insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    res
}

async fn handle_api_proxy(
    State(state): State<DaemonIpcState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let settings = state.load_desktop_settings();
    if settings.server.on_device {
        relay::proxy_core_api(&state.core, method, uri, headers, body).await
    } else {
        proxy_remote_http(&state.http_client, &settings.server, method, uri, headers, body).await
    }
}

async fn proxy_remote_http(
    http: &reqwest::Client,
    server: &ServerSettings,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let base = server.server_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "Remote server URL is not configured" })),
        )
            .into_response();
    }
    let path_and_query = uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or(uri.path());
    let url = format!("{base}{path_and_query}");

    let req_method = match reqwest::Method::from_bytes(method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("Invalid HTTP method: {e}") })),
            )
                .into_response();
        }
    };

    let mut req = http.request(req_method, &url);
    if !server.token.trim().is_empty() {
        req = req.bearer_auth(server.token.trim());
    }
    if let Some(ct) = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) {
        req = req.header("Content-Type", ct);
    }
    if !body.is_empty() {
        req = req.body(body);
    }

    match req.send().await {
        Ok(resp) => {
            let status = StatusCode::from_u16(resp.status().as_u16())
                .unwrap_or(StatusCode::BAD_GATEWAY);
            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let bytes = resp.bytes().await.unwrap_or_default();
            let mut builder = Response::builder().status(status);
            if let Some(ct) = content_type {
                if let Ok(val) = HeaderValue::from_str(&ct) {
                    builder = builder.header(header::CONTENT_TYPE, val);
                }
            }
            builder
                .body(axum::body::Body::from(bytes))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": format!("Remote server error: {err}") })),
        )
            .into_response(),
    }
}

async fn handle_ws_events(State(state): State<DaemonIpcState>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| {
        relay::proxy_core_ws_events(
            socket,
            state.core,
            state.shutdown_rx,
            "Daemon shutting down",
        )
    })
}

async fn handle_ws_call_audio(
    State(state): State<DaemonIpcState>,
    ws: WebSocketUpgrade,
) -> Response {
    ws.on_upgrade(move |socket| {
        relay::proxy_core_ws_call_audio(
            socket,
            state.core,
            state.shutdown_rx,
            "Daemon shutting down",
        )
    })
}

async fn handle_health(State(state): State<DaemonIpcState>) -> Json<DaemonHealthDto> {
    Json(DaemonHealthDto {
        protocol_version: DAEMON_PROTOCOL_VERSION,
        pid: std::process::id(),
        started_at_ms: state.started_at_ms,
        gui_pid: state.attached_gui_pid(),
        has_active_call: state.has_active_call.load(Ordering::Acquire),
        unread_count: state.presence.unread_count(),
        connection_state: state.presence.connection_state(),
    })
}

async fn fetch_json_best_effort(state: &DaemonIpcState, path: &str, default_val: Value) -> Value {
    let settings = state.load_desktop_settings();
    if settings.server.on_device {
        let Some(core) = state.core.current() else {
            return default_val;
        };
        match core.request("GET", path, None, Body::new()).await {
            Ok(res) if (200..300).contains(&res.status) => {
                serde_json::from_slice(&res.body).unwrap_or(default_val)
            }
            _ => default_val,
        }
    } else {
        let base = settings.server.server_url.trim().trim_end_matches('/');
        if base.is_empty() {
            return default_val;
        }
        let mut req = state.http_client.get(format!("{base}{path}"));
        if !settings.server.token.trim().is_empty() {
            req = req.bearer_auth(settings.server.token.trim());
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                resp.json::<Value>().await.unwrap_or(default_val)
            }
            _ => default_val,
        }
    }
}

async fn handle_bootstrap(State(state): State<DaemonIpcState>) -> Json<DaemonBootstrapDto> {
    let settings = state.load_desktop_settings();
    let (status, threads, labels, core_prefs) = tokio::join!(
        fetch_json_best_effort(&state, "/api/status", json!({ "state": "starting" })),
        fetch_json_best_effort(&state, "/api/threads", json!([])),
        fetch_json_best_effort(&state, "/api/labels", json!([])),
        fetch_json_best_effort(&state, "/api/prefs", json!({})),
    );
    let relay_status = state.relay.get_status().ok();
    let scheduled = state.scheduler.scheduled_list();
    let reminders = state.scheduler.reminders_list();
    let lock_state = state
        .lock_state
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();

    Json(DaemonBootstrapDto {
        settings: (*settings).clone(),
        status,
        threads,
        labels,
        core_prefs,
        relay_status,
        scheduled,
        reminders,
        lock_state,
        unread_count: state.presence.unread_count(),
        connection_state: state.presence.connection_state(),
    })
}

struct GuiConnectionGuard {
    state: DaemonIpcState,
    registered_pid: Arc<AtomicU32>,
}

impl Drop for GuiConnectionGuard {
    fn drop(&mut self) {
        let my_pid = self.registered_pid.load(Ordering::Acquire);
        if my_pid != 0 {
            let _ = self.state.gui_pid.compare_exchange(
                my_pid,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        } else {
            self.state.gui_pid.store(0, Ordering::Release);
        }
        // Crash-safe reset so desktop notifications & unread alerts resume immediately.
        self.state.presence.set_window_focused(false);
        self.state.presence.set_active(None, None);
        self.state.has_active_call.store(false, Ordering::Release);
    }
}

async fn handle_daemon_ws(State(state): State<DaemonIpcState>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| run_daemon_ws(socket, state))
}

/// The current session status as the core's own `status` event.
async fn status_push(state: &DaemonIpcState) -> Option<String> {
    let status = fetch_json_best_effort(state, "/api/status", Value::Null).await;
    status.is_object().then(|| {
        serde_json::to_string(&DaemonPush::ZaloRaw {
            raw: json!({ "type": "status", "status": status }).to_string(),
        })
        .unwrap_or_default()
    })
}

async fn run_daemon_ws(mut socket: WebSocket, state: DaemonIpcState) {
    let registered_pid = Arc::new(AtomicU32::new(0));
    let _guard = GuiConnectionGuard {
        state: state.clone(),
        registered_pid: Arc::clone(&registered_pid),
    };

    let mut event_rx = state.event_tx.subscribe();
    let mut push_rx = state.push_tx.subscribe();
    let mut shutdown_rx = state.shutdown_rx.clone();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(WS_HEARTBEAT_SECS));
    heartbeat.tick().await;

    // A status change between the GUI's bootstrap request and the subscription above reached
    // nobody (a login often finishes right then): tell the GUI where the session is now.
    if let Some(text) = status_push(&state).await {
        if socket.send(Message::Text(text.into())).await.is_err() {
            return;
        }
    }

    loop {
        tokio::select! {
            ev = event_rx.recv() => {
                match ev {
                    Ok(backend_ev) => {
                        let push = match backend_ev {
                            BackendEvent::ZaloRaw(raw) => Some(DaemonPush::ZaloRaw { raw }),
                            BackendEvent::RelayStatusChanged(status) => Some(DaemonPush::RelayStatus { status }),
                            BackendEvent::IncomingCallWake { call_id, caller_name, video } => {
                                Some(DaemonPush::IncomingCallWake { call_id, caller_name, video })
                            }
                            BackendEvent::Toast(message) => Some(DaemonPush::Toast { message }),
                            BackendEvent::CallVideoFrameReady
                            | BackendEvent::TrayAction(_)
                            | BackendEvent::ActivateWindow { .. }
                            | BackendEvent::SettingsSynced(_)
                            | BackendEvent::DaemonQuit
                            | BackendEvent::DaemonDisconnected
                            | BackendEvent::DaemonReconnected => None,
                        };
                        if let Some(msg) = push {
                            if let Ok(text) = serde_json::to_string(&msg) {
                                if socket.send(Message::Text(text.into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(
                            "Daemon IPC event broadcast lagged by {skipped} events; requesting GUI resync"
                        );
                        if let Ok(text) = serde_json::to_string(&DaemonPush::ZaloRaw {
                            raw: r#"{"type":"threads"}"#.to_string(),
                        }) {
                            if socket.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                        // The skipped events may have held a status change.
                        if let Some(text) = status_push(&state).await {
                            if socket.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            push = push_rx.recv() => {
                match push {
                    Ok(msg) => {
                        if let Ok(text) = serde_json::to_string(&msg) {
                            if socket.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(
                            "Daemon IPC event broadcast lagged by {skipped} events; requesting GUI resync"
                        );
                        if let Ok(text) = serde_json::to_string(&DaemonPush::ZaloRaw {
                            raw: r#"{"type":"threads"}"#.to_string(),
                        }) {
                            if socket.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(gui_msg) = serde_json::from_str::<GuiPush>(&text) {
                            handle_gui_push(&state, &registered_pid, gui_msg).await;
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
            _ = heartbeat.tick() => {
                if socket.send(Message::Ping(Bytes::new())).await.is_err() {
                    break;
                }
            }
            _ = shutdown_rx.changed() => {
                let _ = socket.send(Message::Close(Some(CloseFrame {
                    code: 1001,
                    reason: "Daemon shutting down".into(),
                }))).await;
                break;
            }
        }
    }
}

async fn handle_gui_push(state: &DaemonIpcState, registered_pid: &AtomicU32, msg: GuiPush) {
    match msg {
        GuiPush::RegisterGui { pid } => {
            registered_pid.store(pid, Ordering::Release);
            state.gui_pid.store(pid, Ordering::Release);
        }
        GuiPush::Presence { focused, kind, id } => {
            state.presence.set_window_focused(focused);
            state.presence.set_active(kind.clone(), id.clone());
            if let Some(core) = state.core.current() {
                let body = json!({ "kind": kind, "id": id });
                if let Ok(bytes) = serde_json::to_vec(&body) {
                    let _ = core
                        .request(
                            "PUT",
                            "/api/presence",
                            Some("application/json"),
                            Body::from(bytes),
                        )
                        .await;
                }
            }
        }
        GuiPush::ActivityPing { at_ms } => {
            if let Ok(mut guard) = state.lock_state.write() {
                guard.last_activity_ms = at_ms;
            }
        }
        GuiPush::CallActive { active } => {
            state.has_active_call.store(active, Ordering::Release);
        }
    }
}

async fn handle_get_settings(State(state): State<DaemonIpcState>) -> Json<DesktopSettings> {
    Json((*state.load_desktop_settings()).clone())
}

async fn handle_put_settings(
    State(state): State<DaemonIpcState>,
    Json(incoming): Json<DesktopSettings>,
) -> Response {
    let prev = state.load_desktop_settings();
    let val = match serde_json::to_value(&incoming) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("Invalid settings payload: {e}") })),
            )
                .into_response();
        }
    };
    if let Err(err) = state.settings.save(val) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err })),
        )
            .into_response();
    }
    if prev.autostart != incoming.autostart || prev.start_minimized != incoming.start_minimized {
        let _ = apply_autostart(incoming.autostart, incoming.start_minimized);
    }
    state.push_to_gui(DaemonPush::SettingsChanged {
        settings: incoming.clone(),
    });
    Json(incoming).into_response()
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenWindowBody {
    wake_call_id: Option<String>,
}

async fn handle_open_window(
    State(state): State<DaemonIpcState>,
    body: Option<Json<OpenWindowBody>>,
) -> Json<Value> {
    let wake_call_id = body.and_then(|Json(b)| b.wake_call_id);
    let _ = state.cmd_tx.send(DaemonCommand::OpenWindow { wake_call_id });
    Json(json!({ "ok": true, "guiPid": state.attached_gui_pid() }))
}

async fn handle_quit(State(state): State<DaemonIpcState>) -> Json<Value> {
    let _ = state.cmd_tx.send(DaemonCommand::Quit);
    Json(json!({ "ok": true }))
}

async fn handle_core_restart(State(state): State<DaemonIpcState>) -> Response {
    let core = Arc::clone(&state.core);
    let res = tokio::task::spawn_blocking(move || core.restart())
        .await
        .unwrap_or_else(|e| Err(format!("Restart task failed: {e}")));
    match res {
        Ok(started) => Json(json!({ "ok": true, "started": started })).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err })),
        )
            .into_response(),
    }
}

async fn handle_startup_log(State(state): State<DaemonIpcState>) -> String {
    state.core.get_startup_log()
}

async fn handle_scheduled_list(State(state): State<DaemonIpcState>) -> Json<Value> {
    Json(state.scheduler.scheduled_list())
}

async fn handle_scheduled_add(
    State(state): State<DaemonIpcState>,
    Json(item): Json<Value>,
) -> Response {
    match state.scheduler.scheduled_add(item) {
        Ok(added) => Json(added).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

async fn handle_scheduled_remove(
    State(state): State<DaemonIpcState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.scheduler.scheduled_remove(&id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

async fn handle_reminders_list(State(state): State<DaemonIpcState>) -> Json<Value> {
    Json(state.scheduler.reminders_list())
}

async fn handle_reminders_add(
    State(state): State<DaemonIpcState>,
    Json(item): Json<Value>,
) -> Response {
    match state.scheduler.reminders_add(item) {
        Ok(added) => Json(added).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

async fn handle_reminders_remove(
    State(state): State<DaemonIpcState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.scheduler.reminders_remove(&id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

async fn handle_relay_status(State(state): State<DaemonIpcState>) -> Response {
    match state.relay.get_status() {
        Ok(status) => Json(status).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelayConfigureBody {
    enabled: bool,
    host: Option<String>,
    port: Option<u16>,
    custom_url: Option<String>,
    regenerate_token: Option<bool>,
}

async fn handle_relay_configure(
    State(state): State<DaemonIpcState>,
    Json(body): Json<RelayConfigureBody>,
) -> Response {
    match state
        .relay
        .configure(
            body.enabled,
            body.host,
            body.port,
            body.custom_url,
            body.regenerate_token,
        )
        .await
    {
        Ok(status) => {
            let _ = state
                .event_tx
                .send(BackendEvent::RelayStatusChanged(status.clone()));
            Json(status).into_response()
        }
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

async fn handle_relay_qr(
    State(state): State<DaemonIpcState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let url = params.get("url").map(String::as_str).unwrap_or("");
    match state.relay.get_qr(url) {
        Ok(qr) => Json(qr).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupBody {
    password: String,
    path: String,
}

async fn handle_backup_export(
    State(state): State<DaemonIpcState>,
    Json(body): Json<BackupBody>,
) -> Response {
    let core = Arc::clone(&state.core);
    let res = tokio::task::spawn_blocking(move || {
        backup::export_backup(&core, &body.password, Path::new(&body.path))
    })
    .await
    .unwrap_or_else(|e| Err(format!("Backup export task failed: {e}")));
    match res {
        Ok(saved_path) => Json(json!({ "path": saved_path })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

async fn handle_backup_restore(
    State(state): State<DaemonIpcState>,
    Json(body): Json<BackupBody>,
) -> Response {
    let core = Arc::clone(&state.core);
    let scheduler = Arc::clone(&state.scheduler);
    let res = tokio::task::spawn_blocking(move || {
        backup::restore_backup(&core, Some(&scheduler), &body.password, Path::new(&body.path))
    })
    .await
    .unwrap_or_else(|e| Err(format!("Backup restore task failed: {e}")));
    match res {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportChatBody {
    kind: String,
    id: String,
    thread_name: String,
    format: String,
    dest_path: String,
}

async fn handle_export_chat(
    State(state): State<DaemonIpcState>,
    Json(body): Json<ExportChatBody>,
) -> Response {
    match export::export_chat(
        &state.core,
        &body.kind,
        &body.id,
        &body.thread_name,
        &body.format,
        Path::new(&body.dest_path),
    )
    .await
    {
        Ok(saved_path) => Json(json!({ "path": saved_path })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadLocalFileBody {
    endpoint: String,
    content_type: String,
    file_path: String,
}

async fn handle_upload_local_file(
    State(state): State<DaemonIpcState>,
    Json(body): Json<UploadLocalFileBody>,
) -> Response {
    let file_path = PathBuf::from(&body.file_path);
    let effective_endpoint =
        maybe_append_image_dimensions(&body.endpoint, &body.content_type, &file_path);
    let settings = state.load_desktop_settings();

    if settings.server.on_device {
        match state
            .core
            .request_file(
                "POST",
                &effective_endpoint,
                Some(&body.content_type),
                &file_path,
            )
            .await
        {
            Ok(res) => {
                let status = StatusCode::from_u16(res.status)
                    .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                let mut builder = Response::builder().status(status);
                if !res.content_type.is_empty() {
                    if let Ok(val) = HeaderValue::from_str(&res.content_type) {
                        builder = builder.header(header::CONTENT_TYPE, val);
                    }
                }
                builder
                    .body(axum::body::Body::from(res.body))
                    .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
            }
            Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
        }
    } else {
        let bytes = match tokio::fs::read(&file_path).await {
            Ok(b) => Bytes::from(b),
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("Failed to read file: {e}") })),
                )
                    .into_response();
            }
        };
        let uri = match effective_endpoint.parse::<Uri>() {
            Ok(u) => u,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("Invalid upload endpoint: {e}") })),
                )
                    .into_response();
            }
        };
        let mut headers = HeaderMap::new();
        if let Ok(val) = HeaderValue::from_str(&body.content_type) {
            headers.insert(header::CONTENT_TYPE, val);
        }
        proxy_remote_http(
            &state.http_client,
            &settings.server,
            Method::POST,
            uri,
            headers,
            bytes,
        )
        .await
    }
}

async fn handle_storage_breakdown(State(state): State<DaemonIpcState>) -> Json<StorageBreakdown> {
    let root = state.root_dir.clone();
    let cache = Arc::clone(&state.media_cache);
    let breakdown = tokio::task::spawn_blocking(move || compute_storage_breakdown(&root, &cache))
        .await
        .unwrap_or_default();
    Json(breakdown)
}

async fn handle_cache_clear(State(state): State<DaemonIpcState>) -> Response {
    let root = state.root_dir.clone();
    let cache = Arc::clone(&state.media_cache);
    let res = tokio::task::spawn_blocking(move || {
        let freed = cache.clear_all()?;
        let breakdown = compute_storage_breakdown(&root, &cache);
        Ok::<_, String>((freed, breakdown))
    })
    .await
    .unwrap_or_else(|e| Err(format!("Cache clear task failed: {e}")));
    match res {
        Ok((freed, breakdown)) => Json(json!({
            "freedBytes": freed,
            "breakdown": breakdown,
        }))
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err })),
        )
            .into_response(),
    }
}

async fn handle_get_lock_state(State(state): State<DaemonIpcState>) -> Json<AppLockState> {
    let snap = state
        .lock_state
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    Json(snap)
}

async fn handle_put_lock_state(
    State(state): State<DaemonIpcState>,
    Json(next): Json<AppLockState>,
) -> Json<AppLockState> {
    if let Ok(mut guard) = state.lock_state.write() {
        *guard = next.clone();
    }
    Json(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::SinkExt;
    use std::time::{SystemTime, UNIX_EPOCH};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::Message as ClientWsMessage;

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

    async fn spawn_test_ipc(
        dir: &Path,
    ) -> (DaemonIpcHandle, mpsc::UnboundedReceiver<DaemonCommand>) {
        let settings = Arc::new(SettingsStore::open(dir));
        let core = Arc::new(CoreManager::new(dir.to_path_buf(), Arc::clone(&settings)));
        let _ = core.start();
        let relay = Arc::new(RelayManager::new(Arc::clone(&core), Arc::clone(&settings)));
        let scheduler = Arc::new(SchedulerStore::open(dir));
        let presence = Arc::new(PresenceState::new());
        let http_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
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
            http_client,
            event_tx,
            cmd_tx,
        )
        .await
        .expect("start_daemon_ipc should succeed");
        (handle, cmd_rx)
    }

    #[test]
    fn daemon_lock_write_read_and_remove_if_owned() {
        let dir = temp_dir("zalo-daemon-lock");
        let lock_a = DaemonLock {
            protocol_version: DAEMON_PROTOCOL_VERSION,
            pid: 1111,
            port: 54321,
            token: generate_ipc_token(),
            started_at_ms: 1_700_000_000_000,
        };
        assert_eq!(lock_a.token.len(), 64);

        write_daemon_lock(&dir, &lock_a).unwrap();
        assert_eq!(read_daemon_lock(&dir), Some(lock_a.clone()));

        // A different PID/token must NOT remove lock_a.
        remove_daemon_lock_if_owned(&dir, 9999, &lock_a.token);
        assert!(read_daemon_lock(&dir).is_some());
        remove_daemon_lock_if_owned(&dir, lock_a.pid, "wrong-token");
        assert!(read_daemon_lock(&dir).is_some());

        // Matching owner removes it cleanly.
        remove_daemon_lock_if_owned(&dir, lock_a.pid, &lock_a.token);
        assert!(read_daemon_lock(&dir).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ipc_rejects_missing_wrong_token_and_browser_origin() {
        let dir = temp_dir("zalo-daemon-auth");
        let (handle, _cmd_rx) = spawn_test_ipc(&dir).await;
        let base = handle.lock.http_base_url();
        let token = handle.lock.token.clone();
        let client = reqwest::Client::new();

        // Missing token -> 401
        let r = client.get(format!("{base}/daemon/health")).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

        // Wrong token -> 401
        let r = client
            .get(format!("{base}/daemon/health"))
            .bearer_auth("deadbeef")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

        // Query-string token alone must NOT work (header-only strict Bearer!) -> 401
        let r = client
            .get(format!("{base}/daemon/health?token={token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

        // Browser Origin header -> 403 even with valid Bearer token
        let r = client
            .get(format!("{base}/daemon/health"))
            .bearer_auth(&token)
            .header("Origin", "https://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);

        // Valid Bearer token without Origin -> 200
        let r = client
            .get(format!("{base}/daemon/health"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let health: DaemonHealthDto = r.json().await.unwrap();
        assert_eq!(health.protocol_version, DAEMON_PROTOCOL_VERSION);
        assert_eq!(health.pid, std::process::id());

        handle.state.core.stop().unwrap();
        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ipc_bootstrap_settings_lock_state_scheduler_and_quit_roundtrip() {
        let dir = temp_dir("zalo-daemon-routes");
        let (handle, mut cmd_rx) = spawn_test_ipc(&dir).await;
        let base = handle.lock.http_base_url();
        let token = handle.lock.token.clone();
        let client = reqwest::Client::new();

        // Bootstrap snapshot in one round-trip
        let boot: DaemonBootstrapDto = client
            .get(format!("{base}/daemon/bootstrap"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(boot.status.is_object());
        assert!(boot.threads.is_array() || boot.threads.is_object());

        // Settings update persists
        let mut s = boot.settings;
        s.start_minimized = true;
        s.notification_sound = false;
        let saved: DesktopSettings = client
            .put(format!("{base}/daemon/settings"))
            .bearer_auth(&token)
            .json(&s)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(saved.start_minimized);
        assert!(!saved.notification_sound);

        // Lock state round-trip
        let next_lock = AppLockState {
            explicitly_locked: true,
            ever_unlocked: true,
            last_activity_ms: 123_456,
        };
        let got_lock: AppLockState = client
            .put(format!("{base}/daemon/lock-state"))
            .bearer_auth(&token)
            .json(&next_lock)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(got_lock, next_lock);

        // Scheduled add + list + remove
        let added: Value = client
            .post(format!("{base}/daemon/scheduled"))
            .bearer_auth(&token)
            .json(&json!({ "id": "sched-1", "text": "hello", "sendAt": 9_999_999_999_999i64 }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(added["id"], "sched-1");
        let del = client
            .delete(format!("{base}/daemon/scheduled/sched-1"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(del.status(), StatusCode::OK);

        // Quit triggers DaemonCommand::Quit
        let quit_res = client
            .post(format!("{base}/daemon/quit"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(quit_res.status(), StatusCode::OK);
        assert_eq!(cmd_rx.recv().await, Some(DaemonCommand::Quit));

        handle.state.core.stop().unwrap();
        handle.shutdown().await;
        assert!(read_daemon_lock(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ipc_ws_relays_events_and_resets_presence_on_disconnect() {
        let dir = temp_dir("zalo-daemon-ws");
        let (handle, _cmd_rx) = spawn_test_ipc(&dir).await;
        let ws_url = handle.lock.ws_url("/daemon/ws");
        let mut req = ws_url.into_client_request().unwrap();
        req.headers_mut().insert(
            "Authorization",
            tokio_tungstenite::tungstenite::http::HeaderValue::from_str(&format!(
                "Bearer {}",
                handle.lock.token
            ))
            .unwrap(),
        );

        let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();

        // The current session status comes first, so a change missed before connecting is caught up.
        let frame = tokio::time::timeout(Duration::from_secs(2), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let DaemonPush::ZaloRaw { raw } = serde_json::from_str(&frame.into_text().unwrap()).unwrap()
        else {
            panic!("expected the session status first");
        };
        let raw: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(raw["type"], "status");
        assert!(raw["status"]["state"].is_string(), "{raw}");

        // Register GUI PID & active presence
        ws.send(ClientWsMessage::Text(
            serde_json::to_string(&GuiPush::RegisterGui { pid: 4242 })
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
        ws.send(ClientWsMessage::Text(
            serde_json::to_string(&GuiPush::Presence {
                focused: true,
                kind: Some("user".to_string()),
                id: Some("u-123".to_string()),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

        // Give server a moment to process GUI frames
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(handle.state.attached_gui_pid(), Some(4242));
        assert!(handle.state.presence.is_window_focused());
        assert_eq!(
            handle.state.presence.active(),
            Some(("user".to_string(), "u-123".to_string()))
        );

        // Broadcast a BackendEvent::Toast and verify GUI receives it over /daemon/ws
        let _ = handle.state.event_tx.send(BackendEvent::Toast("ping".to_string()));
        let frame = tokio::time::timeout(Duration::from_secs(2), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let text = frame.into_text().unwrap();
        let parsed: DaemonPush = serde_json::from_str(&text).unwrap();
        assert!(matches!(parsed, DaemonPush::Toast { message } if message == "ping"));

        // Close WS and verify crash-safe reset of gui_pid & presence
        drop(ws);
        for _ in 0..20 {
            if handle.state.attached_gui_pid().is_none()
                && !handle.state.presence.is_window_focused()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(handle.state.attached_gui_pid(), None);
        assert!(!handle.state.presence.is_window_focused());
        assert_eq!(handle.state.presence.active(), None);

        handle.state.core.stop().unwrap();
        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
