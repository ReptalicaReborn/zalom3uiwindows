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
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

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
    pub keyword_alerts: Vec<String>,
    pub hidden_chats: HashSet<String>,
    pub hide_official_accounts: bool,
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

    {
        let mut file = fs::File::create(&tmp_path)
            .map_err(|e| format!("Failed to create temp file {}: {e}", tmp_path.display()))?;
        file.write_all(bytes)
            .map_err(|e| format!("Failed to write temp file {}: {e}", tmp_path.display()))?;
        if sync {
            let _ = file.sync_all();
        }
    }

    if let Err(e) = fs::rename(&tmp_path, path) {
        // Fallback for older filesystems where rename does not overwrite existing files.
        if path.exists() {
            let _ = fs::remove_file(path);
            fs::rename(&tmp_path, path).map_err(|e2| {
                let _ = fs::remove_file(&tmp_path);
                format!(
                    "Failed to atomically replace {} ({e}; retry: {e2})",
                    path.display()
                )
            })?;
        } else {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("Failed to rename temp file to {}: {e}", path.display()));
        }
    }
    Ok(())
}

/// Atomically writes `bytes` to `path` via `<path>.tmp.<pid>.<seq>` + `sync_all` + rename.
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
    state: RwLock<Value>,
    desktop_cache: RwLock<Arc<crate::models::DesktopSettings>>,
    rules_cache: RwLock<Arc<NotificationRules>>,
}

impl SettingsStore {
    /// Opens or initializes `settings.json` inside `root_dir`.
    pub fn open(root_dir: &Path) -> Self {
        let path = root_dir.join("settings.json");
        let mut initial = default_settings();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(mut parsed) = serde_json::from_str::<Value>(&raw) {
                if parsed.is_object() {
                    fill_missing_defaults(&mut parsed, &initial);
                    initial = parsed;
                }
            }
        }
        let desktop = Arc::new(extract_desktop_settings(&initial));
        let rules = Arc::new(extract_notification_rules(&initial));
        Self {
            path,
            state: RwLock::new(initial),
            desktop_cache: RwLock::new(desktop),
            rules_cache: RwLock::new(rules),
        }
    }

    /// Returns the filesystem path to `settings.json`.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reloads `settings.json` from disk (used after backup restore).
    pub fn reload_from_disk(&self) -> Result<(), String> {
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
        let next_desktop = Arc::new(extract_desktop_settings(&loaded));
        let next_rules = Arc::new(extract_notification_rules(&loaded));
        let mut guard = self.state.write().map_err(|_| "Settings lock poisoned".to_string())?;
        *guard = loaded;
        if let Ok(mut d) = self.desktop_cache.write() {
            *d = next_desktop;
        }
        if let Ok(mut r) = self.rules_cache.write() {
            *r = next_rules;
        }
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

        let snapshot = {
            let mut guard = self
                .state
                .write()
                .map_err(|_| "Settings lock poisoned".to_string())?;
            if !guard.is_object() {
                *guard = Value::Object(Map::new());
            }
            if let Some(obj) = guard.as_object_mut() {
                for (k, v) in incoming_obj {
                    obj.insert(k, v);
                }
            }
            fill_missing_defaults(&mut guard, &default_settings());
            let snap = guard.clone();
            let next_desktop = Arc::new(extract_desktop_settings(&snap));
            let next_rules = Arc::new(extract_notification_rules(&snap));
            if let Ok(mut d) = self.desktop_cache.write() {
                *d = next_desktop;
            }
            if let Ok(mut r) = self.rules_cache.write() {
                *r = next_rules;
            }
            snap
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

fn extract_desktop_settings(v: &Value) -> crate::models::DesktopSettings {
    serde_json::from_value(v.clone()).unwrap_or_default()
}

fn extract_notification_rules(v: &Value) -> NotificationRules {
    let extras = v.get("extras");

    let notify_on_messages = v
        .get("notificationsEnabled")
        .and_then(Value::as_bool)
        .or_else(|| extras.and_then(|e| e.get("notifyOnMessages")).and_then(Value::as_bool))
        .unwrap_or(true);
    let notify_on_calls = extras
        .and_then(|e| e.get("notifyOnCalls"))
        .and_then(Value::as_bool)
        .or_else(|| v.get("notificationsEnabled").and_then(Value::as_bool))
        .unwrap_or(true);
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

    let keyword_alerts = v
        .get("alertKeywords")
        .and_then(Value::as_array)
        .or_else(|| extras.and_then(|e| e.get("keywordAlerts")).and_then(Value::as_array))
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
