//! Built-in Android Relay Server sharing the in-process `EmbeddedCore`.
//!
//! Disabled by default. When enabled, binds an Axum HTTP + WebSocket server on
//! `(host, port)` (e.g. `0.0.0.0:3000`) with constant-time Bearer/query token
//! authentication, proxying `/api/*` (up to 100 MiB uploads), `/ws` (events),
//! and `/ws/call-audio` (binary call media) directly to the in-process
//! `EmbeddedCore` while generating a `zalom3ui://connect` pairing URI and SVG QR.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::header::{self, HeaderValue};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::{Json, Router};
use futures_util::StreamExt;
use qrcode::render::svg;
use qrcode::QrCode;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::json;
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use url::form_urlencoded;
use zalo_server::embedded::{AudioPoll, Body, EventPoll};

use crate::backend::core_manager::CoreManager;
use crate::backend::settings_store::{RelayConfig, SettingsStore};

const MAX_RELAY_BODY_BYTES: usize = 100 * 1024 * 1024; // 100 MiB
const WS_HEARTBEAT_SECS: u64 = 30;

/// A candidate URL where an Android client can reach this desktop relay.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RelayUrlDto {
    pub label: String,
    pub url: String,
}

/// Pairing URI and crisp SVG QR code returned by `relay_get_qr`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RelayQrDto {
    pub pairing_uri: String,
    pub qr_svg: String,
}

/// Complete live relay status returned by `relay_get_status` and `relay_configure`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayStatusDto {
    pub enabled: bool,
    pub running: bool,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub custom_url: Option<String>,
    pub token: String,
    pub urls: Vec<RelayUrlDto>,
    pub selected_url: String,
    pub pairing_uri: String,
    pub qr_svg: String,
    pub connected_clients: usize,
    pub error: Option<String>,
}

#[derive(Clone)]
struct RelayAppState {
    core_mgr: Arc<CoreManager>,
    token: Arc<str>,
    host: Arc<str>,
    connected_clients: Arc<AtomicUsize>,
    shutdown_rx: watch::Receiver<bool>,
}

struct ActiveRelayServer {
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
    bound_addr: SocketAddr,
}

struct RelayRuntime {
    server: Option<ActiveRelayServer>,
    last_error: Option<String>,
}

/// Manages the lifecycle and configuration of the built-in Android Relay Server.
pub struct RelayManager {
    core_mgr: Arc<CoreManager>,
    settings: Arc<SettingsStore>,
    runtime: Mutex<RelayRuntime>,
    connected_clients: Arc<AtomicUsize>,
}

