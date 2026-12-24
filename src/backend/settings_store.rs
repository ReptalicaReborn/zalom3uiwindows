//! Atomic JSON settings store for Zalỏ for Windows.
//!
//! Stores user preferences, server settings, appearance, drafts, hidden chats,
//! notification rules, Eco Tray configuration, and Android Relay configuration
//! in `settings.json` using write-to-temp + atomic rename.

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::sync::watch;

use crate::models::ServerSettings;

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Persisted configuration for the built-in Android Relay Server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RelayConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_relay_host")]
    pub host: String,
    #[serde(default = "default_relay_port")]
    pub port: u16,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub custom_url: Option<String>,
}

fn default_relay_host() -> String {
    "0.0.0.0".to_string()
}

fn default_relay_port() -> u16 {
    3000
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: default_relay_host(),
            port: default_relay_port(),
            token: String::new(),
            custom_url: None,
        }
    }
}

/// Notification gating rules extracted from `settings.json`.
#[derive(Debug, Clone, Default)]
pub struct NotificationRules {
    pub notify_on_messages: bool,
    pub notify_on_calls: bool,
    pub quiet_hours_enabled: bool,
    pub quiet_start: String,
    pub quiet_end: String,
    pub vip_thread_ids: HashSet<String>,
    /// Words that are always worth a notification.
    pub keyword_alerts: Vec<String>,
    /// Mentions of the user are worth one even in a muted chat.
    pub mention_alerts: bool,
    pub hidden_chats: HashSet<String>,
    pub hide_official_accounts: bool,
}

impl NotificationRules {
    /// Whether the user wants to see nothing of the chat `key` (`"kind:id"`). `official`: it is an
    /// Official Account's.
    pub fn hides(&self, key: &str, official: bool) -> bool {
        let id = key.split_once(':').map_or(key, |(_, id)| id);
        self.hide_official_accounts && official
            || self.hidden_chats.contains(key)
            || self.hidden_chats.contains(id)
    }
}

/// Resolves the root application data directory.
///
/// If a `portable.flag` file exists beside the current executable, portable mode
/// is activated and all data is stored in `<exe_dir>/data`. Otherwise uses
/// `%LOCALAPPDATA%\Zalom3UI` on Windows or `$XDG_DATA_HOME/Zalom3UI` on Linux.
pub fn resolve_app_root_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            if exe_dir.join("portable.flag").exists() {
                return exe_dir.join("data");
            }
        }
    }
    if let Some(local) = dirs::data_local_dir() {
        return local.join("Zalom3UI");
    }
    std::env::temp_dir().join("Zalom3UI")
}

/// Returns the default JSON settings tree.
pub fn default_settings() -> Value {
    json!({
        "serverSettings": {
            "readReceipts": true
        },
        "appearance": {
            "theme": "system",
            "accent": "ultramarine",
            "useSystemAccent": true,
            "density": "comfortable",
            "fontSize": "medium"
        },
        "chatAccents": {},
        "drafts": {},
        "hiddenChats": [],
        "hideOfficialAccounts": false,
        "reducedMotion": false,
        "ecoTrayMode": true,
        "relayConfig": {
            "enabled": false,
            "host": "0.0.0.0",
            "port": 3000,
            "token": "",
            "customUrl": null
        },
        "extras": {
            "quietHoursEnabled": false,
            "quietStart": "22:00",
            "quietEnd": "07:00",
            "vipThreadIds": [],
            "keywordAlerts": [],
            "notifyOnMessages": true,
            "notifyOnCalls": true,
            "otpQuickCopy": true,
            "customNotificationSound": false
        }
    })
}

/// Merges `defaults` into `target` recursively only for missing keys so newly added
/// defaults populate existing settings files without clobbering user values.
fn fill_missing_defaults(target: &mut Value, defaults: &Value) {
    if let (Some(t_obj), Some(d_obj)) = (target.as_object_mut(), defaults.as_object()) {
        for (k, d_val) in d_obj {
            match t_obj.get_mut(k) {
                Some(existing) => {
                    if existing.is_object() && d_val.is_object() {
                        fill_missing_defaults(existing, d_val);
                    }
                }
                None => {
                    t_obj.insert(k.clone(), d_val.clone());
                }
            }
        }
    }
}

/// `<file>.tmp.<pid>.<seq>` beside `path`; `seq` is process-wide so concurrent writers to the
/// same target (threads or tasks) never share a temp file.
fn unique_tmp_path(path: &Path) -> PathBuf {
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        "{}.tmp.{}.{seq}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file"),
        std::process::id(),
    );
    path.with_file_name(tmp_name)
}

