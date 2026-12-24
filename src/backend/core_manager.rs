//! Lifecycle manager for the in-process `zalo_server::embedded::EmbeddedCore`.
//!
//! Owns the active `EmbeddedCore`, startup log ring buffer, data/temp directory layout,
//! Windows DWM accent color reader, and request forwarding helpers.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::watch;
use zalo_server::embedded::{Body, EmbeddedConfig, EmbeddedCore, EmbeddedResponse};

use crate::backend::settings_store::SettingsStore;
use crate::models::ServerSettings;

const MAX_LOG_LINES: usize = 500;

/// How long a request may take that sends a whole file or works through all that is stored.
pub const TRANSFER_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// DTO returned by `core_request` and `core_request_file` IPC commands.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreResponseDto {
    pub status: u16,
    pub content_type: String,
    pub body_base64: String,
}

impl From<EmbeddedResponse> for CoreResponseDto {
    fn from(res: EmbeddedResponse) -> Self {
        Self {
            status: res.status,
            content_type: res.content_type,
            body_base64: BASE64.encode(&res.body),
        }
    }
}

/// Manages the in-process `EmbeddedCore` lifecycle and filesystem paths.
pub struct CoreManager {
    root_dir: PathBuf,
    data_dir: PathBuf,
    temp_dir: PathBuf,
    settings: Arc<SettingsStore>,
    core: RwLock<Option<Arc<EmbeddedCore>>>,
    /// Held while the core starts or stops, so that two of them never share the data folder.
    lifecycle: Mutex<()>,
    remote_http: OnceLock<reqwest::Client>,
    logs: Mutex<VecDeque<String>>,
    generation: AtomicU64,
    gen_tx: watch::Sender<u64>,
    temp_seq: AtomicU64,
}