impl RelayManager {
    pub fn new(core_mgr: Arc<CoreManager>, settings: Arc<SettingsStore>) -> Self {
        Self {
            core_mgr,
            settings,
            runtime: Mutex::new(RelayRuntime {
                server: None,
                last_error: None,
            }),
            connected_clients: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Starts the relay automatically if persisted settings have `relayConfig.enabled == true`.
    pub async fn maybe_autostart(&self) {
        let cfg = self.settings.relay_config();
        if cfg.enabled {
            let _ = self
                .configure(true, Some(cfg.host), Some(cfg.port), cfg.custom_url, Some(false))
                .await;
        }
    }

    /// Starts, restarts or stops the relay after the settings were replaced by others.
    pub async fn follow_settings(&self) {
        let cfg = self.settings.relay_config();
        let applied =
            self.configure(cfg.enabled, Some(cfg.host), Some(cfg.port), cfg.custom_url, Some(false)).await;
        if let Err(err) = applied {
            tracing::warn!("The Android Relay doesn't follow the settings: {err}");
        }
    }

    /// Returns the live status of the relay server, including detected URLs and QR SVG.
    pub fn get_status(&self) -> Result<RelayStatusDto, String> {
        let cfg = self.settings.relay_config();
        let (running, bound_port, error) = {
            let guard = self
                .runtime
                .lock()
                .map_err(|_| "Relay runtime lock poisoned".to_string())?;
            match &guard.server {
                Some(srv) if !srv.task.is_finished() => {
                    (true, srv.bound_addr.port(), guard.last_error.clone())
                }
                _ => (false, cfg.port, guard.last_error.clone()),
            }
        };

        let display_port = if running { bound_port } else { cfg.port };
        let urls = detect_relay_urls(display_port, cfg.custom_url.as_deref());
        let selected_url = urls
            .first()
            .map(|u| u.url.clone())
            .unwrap_or_else(|| format!("http://127.0.0.1:{display_port}"));

        let (pairing_uri, qr_svg) = if !cfg.token.is_empty() {
            let qr = build_pairing_qr(&selected_url, &cfg.token)?;
            (qr.pairing_uri, qr.qr_svg)
        } else {
            (String::new(), String::new())
        };

        Ok(RelayStatusDto {
            enabled: cfg.enabled,
            running,
            host: cfg.host,
            port: display_port,
            custom_url: cfg.custom_url,
            token: cfg.token,
            urls,
            selected_url,
            pairing_uri,
            qr_svg,
            connected_clients: self.connected_clients.load(Ordering::Relaxed),
            error,
        })
    }

    /// Generates a pairing URI and SVG QR for a specific URL using the current relay token.
    pub fn get_qr(&self, url: &str) -> Result<RelayQrDto, String> {
        let mut cfg = self.settings.relay_config();
        if cfg.token.is_empty() {
            cfg.token = generate_relay_token();
            self.settings.set_relay_config(&cfg)?;
        }
        build_pairing_qr(url, &cfg.token)
    }

    /// Updates relay configuration, starts or stops the Axum listener, and returns updated status.
    pub async fn configure(
        &self,
        enabled: bool,
        host: Option<String>,
        port: Option<u16>,
        custom_url: Option<String>,
        regenerate_token: Option<bool>,
    ) -> Result<RelayStatusDto, String> {
        let mut cfg = self.settings.relay_config();
        cfg.enabled = enabled;
        if let Some(h) = host {
            let trimmed = h.trim();
            if !trimmed.is_empty() {
                cfg.host = trimmed.to_string();
            }
        }
        if let Some(p) = port {
            cfg.port = p;
        }
        if let Some(custom) = custom_url {
            let trimmed = custom.trim();
            if trimmed.is_empty() {
                cfg.custom_url = None;
            } else {
                cfg.custom_url = Some(trimmed.trim_end_matches('/').to_string());
            }
        }
        if regenerate_token.unwrap_or(false) || (enabled && cfg.token.is_empty()) {
            cfg.token = generate_relay_token();
        }

        self.settings.set_relay_config(&cfg)?;
        self.stop_server().await?;

        if enabled {
            if let Err(err) = self.start_server(&cfg).await {
                if let Ok(mut guard) = self.runtime.lock() {
                    guard.last_error = Some(err);
                }
            } else if let Ok(mut guard) = self.runtime.lock() {
                guard.last_error = None;
            }
        } else if let Ok(mut guard) = self.runtime.lock() {
            guard.last_error = None;
        }

        self.get_status()
    }

    /// Stops any running relay HTTP/WS server cleanly.
    pub async fn stop_server(&self) -> Result<(), String> {
        let prev = {
            let mut guard = self
                .runtime
                .lock()
                .map_err(|_| "Relay runtime lock poisoned".to_string())?;
            guard.server.take()
        };
        if let Some(srv) = prev {
            let _ = srv.shutdown_tx.send(true);
            let _ = tokio::time::timeout(Duration::from_secs(3), srv.task).await;
            self.core_mgr.log_line("Android Relay server stopped.");
        }
        Ok(())
    }

    async fn start_server(&self, cfg: &RelayConfig) -> Result<(), String> {
        let bind_addr = format!("{}:{}", cfg.host, cfg.port);
        let listener = TcpListener::bind(&bind_addr)
            .await
            .map_err(|e| format!("Failed to bind Android Relay on {bind_addr}: {e}"))?;
        let bound_addr = listener
            .local_addr()
            .map_err(|e| format!("Failed to inspect relay socket address: {e}"))?;

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let state = RelayAppState {
            core_mgr: Arc::clone(&self.core_mgr),
            token: Arc::from(cfg.token.as_str()),
            host: Arc::from(cfg.host.as_str()),
            connected_clients: Arc::clone(&self.connected_clients),
            shutdown_rx: shutdown_rx.clone(),
        };

        let router = build_relay_router(state);
        let mut shutdown_wait = shutdown_rx;
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_wait.wait_for(|&v| v).await;
                })
                .await;
        });

        self.core_mgr
            .log_line(format!("Android Relay listening on http://{bound_addr}"));

        let mut guard = self
            .runtime
            .lock()
            .map_err(|_| "Relay runtime lock poisoned".to_string())?;
        guard.server = Some(ActiveRelayServer {
            shutdown_tx,
            task,
            bound_addr,
        });
        Ok(())
    }
}