fn atomic_write_bytes_inner(path: &Path, bytes: &[u8], sync: bool) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create directory {}: {e}", parent.display()))?;
    }
    let tmp_path = unique_tmp_path(path);
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    // Everything this app saves is somebody's private business.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let write = || {
        let mut file = options
            .open(&tmp_path)
            .map_err(|e| format!("Failed to create temp file {}: {e}", tmp_path.display()))?;
        file.write_all(bytes)
            .map_err(|e| format!("Failed to write temp file {}: {e}", tmp_path.display()))?;
        if sync {
            let _ = file.sync_all();
        }
        Ok(())
    };
    let replace = || {
        rename_when_free(&tmp_path, path).map_err(|e| format!("Failed to replace {}: {e}", path.display()))
    };
    // If this fails, what was saved before is still there.
    write().and_then(|()| replace()).inspect_err(|_| {
        let _ = fs::remove_file(&tmp_path);
    })
}

/// Renames a file or folder, over a file that may be there. Windows refuses to while one of them is
/// open, as a virus scanner or the search index may have it for a moment, so this goes on trying for
/// a second.
pub fn rename_when_free(from: &Path, to: &Path) -> std::io::Result<()> {
    // "Access is denied" and "being used by another process".
    let in_use = |err: &std::io::Error| cfg!(windows) && matches!(err.raw_os_error(), Some(5 | 32));
    let mut wait = Duration::from_millis(1);
    loop {
        match fs::rename(from, to) {
            Err(err) if in_use(&err) && wait < Duration::from_secs(1) => {
                std::thread::sleep(wait);
                wait *= 2;
            }
            done => return done,
        }
    }
}

/// Atomically writes `bytes` to `path` via `<path>.tmp.<pid>.<seq>` + `sync_all` + rename. Only
/// the user can read the file.
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    atomic_write_bytes_inner(path, bytes, true)
}

/// Atomically writes rebuildable cache `bytes` to `path` without `fsync`.
pub fn atomic_write_bytes_no_sync(path: &Path, bytes: &[u8]) -> Result<(), String> {
    atomic_write_bytes_inner(path, bytes, false)
}

/// Thread-safe, atomic JSON settings store backed by `<root_dir>/settings.json`.
pub struct SettingsStore {
    path: PathBuf,
    /// Held from a change to its file being written, so that the file never ends up with the older
    /// of two changes made at the same time.
    saving: Mutex<()>,
    state: RwLock<Value>,
    desktop_cache: RwLock<Arc<crate::models::DesktopSettings>>,
    rules_cache: RwLock<Arc<NotificationRules>>,
    server_tx: watch::Sender<ServerSettings>,
}

impl SettingsStore {
    /// Opens or initializes `settings.json` inside `root_dir`.
    pub fn open(root_dir: &Path) -> Self {
        let path = root_dir.join("settings.json");
        let mut initial = default_settings();
        if let Ok(raw) = fs::read(&path) {
            match serde_json::from_slice::<Value>(&raw) {
                Ok(mut parsed) if parsed.is_object() => {
                    fill_missing_defaults(&mut parsed, &initial);
                    initial = parsed;
                }
                _ => {
                    // The next save replaces the file; what was in it may still be of use.
                    let kept = root_dir.join("settings.damaged.json");
                    tracing::error!("{} can't be read; keeping it as {}", path.display(), kept.display());
                    let _ = fs::write(kept, raw);
                }
            }
        }
        let desktop = Arc::new(extract_desktop_settings(&initial));
        let rules = Arc::new(extract_notification_rules(&initial));
        let (server_tx, _) = watch::channel(desktop.server.clone());
        Self {
            path,
            saving: Mutex::new(()),
            state: RwLock::new(initial),
            desktop_cache: RwLock::new(desktop),
            rules_cache: RwLock::new(rules),
            server_tx,
        }
    }

    /// Tells which core is to be used, now and whenever that changes.
    pub fn watch_server(&self) -> watch::Receiver<ServerSettings> {
        self.server_tx.subscribe()
    }

