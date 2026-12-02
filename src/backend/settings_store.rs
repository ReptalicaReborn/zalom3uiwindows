//! Atomic JSON settings store for Zalỏ for Windows.
//!
//! Stores user preferences, server settings, appearance, drafts, hidden chats,
//! notification rules, Eco Tray configuration, and Android Relay configuration
//! in `settings.json` using write-to-temp + atomic rename.

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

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

/// Atomically writes `bytes` to `path` via `<path>.tmp` + rename.
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create directory {}: {e}", parent.display()))?;
    }
    let tmp_name = format!(
        "{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);

    {
        let mut file = fs::File::create(&tmp_path)
            .map_err(|e| format!("Failed to create temp file {}: {e}", tmp_path.display()))?;
        file.write_all(bytes)
            .map_err(|e| format!("Failed to write temp file {}: {e}", tmp_path.display()))?;
        let _ = file.sync_all();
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

/// Thread-safe, atomic JSON settings store backed by `<root_dir>/settings.json`.
pub struct SettingsStore {
    path: PathBuf,
    state: RwLock<Value>,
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
        Self {
            path,
            state: RwLock::new(initial),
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
        let mut guard = self.state.write().map_err(|_| "Settings lock poisoned".to_string())?;
        *guard = loaded;
        Ok(())
    }

    /// Returns a cloned snapshot of all settings.
    pub fn load(&self) -> Value {
        self.state
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| default_settings())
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
            guard.clone()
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
        let v = self.load();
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
}