/// Generates a cryptographically random 48-character lowercase hex token (24 bytes).
pub fn generate_relay_token() -> String {
    let mut bytes = [0u8; 24];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Builds a `zalom3ui://connect?url=<encoded>&token=<token>` URI and crisp SVG QR code.
pub fn build_pairing_qr(url: &str, token: &str) -> Result<RelayQrDto, String> {
    let encoded_url: String = form_urlencoded::byte_serialize(url.trim().as_bytes()).collect();
    let encoded_token: String = form_urlencoded::byte_serialize(token.trim().as_bytes()).collect();
    let pairing_uri = format!("zalom3ui://connect?url={encoded_url}&token={encoded_token}");

    let code = QrCode::new(pairing_uri.as_bytes())
        .map_err(|e| format!("Failed to generate QR code: {e}"))?;
    let qr_svg = code
        .render::<svg::Color>()
        .min_dimensions(220, 220)
        .dark_color(svg::Color("#111318"))
        .light_color(svg::Color("#ffffff"))
        .build();

    Ok(RelayQrDto {
        pairing_uri,
        qr_svg,
    })
}

/// Returns `true` if `ip` lies in the Tailscale CGNAT range `100.64.0.0/10`.
pub fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (octets[1] & 0b1100_0000) == 64
}

/// Returns `true` if `host` refers to loopback (`127.0.0.1`, `::1`, `localhost`).
pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h == "localhost" || h == "127.0.0.1" || h == "::1" || h == "[::1]"
}

fn probe_udp_local_ipv4(target: &str) -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect(target).ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_unspecified() => Some(v4),
        _ => None,
    }
}

/// Detects reachable URLs for this desktop relay (custom URL, Tailscale IP, LAN IP, localhost).
pub fn detect_relay_urls(port: u16, custom_url: Option<&str>) -> Vec<RelayUrlDto> {
    let mut urls: Vec<RelayUrlDto> = Vec::new();
    let mut seen: Vec<String> = Vec::new();

    let mut push_unique = |label: &str, url: String| {
        if !seen.contains(&url) {
            seen.push(url.clone());
            urls.push(RelayUrlDto {
                label: label.to_string(),
                url,
            });
        }
    };

    if let Some(custom) = custom_url {
        let trimmed = custom.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            push_unique("Custom URL", trimmed.to_string());
        }
    }

    // Probe Tailscale MagicDNS/CGNAT route (100.100.100.100:80).
    if let Some(ts_ip) = probe_udp_local_ipv4("100.100.100.100:80") {
        if is_tailscale_ipv4(ts_ip) {
            push_unique("Tailscale", format!("http://{ts_ip}:{port}"));
        }
    }

    // Probe primary outbound LAN interface via UDP socket connect (no packets sent).
    for probe in ["1.1.1.1:80", "8.8.8.8:80", "192.168.1.1:80", "10.0.0.1:80"] {
        if let Some(ip) = probe_udp_local_ipv4(probe) {
            if is_tailscale_ipv4(ip) {
                push_unique("Tailscale", format!("http://{ip}:{port}"));
            } else {
                push_unique("Local Network (LAN)", format!("http://{ip}:{port}"));
            }
        }
    }

    push_unique("This PC (Localhost)", format!("http://127.0.0.1:{port}"));
    urls
}

