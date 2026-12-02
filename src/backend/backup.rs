//! Password-encrypted `.zalobak` archive export and atomic restore.
//!
//! File layout:
//!   `[0..6]`   Magic `"ZBAK01"`
//!   `[6..10]`  PBKDF2 iteration count (`u32` big-endian, 100,000)
//!   `[10..26]` Random 16-byte salt
//!   `[26..38]` Random 12-byte AES-GCM nonce
//!   `[38..]`   AES-256-GCM ciphertext + 16-byte authentication tag over a Deflate ZIP
//!              containing `zalo/...`, `settings.json`, and optional `scheduled.json` / `reminders.json`.

use std::fs::{self, File};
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
use crate::backend::settings_store::atomic_write_bytes;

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
        // Skip temporary atomic-write artifacts.
        if name.contains(".tmp.") {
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
            zip.start_file(&zip_path, options)
                .map_err(|e| format!("Failed to add {zip_path} to backup zip: {e}"))?;
            let data = fs::read(&path)
                .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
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

/// Decrypts, validates, and atomically restores a `.zalobak` archive, then restarts `EmbeddedCore`.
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
    let staging = core_mgr.root_dir().join(format!("restore-staging-{ts}"));
    fs::create_dir_all(&staging)
        .map_err(|e| format!("Failed to create staging dir: {e}"))?;

    let extract_res = (|| -> Result<(), String> {
        let mut archive = ZipArchive::new(Cursor::new(&zip_bytes))
            .map_err(|e| format!("Corrupted ZIP inside backup: {e}"))?;

        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| format!("Failed to read backup entry #{i}: {e}"))?;
            if entry.is_dir() {
                continue;
            }
            let rel = sanitize_zip_rel_path(entry.name())?;
            let target = staging.join(&rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create dir {}: {e}", parent.display()))?;
            }
            let mut out_file = File::create(&target)
                .map_err(|e| format!("Failed to create {}: {e}", target.display()))?;
            let mut buf = Vec::new();
            entry
                .read_to_end(&mut buf)
                .map_err(|e| format!("Failed to decompress {}: {e}", entry.name()))?;
            out_file
                .write_all(&buf)
                .map_err(|e| format!("Failed to write {}: {e}", target.display()))?;
        }
        Ok(())
    })();

    if let Err(err) = extract_res {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }

    let was_running = core_mgr.current().is_some();
    core_mgr.stop()?;

    // Atomically replace `zalo/` directory with rollback on error.
    let staged_zalo = staging.join("zalo");
    let live_zalo = core_mgr.data_dir();
    let prev_zalo = core_mgr.root_dir().join(format!("zalo.prev-{ts}"));

    if staged_zalo.exists() {
        let moved_prev = if live_zalo.exists() {
            fs::rename(live_zalo, &prev_zalo)
                .map_err(|e| format!("Failed to stage existing data dir: {e}"))?;
            true
        } else {
            false
        };

        if let Err(e) = fs::rename(&staged_zalo, live_zalo) {
            if moved_prev {
                let _ = fs::rename(&prev_zalo, live_zalo);
            }
            let _ = fs::remove_dir_all(&staging);
            if was_running {
                let _ = core_mgr.start();
            }
            return Err(format!("Failed to activate restored data dir: {e}"));
        }

        if moved_prev {
            let _ = fs::remove_dir_all(&prev_zalo);
        }
    }

    // Replace root JSON config files atomically.
    for file_name in ["settings.json", "scheduled.json", "reminders.json"] {
        let staged_file = staging.join(file_name);
        if staged_file.is_file() {
            if let Ok(bytes) = fs::read(&staged_file) {
                let _ = atomic_write_bytes(&core_mgr.root_dir().join(file_name), &bytes);
            }
        }
    }

    let _ = fs::remove_dir_all(&staging);

    core_mgr.settings().reload_from_disk()?;
    if let Some(sched) = scheduler {
        sched.reload_from_disk();
    }

    if was_running {
        core_mgr.start()?;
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
