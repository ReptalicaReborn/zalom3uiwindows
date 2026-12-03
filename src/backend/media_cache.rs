//! Bounded RAM + disk cache for remote avatars, stickers, thumbnails, and photos.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::backend::settings_store::atomic_write_bytes;

// Small on purpose: the UI keeps its own copy of every picture it shows, so this layer mostly
// duplicated it (it used to allow 64 MiB). It only saves a disk read for pictures asked for again.
const MAX_RAM_ENTRIES: usize = 64;
const MAX_RAM_BYTES: usize = 8 * 1024 * 1024; // 8 MiB
const MAX_SINGLE_OBJECT_BYTES: usize = 25 * 1024 * 1024; // 25 MiB

struct MemoryCache {
    entries: HashMap<String, Vec<u8>>,
    order: VecDeque<String>,
    total_bytes: usize,
}

impl MemoryCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            total_bytes: 0,
        }
    }

    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        let bytes = self.entries.get(key)?.clone();
        // Refresh recency in LRU queue.
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_string());
        Some(bytes)
    }

    fn insert(&mut self, key: String, bytes: Vec<u8>) {
        if bytes.len() > MAX_RAM_BYTES {
            return;
        }

        if let Some(prev) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.len());
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        }

        while self.entries.len() >= MAX_RAM_ENTRIES
            || self.total_bytes.saturating_add(bytes.len()) > MAX_RAM_BYTES
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.len());
            }
        }

        self.total_bytes = self.total_bytes.saturating_add(bytes.len());
        self.order.push_back(key.clone());
        self.entries.insert(key, bytes);
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.total_bytes = 0;
    }
}

/// Validates that `url` is a well-formed `http://` or `https://` URL with a host.
pub fn validate_media_url(raw_url: &str) -> Result<url::Url, String> {
    let trimmed = raw_url.trim();
    let parsed = url::Url::parse(trimmed)
        .map_err(|e| format!("Invalid media URL '{trimmed}': {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        scheme => {
            return Err(format!(
                "Unsupported media URL scheme '{scheme}'; only http and https are allowed"
            ));
        }
    }
    if parsed.host_str().is_none() {
        return Err("Media URL is missing a host".to_string());
    }
    Ok(parsed)
}

/// Computes a deterministic SHA-256 hex key for a media URL.
pub fn cache_key_for_url(url: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    hex::encode(hasher.finalize())
}

/// Two-tier media cache: bounded in-memory LRU (~64 MiB / 256 entries) backed by `cache_dir`.
pub struct MediaCache {
    cache_dir: PathBuf,
    client: reqwest::Client,
    memory: Mutex<MemoryCache>,
}

impl MediaCache {
    pub fn new(cache_dir: PathBuf) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            cache_dir,
            client,
            memory: Mutex::new(MemoryCache::new()),
        }
    }

    pub fn cache_dir(&self) -> &std::path::Path {
        &self.cache_dir
    }

    fn disk_path_for_key(&self, key: &str) -> PathBuf {
        self.cache_dir.join(format!("{key}.bin"))
    }

    /// Fetches media bytes for `url` from RAM cache, disk cache, or remote HTTP(S).
    pub async fn fetch_bytes(&self, url: &str) -> Result<Vec<u8>, String> {
        let parsed = validate_media_url(url)?;
        let normalized = parsed.as_str();
        let key = cache_key_for_url(normalized);

        if let Ok(mut mem) = self.memory.lock() {
            if let Some(hit) = mem.get(&key) {
                return Ok(hit);
            }
        }

        let disk_path = self.disk_path_for_key(&key);
        if let Ok(bytes) = tokio::fs::read(&disk_path).await {
            if !bytes.is_empty() {
                if let Ok(mut mem) = self.memory.lock() {
                    mem.insert(key, bytes.clone());
                }
                return Ok(bytes);
            }
        }

        let resp = self
            .client
            .get(normalized)
            .send()
            .await
            .map_err(|e| format!("Failed to fetch media {normalized}: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Media request returned HTTP {} for {normalized}",
                resp.status().as_u16()
            ));
        }

        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("Failed to read media body: {e}"))?;
        if bytes.is_empty() {
            return Err("Empty media response".to_string());
        }
        if bytes.len() > MAX_SINGLE_OBJECT_BYTES {
            return Err(format!(
                "Media object exceeds max size ({} bytes)",
                bytes.len()
            ));
        }

        let vec = bytes.to_vec();
        let _ = atomic_write_bytes(&disk_path, &vec);
        if let Ok(mut mem) = self.memory.lock() {
            mem.insert(key, vec.clone());
        }
        Ok(vec)
    }

    /// Drops the in-memory copies only; the disk cache stays (used while hidden to the tray).
    pub fn clear_memory(&self) {
        if let Ok(mut mem) = self.memory.lock() {
            mem.clear();
        }
    }

    /// Returns `(total_bytes, file_count)` currently stored in `self.cache_dir` on disk.
    pub fn disk_stats(&self) -> (u64, usize) {
        dir_disk_stats(&self.cache_dir)
    }

    /// Clears both the in-memory RAM cache and all files inside `self.cache_dir`,
    /// returning the total number of disk bytes freed.
    pub fn clear_all(&self) -> Result<u64, String> {
        if let Ok(mut mem) = self.memory.lock() {
            mem.clear();
        }
        if !self.cache_dir.exists() {
            return Ok(0);
        }
        clear_dir_contents(&self.cache_dir)
    }

    /// Clears both the in-memory and on-disk media cache.
    pub fn clear(&self) -> Result<(), String> {
        if let Ok(mut mem) = self.memory.lock() {
            mem.clear();
        }
        if self.cache_dir.exists() {
            fs::remove_dir_all(&self.cache_dir)
                .map_err(|e| format!("Failed to clear media cache: {e}"))?;
        }
        Ok(())
    }
}