impl CoreManager {
    /// Creates a new `CoreManager` rooted at `root_dir` (e.g. `%LOCALAPPDATA%\Zalom3UI`).
    pub fn new(root_dir: PathBuf, settings: Arc<SettingsStore>) -> Self {
        let data_dir = root_dir.join("zalo");
        let temp_dir = root_dir.join("tmp");
        let (gen_tx, _) = watch::channel(0u64);
        Self {
            root_dir,
            data_dir,
            temp_dir,
            settings,
            core: RwLock::new(None),
            lifecycle: Mutex::new(()),
            remote_http: OnceLock::new(),
            logs: Mutex::new(VecDeque::with_capacity(MAX_LOG_LINES)),
            generation: AtomicU64::new(0),
            gen_tx,
            temp_seq: AtomicU64::new(1),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn settings(&self) -> &Arc<SettingsStore> {
        &self.settings
    }

    /// Appends a timestamped line to the in-memory startup/lifecycle log ring buffer.
    pub fn log_line(&self, msg: impl AsRef<str>) {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = format!("[{ts}] {}", msg.as_ref());
        tracing::info!("{}", msg.as_ref());
        if let Ok(mut buf) = self.logs.lock() {
            if buf.len() >= MAX_LOG_LINES {
                buf.pop_front();
            }
            buf.push_back(line);
        }
    }

    /// Returns the accumulated startup log joined by newlines.
    pub fn get_startup_log(&self) -> String {
        self.logs
            .lock()
            .map(|buf| buf.iter().cloned().collect::<Vec<_>>().join("\n"))
            .unwrap_or_default()
    }

    /// Subscribes to core lifecycle generation changes (incremented on start/stop/restart).
    pub fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.gen_tx.subscribe()
    }

    /// Returns the currently running `EmbeddedCore`, if started.
    pub fn current(&self) -> Option<Arc<EmbeddedCore>> {
        self.core.read().ok().and_then(|g| g.clone())
    }

    fn lock_lifecycle(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lifecycle.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Starts the in-process `EmbeddedCore` if not already running, and returns whether it runs.
    /// It doesn't while the settings name a remote server: Zalo allows an account one web login, so
    /// the two would keep signing each other out.
    /// Must be called inside a Tokio runtime.
    pub fn start(&self) -> Result<bool, String> {
        let _lifecycle = self.lock_lifecycle();
        self.start_locked()
    }

    fn start_locked(&self) -> Result<bool, String> {
        if self.current().is_some() {
            return Ok(true);
        }
        if !self.settings.desktop_settings().server.on_device {
            return Ok(false);
        }
        fs::create_dir_all(&self.data_dir)
            .map_err(|e| format!("Failed to create data_dir {}: {e}", self.data_dir.display()))?;
        let read_receipts = self.settings.read_receipts();
        self.log_line(format!(
            "Starting EmbeddedCore (data_dir={}, read_receipts={read_receipts})",
            self.data_dir.display()
        ));

        let core = Arc::new(EmbeddedCore::start(EmbeddedConfig {
            data_dir: self.data_dir.clone(),
            read_receipts,
        }));

        {
            let mut guard = self
                .core
                .write()
                .map_err(|_| "Core lock poisoned".to_string())?;
            *guard = Some(core);
        }

        let next_gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.gen_tx.send(next_gen);
        self.log_line(format!("EmbeddedCore started (generation {next_gen})"));
        Ok(true)
    }

    /// Stops and flushes the running `EmbeddedCore`, if any.
    pub fn stop(&self) -> Result<(), String> {
        let _lifecycle = self.lock_lifecycle();
        self.stop_locked()
    }

    fn stop_locked(&self) -> Result<(), String> {
        let prev = {
            let mut guard = self
                .core
                .write()
                .map_err(|_| "Core lock poisoned".to_string())?;
            guard.take()
        };
        if let Some(core) = prev {
            self.log_line("Shutting down EmbeddedCore...");
            core.shutdown();
            let next_gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
            let _ = self.gen_tx.send(next_gen);
            self.log_line("EmbeddedCore stopped.");
        }
        Ok(())
    }

    /// Cleanly stops and starts the `EmbeddedCore`.
    pub fn restart(&self) -> Result<bool, String> {
        self.log_line("Restarting EmbeddedCore...");
        self.with_core_stopped(|| Ok(()))?;
        Ok(self.current().is_some())
    }

    /// Has the core run or not, whichever the settings ask for, and returns whether it runs.
    pub fn follow_settings(&self) -> Result<bool, String> {
        let _lifecycle = self.lock_lifecycle();
        if !self.settings.desktop_settings().server.on_device {
            self.stop_locked()?;
        }
        self.start_locked()
    }

    /// Runs `work` while no core has the data folder in use. Whatever comes of it, a core runs
    /// again afterwards if the settings ask for one.
    pub fn with_core_stopped<T>(&self, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let _lifecycle = self.lock_lifecycle();
        self.stop_locked()?;
        let done = work();
        let started = self.start_locked();
        let done = done?;
        started?;
        Ok(done)
    }

    /// Sends an API request to the core the settings name, the one in this process or a remote
    /// server's, and returns the status and body of the answer.
    pub async fn api(
        &self,
        method: &str,
        path_and_query: &str,
        body: Option<Value>,
    ) -> Result<(u16, Vec<u8>), String> {
        let settings = self.settings.desktop_settings();
        self.api_on(&settings.server, method, path_and_query, body).await
    }

    pub async fn api_on(
        &self,
        server: &ServerSettings,
        method: &str,
        path_and_query: &str,
        body: Option<Value>,
    ) -> Result<(u16, Vec<u8>), String> {
        if server.on_device {
            let (content_type, body) = match body {
                Some(json) => (Some("application/json"), Body::from(json.to_string().into_bytes())),
                None => (None, Body::new()),
            };
            let res = self.request(method, path_and_query, content_type, body).await?;
            return Ok((res.status, res.body.to_vec()));
        }
        let url = server.url(path_and_query)?;
        let method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|e| format!("Invalid HTTP method '{method}': {e}"))?;
        let mut req = self.remote_http().request(method, &url);
        if let Some(token) = server.bearer() {
            req = req.bearer_auth(token);
        }
        if let Some(json) = body {
            req = req.json(&json);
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

    /// The HTTP client for a remote server. An answer may take a while: a call is placed or
    /// answered within one request.
    pub fn remote_http(&self) -> &reqwest::Client {
        self.remote_http.get_or_init(|| {
            reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(60))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
    }

    /// Dispatches an API request directly through `EmbeddedCore::request`.
    pub async fn request(
        &self,
        method: &str,
        path_and_query: &str,
        content_type: Option<&str>,
        body: Body,
    ) -> Result<EmbeddedResponse, String> {
        let core = self
            .current()
            .ok_or_else(|| "EmbeddedCore is not running".to_string())?;
        core.request(method, path_and_query, content_type, body)
            .await
    }

    /// Dispatches a file-backed API request directly through `EmbeddedCore::request_file`.
    pub async fn request_file(
        &self,
        method: &str,
        path_and_query: &str,
        content_type: Option<&str>,
        file_path: &Path,
    ) -> Result<EmbeddedResponse, String> {
        let core = self
            .current()
            .ok_or_else(|| "EmbeddedCore is not running".to_string())?;
        core.request_file(method, path_and_query, content_type, file_path)
            .await
    }

    /// Saves raw bytes into a sanitized temporary file under `<root_dir>/tmp` and returns its path.
    pub fn save_temp_bytes(&self, filename: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        fs::create_dir_all(&self.temp_dir)
            .map_err(|e| format!("Failed to create temp dir {}: {e}", self.temp_dir.display()))?;

        let safe_name = sanitize_filename(filename);
        let seq = self.temp_seq.fetch_add(1, Ordering::Relaxed);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let path = self.temp_dir.join(format!("{ts}-{seq}-{safe_name}"));
        fs::write(&path, bytes)
            .map_err(|e| format!("Failed to write temp file {}: {e}", path.display()))?;
        Ok(path)
    }

    /// Reads the OS accent color (`#RRGGBB`): Windows DWM `AccentColor`; on Linux the XDG Desktop
    /// Portal `org.freedesktop.appearance accent-color`, falling back to GNOME's named accent.
    /// Returns `None` when unavailable.
    pub fn get_system_accent() -> Option<String> {
        #[cfg(windows)]
        {
            use winreg::enums::HKEY_CURRENT_USER;
            use winreg::RegKey;

            let hkcu = RegKey::predef(HKEY_CURRENT_USER);
            let dwm = hkcu.open_subkey("Software\\Microsoft\\Windows\\DWM").ok()?;
            // Windows DWM AccentColor is stored as ABGR DWORD (0xAABBGGRR).
            let abgr: u32 = dwm.get_value("AccentColor").ok()?;
            let r = (abgr & 0xFF) as u8;
            let g = ((abgr >> 8) & 0xFF) as u8;
            let b = ((abgr >> 16) & 0xFF) as u8;
            Some(format!("#{r:02X}{g:02X}{b:02X}"))
        }
        #[cfg(target_os = "linux")]
        {
            fn run(cmd: &str, args: &[&str]) -> Option<String> {
                let out = std::process::Command::new(cmd)
                    .args(args)
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .output()
                    .ok()?;
                out.status
                    .success()
                    .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
            }
            run(
                "gdbus",
                &[
                    "call", "--session", "--timeout", "2",
                    "--dest", "org.freedesktop.portal.Desktop",
                    "--object-path", "/org/freedesktop/portal/desktop",
                    "--method", "org.freedesktop.portal.Settings.ReadOne",
                    "org.freedesktop.appearance", "accent-color",
                ],
            )
            .and_then(|o| parse_portal_accent(&o))
            .or_else(|| {
                run("gsettings", &["get", "org.gnome.desktop.interface", "accent-color"])
                    .and_then(|o| gnome_named_accent_hex(&o))
            })
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            None
        }
    }
}

/// Parses `gdbus` output of the portal's `accent-color`, e.g. `(<(0.2078, 0.5176, 0.8941)>,)`,
/// into `#RRGGBB`. Out-of-range components (the spec's "unset" value) yield `None`.
pub fn parse_portal_accent(output: &str) -> Option<String> {
    let nums: Vec<f64> = output
        .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == 'e'))
        .filter(|t| !t.is_empty() && t.chars().any(|c| c.is_ascii_digit()))
        .filter_map(|t| t.parse().ok())
        .collect();
    let [r, g, b] = nums.as_slice() else {
        return None;
    };
    let to_u8 = |v: f64| -> Option<u8> {
        (0.0..=1.0).contains(&v).then(|| (v * 255.0).round() as u8)
    };
    Some(format!("#{:02X}{:02X}{:02X}", to_u8(*r)?, to_u8(*g)?, to_u8(*b)?))
}

/// Maps GNOME's named accent (`gsettings get org.gnome.desktop.interface accent-color`, e.g.
/// `'blue'`) to libadwaita's hex value.
pub fn gnome_named_accent_hex(output: &str) -> Option<String> {
    let hex = match output.trim().trim_matches('\'') {
        "blue" => "#3584E4",
        "teal" => "#2190A4",
        "green" => "#3A944A",
        "yellow" => "#C88800",
        "orange" => "#ED5B00",
        "red" => "#E62D42",
        "pink" => "#D56199",
        "purple" => "#9141AC",
        "slate" => "#6F8396",
        _ => return None,
    };
    Some(hex.to_string())
}

/// Sanitizes a user-provided filename to a safe basename without path traversal characters.
pub fn sanitize_filename(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("attachment.bin");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "attachment.bin".to_string()
    } else {
        trimmed.chars().take(120).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::stand_in_core::StandInCore;

    #[test]
    fn parses_portal_and_gnome_accent_colors() {
        assert_eq!(
            parse_portal_accent("(<(0.20784313976764679, 0.51764708757400513, 0.89411765336990356)>,)\n"),
            Some("#3584E4".to_string())
        );
        assert_eq!(parse_portal_accent("(<(-1.0, -1.0, -1.0)>,)"), None);
        assert_eq!(parse_portal_accent("garbage"), None);
        assert_eq!(gnome_named_accent_hex("'blue'\n"), Some("#3584E4".to_string()));
        assert_eq!(gnome_named_accent_hex("'magenta'"), None);
    }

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

    #[tokio::test]
    async fn core_manager_start_request_restart_stop() {
        let dir = temp_dir("zalo-core-mgr");
        let settings = Arc::new(SettingsStore::open(&dir));
        let mgr = CoreManager::new(dir.clone(), settings);

        assert!(mgr.current().is_none());
        assert!(mgr.request("GET", "/api/status", None, Body::new()).await.is_err());

        assert!(mgr.start().unwrap());
        assert!(mgr.current().is_some());

        let res = mgr
            .request("GET", "/api/status", None, Body::new())
            .await
            .unwrap();
        assert_eq!(res.status, 200);
        let body: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        assert_eq!(body["state"], "logged_out");

        let dto = CoreResponseDto::from(res);
        assert_eq!(dto.status, 200);
        assert!(!dto.body_base64.is_empty());

        assert!(mgr.restart().unwrap());
        let res2 = mgr
            .request("GET", "/api/reactions", None, Body::new())
            .await
            .unwrap();
        assert_eq!(res2.status, 200);

        let log = mgr.get_startup_log();
        assert!(log.contains("Starting EmbeddedCore"));
        assert!(log.contains("Restarting EmbeddedCore"));

        let saved = mgr.save_temp_bytes("../../evil/photo 1.png", b"PNGDATA").unwrap();
        assert!(saved.starts_with(dir.join("tmp")));
        assert_eq!(fs::read(&saved).unwrap(), b"PNGDATA");

        mgr.stop().unwrap();
        assert!(mgr.current().is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn only_one_core_runs_and_none_next_to_a_remote_server() {
        let dir = temp_dir("zalo-core-one");
        let settings = Arc::new(SettingsStore::open(&dir));
        let mgr = Arc::new(CoreManager::new(dir.clone(), Arc::clone(&settings)));
        let starts: Vec<_> = (0..4)
            .map(|_| {
                let mgr = Arc::clone(&mgr);
                tokio::task::spawn_blocking(move || mgr.start())
            })
            .collect();
        for start in starts {
            assert!(start.await.unwrap().unwrap());
        }
        assert_eq!(mgr.get_startup_log().matches("Starting EmbeddedCore").count(), 1);

        mgr.stop().unwrap();
        settings.save(serde_json::json!({ "server": { "onDevice": false } })).unwrap();
        assert_eq!(mgr.start(), Ok(false));
        assert!(mgr.current().is_none());
        assert_eq!(mgr.restart(), Ok(false));

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_core_runs_again_whatever_was_done_while_it_was_stopped() {
        let dir = temp_dir("zalo-core-stopped");
        let mgr = CoreManager::new(dir.clone(), Arc::new(SettingsStore::open(&dir)));
        assert!(mgr.start().unwrap());
        let stopped = || mgr.current().is_none();
        assert_eq!(mgr.with_core_stopped(|| Ok(stopped())), Ok(true));
        assert!(!stopped());
        assert_eq!(mgr.with_core_stopped(|| Err::<(), _>("disk full".to_string())), Err("disk full".to_string()));
        assert!(!stopped());

        // The settings may be others by then.
        let remote = serde_json::json!({ "server": { "onDevice": false } });
        mgr.with_core_stopped(|| mgr.settings().save(remote)).unwrap();
        assert!(stopped());
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn requests_go_to_the_core_the_settings_name() {
        let dir = temp_dir("zalo-core-api");
        let server = StandInCore::start().await;
        server.reply("PUT /api/prefs", 200, serde_json::json!({ "sendTyping": true }));
        let mgr = CoreManager::new(dir.clone(), Arc::new(SettingsStore::open(&dir)));
        assert_eq!(mgr.follow_settings(), Ok(true));
        assert_eq!(mgr.api("GET", "/api/status", None).await.unwrap().0, 200);

        mgr.settings().save(server.settings()).unwrap();
        assert_eq!(mgr.follow_settings(), Ok(false));
        assert!(mgr.current().is_none());
        let body = serde_json::json!({ "sendTyping": true });
        let (status, answer) = mgr.api("PUT", "/api/prefs?x=1", Some(body.clone())).await.unwrap();
        assert_eq!((status, answer), (200, body.to_string().into_bytes()));
        let asked = &server.calls("PUT /api/prefs")[0];
        assert_eq!((asked.query.as_str(), &asked.body), ("x=1", &body));

        mgr.settings().save(serde_json::json!({ "server": { "onDevice": true } })).unwrap();
        assert_eq!(mgr.follow_settings(), Ok(true));
        mgr.stop().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_filename_strips_traversal() {
        assert_eq!(sanitize_filename("../../secret.txt"), "secret.txt");
        assert_eq!(sanitize_filename("my photo (1).jpg"), "my_photo__1_.jpg");
        assert_eq!(sanitize_filename("..."), "attachment.bin");
    }
}