/// Strict constant-time Bearer token check used by local daemon IPC.
/// Rejects empty expected tokens and ignores query parameters (header-only).
pub fn verify_strict_bearer_token(expected_token: &str, auth_header: Option<&str>) -> bool {
    if expected_token.is_empty() {
        return false;
    }
    let Some(header_val) = auth_header else {
        return false;
    };
    let trimmed = header_val.trim();
    if trimmed.len() <= 7 || !trimmed[..7].eq_ignore_ascii_case("bearer ") {
        return false;
    }
    let expected_bytes = expected_token.as_bytes();
    let candidate = trimmed[7..].trim().as_bytes();
    candidate.len() == expected_bytes.len() && bool::from(candidate.ct_eq(expected_bytes))
}

/// Constant-time token verification checking `Authorization: Bearer <token>` or `?token=<token>`.
pub fn verify_relay_auth(
    expected_token: &str,
    bind_host: &str,
    auth_header: Option<&str>,
    raw_query: Option<&str>,
) -> bool {
    if expected_token.is_empty() {
        return is_loopback_host(bind_host);
    }

    if verify_strict_bearer_token(expected_token, auth_header) {
        return true;
    }

    let expected_bytes = expected_token.as_bytes();
    if let Some(query) = raw_query {
        for (k, v) in form_urlencoded::parse(query.as_bytes()) {
            if k == "token" {
                let candidate = v.as_bytes();
                if candidate.len() == expected_bytes.len()
                    && bool::from(candidate.ct_eq(expected_bytes))
                {
                    return true;
                }
            }
        }
    }

    false
}

/// Strips the `token` query parameter before forwarding requests to `EmbeddedCore`.
fn strip_token_query(path: &str, raw_query: Option<&str>) -> String {
    let Some(query) = raw_query else {
        return path.to_string();
    };
    let kept: Vec<(String, String)> = form_urlencoded::parse(query.as_bytes())
        .filter(|(k, _)| k != "token")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if kept.is_empty() {
        return path.to_string();
    }
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in kept {
        ser.append_pair(&k, &v);
    }
    format!("{path}?{}", ser.finish())
}

fn build_relay_router(state: RelayAppState) -> Router {
    Router::new()
        .route("/api", any(proxy_api))
        .route("/api/{*rest}", any(proxy_api))
        .route("/ws", get(proxy_ws_events))
        .route("/ws/call-audio", get(proxy_ws_call_audio))
        .layer(DefaultBodyLimit::max(MAX_RELAY_BODY_BYTES))
        .layer(middleware::from_fn_with_state(state.clone(), relay_auth_middleware))
        .with_state(state)
}

async fn relay_auth_middleware(
    State(state): State<RelayAppState>,
    req: Request,
    next: Next,
) -> Response {
    let auth_header = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let query = req.uri().query();

    if !verify_relay_auth(&state.token, &state.host, auth_header, query) {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Unauthorized" }))).into_response();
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

/// Forwards an HTTP `/api/*` request directly into the in-process `EmbeddedCore`.
pub(crate) async fn proxy_core_api(
    core_mgr: &CoreManager,
    method: axum::http::Method,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Response {
    let Some(core) = core_mgr.current() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "Embedded core is not running" })),
        )
            .into_response();
    };

    let path_and_query = strip_token_query(uri.path(), uri.query());
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());

    match core
        .request(method.as_str(), &path_and_query, content_type, Body::from(body))
        .await
    {
        Ok(res) => {
            let status = StatusCode::from_u16(res.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            let mut resp = Response::builder().status(status);
            if !res.content_type.is_empty() {
                if let Ok(val) = HeaderValue::from_str(&res.content_type) {
                    resp = resp.header(header::CONTENT_TYPE, val);
                }
            }
            resp.body(axum::body::Body::from(res.body))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

async fn proxy_api(
    State(state): State<RelayAppState>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Response {
    proxy_core_api(&state.core_mgr, method, uri, headers, body).await
}

struct ClientCountGuard(Arc<AtomicUsize>);

impl ClientCountGuard {
    fn new(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter)
    }
}

impl Drop for ClientCountGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

async fn proxy_ws_events(State(state): State<RelayAppState>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| handle_ws_events(socket, state))
}

async fn handle_ws_events(socket: WebSocket, state: RelayAppState) {
    let _guard = ClientCountGuard::new(Arc::clone(&state.connected_clients));
    proxy_core_ws_events(socket, state.core_mgr, state.shutdown_rx, "Relay shutting down").await;
}

/// Bridges a WebSocket connection to `EmbeddedCore::events()` until closed or shutdown.
pub(crate) async fn proxy_core_ws_events(
    mut socket: WebSocket,
    core_mgr: Arc<CoreManager>,
    mut shutdown_rx: watch::Receiver<bool>,
    shutdown_reason: &'static str,
) {
    let Some(core) = core_mgr.current() else {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: 1013,
                reason: "Core not running".into(),
            })))
            .await;
        return;
    };

    let events = core.events();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(WS_HEARTBEAT_SECS));
    heartbeat.tick().await;

    loop {
        tokio::select! {
            poll = events.next(Duration::from_secs(30)) => {
                match poll {
                    EventPoll::Event(text) => {
                        if socket.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    EventPoll::Timeout => continue,
                    EventPoll::Closed => {
                        let _ = socket.send(Message::Close(None)).await;
                        break;
                    }
                }
            }
            incoming = socket.next() => {
                match incoming {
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
                    reason: shutdown_reason.into(),
                }))).await;
                break;
            }
        }
    }
    events.close();
}