    fn lock_saving(&self) -> std::sync::MutexGuard<'_, ()> {
        self.saving.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Makes `next` the state and everything read from it.
    fn replace_state(&self, state: &mut Value, next: Value) {
        let desktop = Arc::new(extract_desktop_settings(&next));
        let server = desktop.server.clone();
        let rules = Arc::new(extract_notification_rules(&next));
        *state = next;
        if let Ok(mut d) = self.desktop_cache.write() {
            *d = desktop;
        }
        if let Ok(mut r) = self.rules_cache.write() {
            *r = rules;
        }
        self.server_tx.send_if_modified(|current| {
            let changed = *current != server;
            *current = server;
            changed
        });
    }

    /// Returns the filesystem path to `settings.json`.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Puts another `settings.json` in place of this one, as it comes out of a backup.
    pub fn replace_file(&self, bytes: &[u8]) -> Result<(), String> {
        let _saving = self.lock_saving();
        atomic_write_bytes(&self.path, bytes)?;
        self.reload()
    }

    /// Reloads `settings.json` from disk.
    pub fn reload_from_disk(&self) -> Result<(), String> {
        let _saving = self.lock_saving();
        self.reload()
    }

    fn reload(&self) -> Result<(), String> {
        let mut loaded = default_settings();
        if self.path.exists() {
            let raw = fs::read_to_string(&self.path)
                .map_err(|e| format!("Failed to read {}: {e}", self.path.display()))?;
            let mut parsed: Value = serde_json::from_str(&raw)
                .map_err(|e| format!("Invalid JSON in {}: {e}", self.path.display()))?;
            if parsed.is_object() {
                fill_missing_defaults(&mut parsed, &loaded);
                loaded = parsed;
            }
        }
        let mut guard = self.state.write().map_err(|_| "Settings lock poisoned".to_string())?;
        self.replace_state(&mut guard, loaded);
        Ok(())
    }

    /// Returns a cloned snapshot of all settings.
    pub fn load(&self) -> Value {
        self.state
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| default_settings())
    }

    /// Returns a cached `Arc<DesktopSettings>` snapshot without cloning or re-parsing JSON.
    pub fn desktop_settings(&self) -> Arc<crate::models::DesktopSettings> {
        self.desktop_cache
            .read()
            .map(|g| Arc::clone(&g))
            .unwrap_or_else(|_| Arc::new(extract_desktop_settings(&self.load())))
    }

    /// Returns a cached `Arc<NotificationRules>` snapshot without cloning or re-parsing JSON.
    pub fn notification_rules_cached(&self) -> Arc<NotificationRules> {
        self.rules_cache
            .read()
            .map(|g| Arc::clone(&g))
            .unwrap_or_else(|_| Arc::new(extract_notification_rules(&self.load())))
    }

    /// Returns `notificationSound` without cloning the underlying settings JSON tree.
    pub fn notification_sound(&self) -> bool {
        self.state
            .read()
            .ok()
            .and_then(|v| v.get("notificationSound").and_then(Value::as_bool))
            .unwrap_or(true)
    }

    /// Merges top-level keys from `incoming` into the settings object and persists atomically.
    pub fn save(&self, incoming: Value) -> Result<(), String> {
        let incoming_obj = match incoming {
            Value::Object(map) => map,
            _ => return Err("settings payload must be a JSON object".to_string()),
        };

        let _saving = self.lock_saving();
        let snapshot = {
            let mut guard = self
                .state
                .write()
                .map_err(|_| "Settings lock poisoned".to_string())?;
            let mut next = guard.clone();
            if !next.is_object() {
                next = Value::Object(Map::new());
            }
            if let Some(obj) = next.as_object_mut() {
                for (k, v) in incoming_obj {
                    obj.insert(k, v);
                }
            }
            fill_missing_defaults(&mut next, &default_settings());
            self.replace_state(&mut guard, next.clone());
            next
        };

        self.persist(&snapshot)
    }

    /// Persists the given JSON value atomically to disk.
    fn persist(&self, value: &Value) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(value)
            .map_err(|e| format!("Failed to serialize settings: {e}"))?;
        atomic_write_bytes(&self.path, &bytes)
    }

    /// Whether read receipts are enabled in `serverSettings.readReceipts`.
    pub fn read_receipts(&self) -> bool {
        self.state
            .read()
            .ok()
            .and_then(|v| v.pointer("/serverSettings/readReceipts").and_then(Value::as_bool))
            .unwrap_or(true)
    }

    /// Whether Eco Tray Mode (minimizing/hiding to system tray on window close) is enabled.
    pub fn eco_tray_mode(&self) -> bool {
        self.state
            .read()
            .ok()
            .and_then(|v| v.get("ecoTrayMode").and_then(Value::as_bool))
            .unwrap_or(true)
    }

    /// Whether notification message previews should be masked.
    pub fn hide_notification_previews(&self) -> bool {
        self.state
            .read()
            .ok()
            .and_then(|v| {
                v.get("hideNotificationPreviews")
                    .or_else(|| v.pointer("/extras/hideNotificationPreviews"))
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false)
    }

    /// Reads the persisted Android Relay configuration.
    pub fn relay_config(&self) -> RelayConfig {
        self.state
            .read()
            .ok()
            .and_then(|v| v.get("relayConfig").cloned())
            .and_then(|v| serde_json::from_value::<RelayConfig>(v).ok())
            .unwrap_or_default()
    }

    /// Updates and atomically persists `relayConfig`.
    pub fn set_relay_config(&self, cfg: &RelayConfig) -> Result<(), String> {
        let cfg_val =
            serde_json::to_value(cfg).map_err(|e| format!("Failed to encode relayConfig: {e}"))?;
        let mut patch = Map::new();
        patch.insert("relayConfig".to_string(), cfg_val);
        self.save(Value::Object(patch))
    }

    /// Extracts notification gating rules from current settings (supporting both
    /// top-level `DesktopSettings` fields and legacy `extras.*` fields).
    pub fn notification_rules(&self) -> NotificationRules {
        (*self.notification_rules_cached()).clone()
    }
}

