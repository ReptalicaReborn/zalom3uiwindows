//! Password-encrypted `.zalobak` archive export and atomic restore.
//!
//! File layout:
//!   `[0..6]`   Magic `"ZBAK01"`
//!   `[6..10]`  PBKDF2 iteration count (`u32` big-endian, 100,000)
//!   `[10..26]` Random 16-byte salt
//!   `[26..38]` Random 12-byte AES-GCM nonce
//!   `[38..]`   AES-256-GCM ciphertext + 16-byte authentication tag over a Deflate ZIP
//!              containing `zalo/...`, `settings.json`, and optional `scheduled.json` / `reminders.json`.

use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use pbkdf2::pbkdf2_hmac;
use rand::RngCore;
use sha2::Sha256;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::backend::core_manager::CoreManager;
use crate::backend::scheduler::SchedulerStore;
use crate::backend::settings_store::{atomic_write_bytes, rename_when_free};

const MAGIC: &[u8; 6] = b"ZBAK01";
const PBKDF2_ITERS: u32 = 100_000;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const HEADER_LEN: usize = 6 + 4 + SALT_LEN + NONCE_LEN;

/// Encrypts a plaintext payload with PBKDF2-HMAC-SHA256 + AES-256-GCM into `.zalobak` format.
pub fn encrypt_zalobak(password: &str, plaintext: &[u8]) -> Result<Vec<u8>, String> {
    if password.is_empty() {
        return Err("Backup password cannot be empty".to_string());
    }

    let mut salt = [0u8; SALT_LEN];
    let mut nonce_bytes = [0u8; NONCE_LEN];
    rand::rngs::OsRng.fill_bytes(&mut salt);
    rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);

    let mut key = [0u8; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, PBKDF2_ITERS, &mut key);

    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|e| format!("Failed to initialize AES-256-GCM cipher: {e}"))?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext)
        .map_err(|e| format!("Failed to encrypt backup archive: {e}"))?;

    let mut out = Vec::with_capacity(HEADER_LEN + ciphertext.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&PBKDF2_ITERS.to_be_bytes());
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Decrypts a `.zalobak` buffer using `password` and returns the inner ZIP bytes.
pub fn decrypt_zalobak(password: &str, blob: &[u8]) -> Result<Vec<u8>, String> {
    if password.is_empty() {
        return Err("Backup password cannot be empty".to_string());
    }
    if blob.len() < HEADER_LEN + 16 {
        return Err("Backup file is truncated or not a valid .zalobak archive".to_string());
    }
    if &blob[0..6] != MAGIC {
        return Err("Unsupported backup format (invalid header magic)".to_string());
    }

    let iters = u32::from_be_bytes(blob[6..10].try_into().unwrap());
    if !(10_000..=5_000_000).contains(&iters) {
        return Err("Invalid PBKDF2 iteration count in backup header".to_string());
    }
    let salt = &blob[10..26];
    let nonce_bytes = &blob[26..38];
    let ciphertext = &blob[38..];

    let mut key = [0u8; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, iters, &mut key);

    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|e| format!("Failed to initialize AES-256-GCM cipher: {e}"))?;
    let nonce = Nonce::from_slice(nonce_bytes);
    cipher
        .decrypt(nonce, ciphertext)
        .map_err(|_| "Incorrect backup password or corrupted .zalobak file".to_string())
}

fn add_dir_to_zip<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    base_dir: &Path,
    rel_prefix: &str,
    options: SimpleFileOptions,
) -> Result<(), String> {
    if !base_dir.exists() {
        return Ok(());
    }
    let entries = fs::read_dir(base_dir)
        .map_err(|e| format!("Failed to read directory {}: {e}", base_dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Directory iteration error: {e}"))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        // Skip what files are written to before they take the place of the old ones.
        if name.ends_with(".tmp") || name.contains(".tmp.") {
            continue;
        }
        let zip_path = if rel_prefix.is_empty() {
            name
        } else {
            format!("{rel_prefix}/{name}")
        };
        if path.is_dir() {
            add_dir_to_zip(zip, &path, &zip_path, options)?;
        } else if path.is_file() {
            let data = match fs::read(&path) {
                Ok(data) => data,
                // The core is at work in the folder and may have deleted it since it was listed.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("Failed to read {}: {e}", path.display())),
            };
            zip.start_file(&zip_path, options)
                .map_err(|e| format!("Failed to add {zip_path} to backup zip: {e}"))?;
            zip.write_all(&data)
                .map_err(|e| format!("Failed to write {zip_path} to backup zip: {e}"))?;
        }
    }
    Ok(())
}

/// Validates that a ZIP entry path is strictly relative and free of traversal components.
fn sanitize_zip_rel_path(name: &str) -> Result<PathBuf, String> {
    let mut out = PathBuf::new();
    for comp in Path::new(name).components() {
        match comp {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("Unsafe path inside backup archive: {name}"));
            }
        }
    }
    if out.as_os_str().is_empty() {
        return Err(format!("Empty path inside backup archive: {name}"));
    }
    Ok(out)
}