async fn proxy_ws_call_audio(State(state): State<RelayAppState>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| {
        proxy_core_ws_call_audio(socket, state.core_mgr, state.shutdown_rx, "Relay shutting down")
    })
}

/// Bridges a binary WebSocket connection to `EmbeddedCore::open_audio()` for voice/video call frames.
pub(crate) async fn proxy_core_ws_call_audio(
    mut socket: WebSocket,
    core_mgr: Arc<CoreManager>,
    mut shutdown_rx: watch::Receiver<bool>,
    shutdown_reason: &'static str,
) {
    let Some(core) = core_mgr.current() else {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: 1013,
                reason: "Core not running".into(),
            })))
            .await;
        return;
    };

    let audio = match core.open_audio() {
        Ok(link) => link,
        Err((code, reason)) => {
            let _ = socket
                .send(Message::Close(Some(CloseFrame {
                    code,
                    reason: reason.into(),
                })))
                .await;
            return;
        }
    };

    loop {
        tokio::select! {
            poll = audio.next(Duration::from_secs(10)) => {
                match poll {
                    AudioPoll::Frame(frame) => {
                        if socket.send(Message::Binary(frame.into())).await.is_err() {
                            break;
                        }
                    }
                    AudioPoll::Timeout => continue,
                    AudioPoll::Closed => {
                        let frame = audio.close_info().map(|(code, reason)| CloseFrame {
                            code,
                            reason: reason.into(),
                        });
                        let _ = socket.send(Message::Close(frame)).await;
                        break;
                    }
                }
            }
            incoming = socket.next() => {
                match incoming {
                    Some(Ok(Message::Binary(data))) => {
                        audio.send_owned(data.to_vec());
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
            _ = shutdown_rx.changed() => {
                let _ = socket.send(Message::Close(Some(CloseFrame {
                    code: 1001,
                    reason: shutdown_reason.into(),
                }))).await;
                break;
            }
        }
    }
    audio.close();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::SystemTime;
    use tokio_tungstenite::tungstenite::Message as TungMsg;

    fn temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn pairing_qr_encodes_uri_and_renders_valid_svg() {
        let token = generate_relay_token();
        assert_eq!(token.len(), 48);

        let qr = build_pairing_qr("http://192.168.1.42:3000", &token).unwrap();
        assert!(qr
            .pairing_uri
            .starts_with("zalom3ui://connect?url=http%3A%2F%2F192.168.1.42%3A3000&token="));
        assert!(qr.pairing_uri.ends_with(&token));
        assert!(qr.qr_svg.contains("<svg"));
        assert!(qr.qr_svg.contains("</svg>"));
    }

    #[test]
    fn tailscale_ip_and_auth_checks_work() {
        assert!(is_tailscale_ipv4(Ipv4Addr::new(100, 64, 0, 1)));
        assert!(is_tailscale_ipv4(Ipv4Addr::new(100, 127, 255, 254)));
        assert!(!is_tailscale_ipv4(Ipv4Addr::new(100, 128, 0, 1)));
        assert!(!is_tailscale_ipv4(Ipv4Addr::new(192, 168, 1, 10)));

        assert!(verify_relay_auth("secret123", "0.0.0.0", Some("Bearer secret123"), None));
        assert!(verify_relay_auth("secret123", "0.0.0.0", None, Some("foo=1&token=secret123")));
        assert!(!verify_relay_auth("secret123", "0.0.0.0", Some("Bearer wrong"), None));
        assert!(!verify_relay_auth("secret123", "0.0.0.0", None, None));
        assert!(!verify_relay_auth("", "0.0.0.0", None, None));
        assert!(verify_relay_auth("", "127.0.0.1", None, None));
    }

    #[tokio::test]
    async fn relay_enforces_401_and_proxies_http_ws_and_call_audio() {
        let dir = temp_dir("zalo-relay-e2e");
        let settings = Arc::new(SettingsStore::open(&dir));
        let core_mgr = Arc::new(CoreManager::new(dir.clone(), Arc::clone(&settings)));
        core_mgr.start().unwrap();

        let relay = RelayManager::new(Arc::clone(&core_mgr), Arc::clone(&settings));
        let status = relay
            .configure(true, Some("127.0.0.1".into()), Some(0), None, Some(true))
            .await
            .unwrap();

        assert!(status.enabled);
        assert!(status.running);
        assert_eq!(status.token.len(), 48);
        assert!(status.port > 0);
        assert!(status.qr_svg.contains("<svg"));

        let base = format!("http://127.0.0.1:{}", status.port);
        let client = reqwest::Client::new();

        // 1) Missing token -> 401
        let unauth = client.get(format!("{base}/api/status")).send().await.unwrap();
        assert_eq!(unauth.status(), 401);

        // 2) Wrong token -> 401
        let wrong = client
            .get(format!("{base}/api/status"))
            .header("Authorization", "Bearer wrongtoken")
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status(), 401);

        // 3) Valid Bearer token -> 200 JSON from EmbeddedCore
        let ok = client
            .get(format!("{base}/api/status"))
            .header("Authorization", format!("Bearer {}", status.token))
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), 200);
        let body: serde_json::Value = ok.json().await.unwrap();
        assert_eq!(body["state"], "logged_out");

        // 4) Valid ?token=... query -> 200
        let ok_q = client
            .get(format!("{base}/api/reactions?token={}", status.token))
            .send()
            .await
            .unwrap();
        assert_eq!(ok_q.status(), 200);

        // 5) WebSocket /ws without token -> rejected (401)
        let ws_unauth = tokio_tungstenite::connect_async(format!(
            "ws://127.0.0.1:{}/ws",
            status.port
        ))
        .await;
        assert!(ws_unauth.is_err());

        // 6) WebSocket /ws with valid token -> receives initial status event & increments connected_clients
        let (mut ws_stream, _) = tokio_tungstenite::connect_async(format!(
            "ws://127.0.0.1:{}/ws?token={}",
            status.port, status.token
        ))
        .await
        .unwrap();

        let first = ws_stream.next().await.unwrap().unwrap();
        let text = match first {
            TungMsg::Text(t) => t.to_string(),
            other => panic!("expected text frame, got {other:?}"),
        };
        let ev: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(ev["type"], "status");
        assert_eq!(ev["status"]["state"], "logged_out");
        assert_eq!(relay.get_status().unwrap().connected_clients, 1);

        let _ = ws_stream.close(None).await;
        drop(ws_stream);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(relay.get_status().unwrap().connected_clients, 0);

        // 7) WebSocket /ws/call-audio with no active call -> server closes with 1008
        let (mut audio_ws, _) = tokio_tungstenite::connect_async(format!(
            "ws://127.0.0.1:{}/ws/call-audio?token={}",
            status.port, status.token
        ))
        .await
        .unwrap();
        let close_msg = audio_ws.next().await.unwrap().unwrap();
        match close_msg {
            TungMsg::Close(Some(frame)) => {
                assert_eq!(u16::from(frame.code), 1008);
            }
            other => panic!("expected close 1008 frame, got {other:?}"),
        }

        // Shutdown cleanly
        let off = relay
            .configure(false, None, None, None, None)
            .await
            .unwrap();
        assert!(!off.enabled);
        assert!(!off.running);

        core_mgr.stop().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