/// Reads the settings the app has. One it can't make sense of, as a newer version may have left
/// it, falls back to its default without taking the others with it.
fn extract_desktop_settings(v: &Value) -> crate::models::DesktopSettings {
    if let Ok(settings) = serde_json::from_value(v.clone()) {
        return settings;
    }
    let mut readable = v.clone();
    if let Some(all) = readable.as_object_mut() {
        all.retain(|key, value| {
            serde_json::from_value::<crate::models::DesktopSettings>(json!({ key.as_str(): value }))
                .inspect_err(|err| tracing::warn!("Can't read the setting '{key}': {err}"))
                .is_ok()
        });
    }
    serde_json::from_value(readable).unwrap_or_default()
}

fn extract_notification_rules(v: &Value) -> NotificationRules {
    let extras = v.get("extras");

    let notifications_enabled = v.get("notificationsEnabled").and_then(Value::as_bool);
    let notify_on_messages = notifications_enabled
        .or_else(|| extras.and_then(|e| e.get("notifyOnMessages")).and_then(Value::as_bool))
        .unwrap_or(true);
    // Every settings file has `notifyOnCalls`, so it can't stand in for the switch.
    let notify_on_calls = notifications_enabled != Some(false)
        && extras.and_then(|e| e.get("notifyOnCalls")).and_then(Value::as_bool) != Some(false);
    let quiet_hours_enabled = v
        .get("quietHoursEnabled")
        .and_then(Value::as_bool)
        .or_else(|| extras.and_then(|e| e.get("quietHoursEnabled")).and_then(Value::as_bool))
        .unwrap_or(false);

    let mins_to_hhmm = |mins: u64| -> String {
        let clamped = mins % 1440;
        format!("{:02}:{:02}", clamped / 60, clamped % 60)
    };
    let quiet_start = v
        .get("quietStartMin")
        .and_then(Value::as_u64)
        .map(mins_to_hhmm)
        .or_else(|| {
            extras
                .and_then(|e| e.get("quietStart"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "22:00".to_string());
    let quiet_end = v
        .get("quietEndMin")
        .and_then(Value::as_u64)
        .map(mins_to_hhmm)
        .or_else(|| {
            extras
                .and_then(|e| e.get("quietEnd"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "07:00".to_string());

    let vip_thread_ids = v
        .get("vipChats")
        .and_then(Value::as_array)
        .or_else(|| extras.and_then(|e| e.get("vipThreadIds")).and_then(Value::as_array))
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    // Settings files from before there was a switch have only the words.
    let alerts_enabled = v.get("alertsEnabled").and_then(Value::as_bool);
    let keyword_alerts = v
        .get("alertKeywords")
        .and_then(Value::as_array)
        .or_else(|| extras.and_then(|e| e.get("keywordAlerts")).and_then(Value::as_array))
        .filter(|_| alerts_enabled != Some(false))
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let hidden_chats = v
        .get("hiddenChats")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let hide_official_accounts = v
        .get("hideOfficialAccounts")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    NotificationRules {
        notify_on_messages,
        notify_on_calls,
        quiet_hours_enabled,
        quiet_start,
        quiet_end,
        vip_thread_ids,
        keyword_alerts,
        mention_alerts: alerts_enabled == Some(true),
        hidden_chats,
        hide_official_accounts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn defaults_load_and_persist_atomically() {
        let dir = temp_dir("zalo-settings-basic");
        let store = SettingsStore::open(&dir);

        assert!(store.read_receipts());
        assert!(store.eco_tray_mode());
        assert!(!store.relay_config().enabled);
        assert_eq!(store.relay_config().port, 3000);

        store
            .save(json!({
                "ecoTrayMode": false,
                "drafts": { "user:123": "hello draft" },
                "hiddenChats": ["user:999"],
                "customField": 42
            }))
            .unwrap();

        // Reload from disk in a fresh SettingsStore instance.
        let reloaded = SettingsStore::open(&dir);
        assert!(!reloaded.eco_tray_mode());
        let val = reloaded.load();
        assert_eq!(val["drafts"]["user:123"], "hello draft");
        assert_eq!(val["customField"], 42);
        // Untouched defaults remain intact.
        assert_eq!(val["serverSettings"]["readReceipts"], true);
        assert_eq!(val["relayConfig"]["port"], 3000);

        // Clearing drafts replaces the top-level drafts object rather than merging old keys back.
        reloaded.save(json!({ "drafts": {} })).unwrap();
        let reloaded2 = SettingsStore::open(&dir);
        assert_eq!(reloaded2.load()["drafts"], json!({}));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_non_object_settings_payload() {
        let dir = temp_dir("zalo-settings-invalid");
        let store = SettingsStore::open(&dir);
        assert!(store.save(json!(["not", "an", "object"])).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn relay_config_roundtrip_preserves_other_settings() {
        let dir = temp_dir("zalo-settings-relay");
        let store = SettingsStore::open(&dir);
        store.save(json!({ "reducedMotion": true })).unwrap();

        let cfg = RelayConfig {
            enabled: true,
            host: "127.0.0.1".to_string(),
            port: 3456,
            token: "abcdef123456".to_string(),
            custom_url: Some("https://relay.example.com".to_string()),
        };
        store.set_relay_config(&cfg).unwrap();

        let reloaded = SettingsStore::open(&dir);
        assert_eq!(reloaded.relay_config(), cfg);
        assert_eq!(reloaded.load()["reducedMotion"], true);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_snapshots_stay_in_sync_across_save_and_reload() {
        let dir = temp_dir("zalo-settings-cache");
        let store = SettingsStore::open(&dir);
        assert!(store.desktop_settings().eco_tray_mode);
        assert!(!store.notification_rules_cached().quiet_hours_enabled);
        assert!(store.notification_sound());

        store
            .save(json!({
                "ecoTrayMode": false,
                "quietHoursEnabled": true,
                "alertKeywords": ["urgent", "otp"],
                "notificationSound": false
            }))
            .unwrap();
        assert!(!store.desktop_settings().eco_tray_mode);
        let rules = store.notification_rules_cached();
        assert!(rules.quiet_hours_enabled);
        assert_eq!(rules.keyword_alerts, vec!["urgent", "otp"]);
        assert!(!store.notification_sound());

        // Write updated file externally and verify reload_from_disk refreshes caches.
        let mut disk_val = store.load();
        disk_val["ecoTrayMode"] = json!(true);
        disk_val["quietHoursEnabled"] = json!(false);
        atomic_write_bytes(store.path(), &serde_json::to_vec_pretty(&disk_val).unwrap()).unwrap();
        store.reload_from_disk().unwrap();
        assert!(store.desktop_settings().eco_tray_mode);
        assert!(!store.notification_rules_cached().quiet_hours_enabled);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_notification_switches_are_obeyed() {
        let rules = |change: Value| {
            let mut settings = change;
            fill_missing_defaults(&mut settings, &default_settings());
            extract_notification_rules(&settings)
        };
        let alerts = |change| {
            let rules = rules(change);
            (rules.keyword_alerts.len(), rules.mention_alerts)
        };
        // A file from before there was a switch for them has only the words.
        assert_eq!(alerts(json!({ "alertKeywords": ["gấp"] })), (1, false));
        assert_eq!(alerts(json!({ "alertKeywords": ["gấp"], "alertsEnabled": true })), (1, true));
        assert_eq!(alerts(json!({ "alertKeywords": ["gấp"], "alertsEnabled": false })), (0, false));

        let notifies = |change| {
            let rules = rules(change);
            (rules.notify_on_messages, rules.notify_on_calls)
        };
        assert_eq!(notifies(json!({})), (true, true));
        assert_eq!(notifies(json!({ "notificationsEnabled": true })), (true, true));
        assert_eq!(notifies(json!({ "notificationsEnabled": false })), (false, false));
        assert_eq!(notifies(json!({ "extras": { "notifyOnCalls": false } })), (true, false));
    }

    #[test]
    fn a_setting_that_cannot_be_read_does_not_take_the_others_along() {
        let settings = extract_desktop_settings(&json!({
            "ecoTrayMode": false,
            "drafts": { "user:1": "not sent yet" },
            "quietStartMin": "late",
        }));
        let defaults = crate::models::DesktopSettings::default();
        assert_eq!(settings.quiet_start_min, defaults.quiet_start_min);
        assert_eq!((settings.eco_tray_mode, settings.drafts["user:1"].as_str()), (false, "not sent yet"));
    }

    #[test]
    fn a_damaged_settings_file_is_kept() {
        let dir = temp_dir("zalo-settings-damaged");
        let damaged = r#"{ "drafts": { "user:1": "not se"#;
        fs::write(dir.join("settings.json"), damaged).unwrap();
        SettingsStore::open(&dir).save(json!({ "reducedMotion": true })).unwrap();
        assert_eq!(fs::read_to_string(dir.join("settings.damaged.json")).unwrap(), damaged);
        assert!(SettingsStore::open(&dir).desktop_settings().reduced_motion);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_another_server_is_announced() {
        let dir = temp_dir("zalo-settings-server");
        let store = SettingsStore::open(&dir);
        let mut server = store.watch_server();
        store.save(json!({ "reducedMotion": true })).unwrap();
        assert!(!server.has_changed().unwrap());
        store.save(json!({ "server": { "onDevice": false, "serverUrl": "http://pc:3000" } })).unwrap();
        assert!(server.has_changed().unwrap());
        assert_eq!(server.borrow_and_update().server_url, "http://pc:3000");
        store.replace_file(b"{}").unwrap();
        assert!(server.borrow_and_update().on_device);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_paths_are_unique_across_threads() {
        let target = Path::new("/tmp/zalo-tmp-name/settings.json");
        let handles: Vec<_> = (0..4)
            .map(|_| {
                std::thread::spawn(move || {
                    (0..250).map(|_| unique_tmp_path(target)).collect::<Vec<_>>()
                })
            })
            .collect();
        let mut seen = HashSet::new();
        for h in handles {
            for p in h.join().unwrap() {
                assert_eq!(p.parent(), target.parent());
                assert!(p.file_name().unwrap().to_str().unwrap().starts_with("settings.json.tmp."));
                assert!(seen.insert(p), "duplicate temp path");
            }
        }
        assert_eq!(seen.len(), 1000);
    }

    #[cfg(unix)]
    #[test]
    fn what_is_saved_is_nobody_elses_to_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("zalo-atomic-private");
        let path = dir.join("settings.json");
        fs::write(&path, "written by an older version").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        atomic_write_bytes(&path, b"{}").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_file_in_use_for_a_moment_is_replaced_and_what_was_in_it_is_never_lost() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = temp_dir("zalo-atomic-in-use");
        let path = dir.join("settings.json");
        atomic_write_bytes(&path, b"old").unwrap();
        let hold = || fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();

        let held = hold();
        let moment = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(held);
        });
        atomic_write_bytes(&path, b"new").unwrap();
        moment.join().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");

        let held = hold();
        atomic_write_bytes(&path, b"newer").unwrap_err();
        drop(held);
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "the new file isn't left lying around");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_atomic_write_bytes_to_same_path_never_races() {
        let dir = temp_dir("zalo-atomic-race");
        let target = dir.join("concurrent.bin");
        let handles: Vec<_> = (0..8)
            .map(|idx| {
                let p = target.clone();
                std::thread::spawn(move || {
                    for iter in 0..20 {
                        let payload = vec![((idx * 20 + iter) % 251) as u8; 1024];
                        atomic_write_bytes_no_sync(&p, &payload).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let final_bytes = fs::read(&target).unwrap();
        assert_eq!(final_bytes.len(), 1024);
        assert!(final_bytes.windows(2).all(|w| w[0] == w[1]));

        let _ = fs::remove_dir_all(&dir);
    }
}