/// Exports `zalo/` data dir + `settings.json` (plus scheduler files if present) into a password-encrypted `.zalobak`.
pub fn export_backup(
    core_mgr: &CoreManager,
    password: &str,
    dest_path: &Path,
) -> Result<String, String> {
    if password.is_empty() {
        return Err("Backup password cannot be empty".to_string());
    }

    let mut cursor = Cursor::new(Vec::<u8>::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        // Include settings.json, scheduled.json, reminders.json if present.
        for file_name in ["settings.json", "scheduled.json", "reminders.json"] {
            let full = core_mgr.root_dir().join(file_name);
            if full.is_file() {
                let data = fs::read(&full)
                    .map_err(|e| format!("Failed to read {}: {e}", full.display()))?;
                zip.start_file(file_name, options)
                    .map_err(|e| format!("Failed to add {file_name}: {e}"))?;
                zip.write_all(&data)
                    .map_err(|e| format!("Failed to write {file_name}: {e}"))?;
            }
        }

        // Include all files inside `zalo/` data directory.
        add_dir_to_zip(&mut zip, core_mgr.data_dir(), "zalo", options)?;
        zip.finish()
            .map_err(|e| format!("Failed to finalize backup ZIP: {e}"))?;
    }

    let zip_bytes = cursor.into_inner();
    let encrypted = encrypt_zalobak(password, &zip_bytes)?;
    atomic_write_bytes(dest_path, &encrypted)?;

    Ok(dest_path.to_string_lossy().to_string())
}

/// A folder that is gone, with all in it, once this is dropped.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Unpacks the ZIP in a backup into the folder `to`.
fn unpack(zip_bytes: &[u8], to: &Path) -> Result<(), String> {
    let mut archive = ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|e| format!("Corrupted ZIP inside backup: {e}"))?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Failed to read backup entry #{i}: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let target = to.join(sanitize_zip_rel_path(entry.name())?);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create dir {}: {e}", parent.display()))?;
        }
        let mut buf = Vec::new();
        entry
            .read_to_end(&mut buf)
            .map_err(|e| format!("Failed to decompress {}: {e}", entry.name()))?;
        fs::write(&target, &buf).map_err(|e| format!("Failed to write {}: {e}", target.display()))?;
    }
    Ok(())
}