fn dir_disk_stats(dir: &std::path::Path) -> (u64, usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut total_bytes = 0u64;
    let mut file_count = 0usize;
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            let (b, c) = dir_disk_stats(&entry.path());
            total_bytes = total_bytes.saturating_add(b);
            file_count = file_count.saturating_add(c);
        } else if ft.is_file() {
            if let Ok(meta) = entry.metadata() {
                total_bytes = total_bytes.saturating_add(meta.len());
                file_count = file_count.saturating_add(1);
            }
        }
    }
    (total_bytes, file_count)
}

fn clear_dir_contents(dir: &std::path::Path) -> Result<u64, String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("Failed to read media cache directory {}: {e}", dir.display()))?;
    let mut freed = 0u64;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Failed to inspect media cache entry: {e}"))?;
        let path = entry.path();
        let ft = entry
            .file_type()
            .map_err(|e| format!("Failed to stat {}: {e}", path.display()))?;
        if ft.is_dir() {
            freed = freed.saturating_add(clear_dir_contents(&path)?);
            fs::remove_dir(&path)
                .map_err(|e| format!("Failed to remove directory {}: {e}", path.display()))?;
        } else {
            let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
            fs::remove_file(&path)
                .map_err(|e| format!("Failed to remove {}: {e}", path.display()))?;
            freed = freed.saturating_add(len);
        }
    }
    Ok(freed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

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

    #[test]
    fn validates_http_and_https_urls_only() {
        assert!(validate_media_url("https://cdn.example.com/avatar.png").is_ok());
        assert!(validate_media_url("http://127.0.0.1:3000/img.jpg").is_ok());
        assert!(validate_media_url("file:///etc/passwd").is_err());
        assert!(validate_media_url("javascript:alert(1)").is_err());
        assert!(validate_media_url("not-a-url").is_err());
    }

    #[tokio::test]
    async fn disk_cache_hit_serves_bytes_without_network() {
        let dir = temp_dir("zalo-media-cache");
        let cache = MediaCache::new(dir.clone());

        let url = "https://invalid.example.invalid/avatar.png";
        let normalized = validate_media_url(url).unwrap();
        let key = cache_key_for_url(normalized.as_str());
        let expected = b"\x89PNG\r\n\x1a\nFAKEPNGDATA".to_vec();
        atomic_write_bytes(&dir.join(format!("{key}.bin")), &expected).unwrap();

        // First call hits disk and populates RAM cache.
        let got1 = cache.fetch_bytes(url).await.unwrap();
        assert_eq!(got1, expected);

        // Remove disk file -> second call must still succeed from RAM cache!
        fs::remove_file(dir.join(format!("{key}.bin"))).unwrap();
        let got2 = cache.fetch_bytes(url).await.unwrap();
        assert_eq!(got2, expected);

        cache.clear().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn disk_stats_and_clear_all_report_accurate_bytes_and_free_files() {
        let dir = temp_dir("zalo-media-cache-stats");
        let cache = MediaCache::new(dir.clone());

        assert_eq!(cache.disk_stats(), (0, 0));

        let url1 = "https://invalid.example.invalid/a.png";
        let key1 = cache_key_for_url(validate_media_url(url1).unwrap().as_str());
        let payload1 = vec![0xAAu8; 150];
        let payload2 = vec![0xBBu8; 275];
        atomic_write_bytes(&dir.join(format!("{key1}.bin")), &payload1).unwrap();
        atomic_write_bytes(&dir.join("second.bin"), &payload2).unwrap();

        // Populate RAM cache for url1 as well.
        assert_eq!(cache.fetch_bytes(url1).await.unwrap(), payload1);

        assert_eq!(cache.disk_stats(), (425, 2));

        let freed = cache.clear_all().unwrap();
        assert_eq!(freed, 425);
        assert_eq!(cache.disk_stats(), (0, 0));

        // RAM cache was also cleared, so memory should be empty.
        assert!(cache.memory.lock().unwrap().entries.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