/// Decrypts, validates, and atomically restores a `.zalobak` archive, then restarts `EmbeddedCore`.
/// If that fails, the core runs on the data it had before.
pub fn restore_backup(
    core_mgr: &CoreManager,
    scheduler: Option<&SchedulerStore>,
    password: &str,
    src_path: &Path,
) -> Result<(), String> {
    let blob = fs::read(src_path)
        .map_err(|e| format!("Failed to read backup file {}: {e}", src_path.display()))?;
    let zip_bytes = decrypt_zalobak(password, &blob)?;

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging = TempDir(core_mgr.root_dir().join(format!("restore-staging-{ts}")));
    unpack(&zip_bytes, &staging.0)?;

    // The JSON files next to `zalo/` are checked before anything is replaced.
    let mut files = Vec::new();
    for file_name in ["scheduled.json", "reminders.json", "settings.json"] {
        match fs::read(staging.0.join(file_name)) {
            Ok(bytes) => {
                serde_json::from_slice::<serde_json::Value>(&bytes)
                    .map_err(|e| format!("Unreadable {file_name} inside backup: {e}"))?;
                files.push((file_name, bytes));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Failed to read {file_name} from backup: {e}")),
        }
    }

    let staged_zalo = staging.0.join("zalo");
    let live_zalo = core_mgr.data_dir();
    let prev_zalo = core_mgr.root_dir().join(format!("zalo.prev-{ts}"));
    let write_files = || -> Result<(), String> {
        for (file_name, bytes) in &files {
            if *file_name == "settings.json" {
                core_mgr.settings().replace_file(bytes)?;
            } else {
                atomic_write_bytes(&core_mgr.root_dir().join(file_name), bytes)?;
            }
        }
        Ok(())
    };

    core_mgr.with_core_stopped(|| {
        if !staged_zalo.exists() {
            return write_files();
        }
        let had_data = live_zalo.exists();
        if had_data {
            rename_when_free(live_zalo, &prev_zalo)
                .map_err(|e| format!("Failed to set the present data aside: {e}"))?;
        }
        let restored = rename_when_free(&staged_zalo, live_zalo)
            .map_err(|e| format!("Failed to activate restored data dir: {e}"))
            .and_then(|()| write_files());
        if restored.is_ok() {
            let _ = fs::remove_dir_all(&prev_zalo);
        } else {
            let _ = fs::remove_dir_all(live_zalo);
            if had_data {
                let _ = rename_when_free(&prev_zalo, live_zalo);
            }
        }
        restored
    })?;

    if let Some(sched) = scheduler {
        sched.reload_from_disk();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::settings_store::SettingsStore;
    use serde_json::json;
    use std::sync::Arc;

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
    async fn backup_export_restore_roundtrip_and_wrong_password() {
        let dir = temp_dir("zalo-backup-rt");
        let settings = Arc::new(SettingsStore::open(&dir));
        settings
            .save(json!({
                "ecoTrayMode": false,
                "drafts": { "user:7": "preserved draft" }
            }))
            .unwrap();

        let core_mgr = CoreManager::new(dir.clone(), Arc::clone(&settings));
        core_mgr.start().unwrap();
        // Write a sentinel file inside `zalo/` data dir.
        let sentinel = core_mgr.data_dir().join("custom_marker.txt");
        fs::write(&sentinel, b"hello-zalo-backup").unwrap();

        let bak_path = dir.join("my-backup.zalobak");
        export_backup(&core_mgr, "super-secret-pass", &bak_path).unwrap();
        assert!(bak_path.is_file());

        // Wrong password must fail cleanly without touching live data.
        let err = restore_backup(&core_mgr, None, "wrong-password", &bak_path).unwrap_err();
        assert!(err.to_lowercase().contains("password"));

        // Mutate live state before restoring.
        settings
            .save(json!({
                "ecoTrayMode": true,
                "drafts": {}
            }))
            .unwrap();
        fs::write(&sentinel, b"mutated").unwrap();

        // Restore with correct password -> restores both settings and zalo/ files, and keeps core running!
        restore_backup(&core_mgr, None, "super-secret-pass", &bak_path).unwrap();
        assert!(core_mgr.current().is_some());
        assert!(!settings.eco_tray_mode());
        assert_eq!(settings.load()["drafts"]["user:7"], "preserved draft");
        assert_eq!(fs::read(&sentinel).unwrap(), b"hello-zalo-backup");

        core_mgr.stop().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_restore_that_fails_leaves_everything_as_it_was() {
        let dir = temp_dir("zalo-backup-bad");
        let settings = Arc::new(SettingsStore::open(&dir));
        let core_mgr = CoreManager::new(dir.clone(), Arc::clone(&settings));
        core_mgr.start().unwrap();
        let marker = core_mgr.data_dir().join("marker.txt");
        fs::write(&marker, "ours").unwrap();
        let restore = |files: &[(&str, &str)]| {
            let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
            for (name, content) in files {
                zip.start_file(*name, SimpleFileOptions::default()).unwrap();
                zip.write_all(content.as_bytes()).unwrap();
            }
            let path = dir.join("other.zalobak");
            fs::write(&path, encrypt_zalobak("pw", &zip.finish().unwrap().into_inner()).unwrap()).unwrap();
            let res = restore_backup(&core_mgr, None, "pw", &path);
            assert!(core_mgr.current().is_some(), "the core has to run again");
            let left: Vec<_> = fs::read_dir(&dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| name.starts_with("restore-staging") || name.starts_with("zalo.prev"))
                .collect();
            assert!(left.is_empty(), "{left:?}");
            (res, fs::read_to_string(&marker).unwrap_or_default())
        };

        let (res, now) = restore(&[("zalo/marker.txt", "theirs"), ("settings.json", "{ \"dra")]);
        assert!(res.unwrap_err().contains("settings.json"));
        assert_eq!(now, "ours");

        // Goes wrong only when the data has been replaced already.
        fs::create_dir_all(dir.join("scheduled.json/in the way")).unwrap();
        let (res, now) = restore(&[("zalo/marker.txt", "theirs"), ("scheduled.json", "[]")]);
        assert!(res.unwrap_err().contains("scheduled.json"));
        assert_eq!(now, "ours");

        fs::remove_dir_all(dir.join("scheduled.json")).unwrap();
        let (res, now) = restore(&[("zalo/marker.txt", "theirs"), ("scheduled.json", "[]")]);
        assert_eq!((res, now.as_str()), (Ok(()), "theirs"));
        core_mgr.stop().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn half_written_files_stay_out_of_a_backup() {
        let dir = temp_dir("zalo-backup-tmp");
        let core_mgr = CoreManager::new(dir.clone(), Arc::new(SettingsStore::open(&dir)));
        fs::create_dir_all(core_mgr.data_dir()).unwrap();
        for name in ["store.json", "store.json.tmp", "store.json.tmp.12.3"] {
            fs::write(core_mgr.data_dir().join(name), "{}").unwrap();
        }
        let path = dir.join("my.zalobak");
        export_backup(&core_mgr, "pw", &path).unwrap();
        let zip = decrypt_zalobak("pw", &fs::read(&path).unwrap()).unwrap();
        let archive = ZipArchive::new(Cursor::new(zip)).unwrap();
        assert_eq!(archive.file_names().collect::<Vec<_>>(), ["zalo/store.json"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reject_zip_path_traversal_and_corrupted_cipher() {
        assert!(sanitize_zip_rel_path("../evil.txt").is_err());
        assert!(sanitize_zip_rel_path("/etc/passwd").is_err());
        assert!(sanitize_zip_rel_path("zalo/store.json").is_ok());

        let mut enc = encrypt_zalobak("pass", b"payload").unwrap();
        let last = enc.len() - 1;
        enc[last] ^= 0xFF;
        assert!(decrypt_zalobak("pass", &enc).is_err());
    }
}
