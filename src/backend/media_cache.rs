//! Bounded RAM + disk cache for remote avatars, stickers, thumbnails, and photos.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::backend::settings_store::atomic_write_bytes_no_sync;

// Small on purpose: the UI keeps its own copy of every picture it shows, so this layer mostly
// duplicated it (it used to allow 64 MiB). It only saves a disk read for pictures asked for again.
const MAX_RAM_ENTRIES: usize = 64;
const MAX_RAM_BYTES: usize = 8 * 1024 * 1024; // 8 MiB
const MAX_SINGLE_OBJECT_BYTES: usize = 25 * 1024 * 1024; // 25 MiB

// Disk budget: pruned back to 80% of either cap (oldest files first) once exceeded.
const MAX_DISK_BYTES: u64 = 250 * 1024 * 1024; // 250 MiB
const MAX_DISK_FILES: usize = 4_000;
const PRUNE_EVERY_N_WRITES: usize = 32;

/// Result broadcast from the leader of a coalesced fetch to every waiting follower.
type FetchOutcome = Option<Result<Bytes, String>>;
type InflightMap = HashMap<String, watch::Receiver<FetchOutcome>>;

struct MemoryCache {
    entries: HashMap<String, Bytes>,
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

    fn get(&mut self, key: &str) -> Option<Bytes> {
        let bytes = self.entries.get(key)?.clone();
        // Refresh recency in LRU queue.
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_string());
        Some(bytes)
    }

    fn insert(&mut self, key: String, bytes: Bytes) {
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

    fn remove(&mut self, key: &str) {
        if let Some(bytes) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(bytes.len());
            self.order.retain(|k| k != key);
        }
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

fn lock_ignoring_poison<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Removes `key` from the in-flight map when the leading fetch finishes, is cancelled, or panics,
/// so followers never wait on a dead entry.
struct InflightGuard {
    inflight: Arc<Mutex<InflightMap>>,
    key: String,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        lock_ignoring_poison(&self.inflight).remove(&self.key);
    }
}

/// Resets the shared `pruning` flag when the background prune ends (or never runs).
struct PruneFlagReset(Arc<AtomicBool>);

impl Drop for PruneFlagReset {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

enum FetchRole {
    Leader(watch::Sender<FetchOutcome>, InflightGuard),
    Follower(watch::Receiver<FetchOutcome>),
}

/// Waits for the leader's result. Returns `None` if the leader went away without one.
async fn wait_for_leader(rx: &mut watch::Receiver<FetchOutcome>) -> Option<Result<Bytes, String>> {
    loop {
        let current = rx.borrow_and_update().clone();
        if current.is_some() {
            return current;
        }
        if rx.changed().await.is_err() {
            // Sender dropped: take a final look in case the value raced with the close.
            return rx.borrow().clone();
        }
    }
}

/// Two-tier media cache: bounded in-memory LRU (8 MiB / 64 entries) backed by `cache_dir`
/// (pruned to `MAX_DISK_BYTES` / `MAX_DISK_FILES`). Concurrent fetches of one URL share a
/// single disk read / HTTP request.
pub struct MediaCache {
    cache_dir: PathBuf,
    client: reqwest::Client,
    memory: Mutex<MemoryCache>,
    inflight: Arc<Mutex<InflightMap>>,
    writes_since_prune: AtomicUsize,
    pruning: Arc<AtomicBool>,
}

impl MediaCache {
    pub fn new(cache_dir: PathBuf) -> Self {
        // No limit to how long it takes in all: a big photo may take a slow connection minutes.
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self::with_client(cache_dir, client)
    }

    fn with_client(cache_dir: PathBuf, client: reqwest::Client) -> Self {
        Self {
            cache_dir,
            client,
            memory: Mutex::new(MemoryCache::new()),
            inflight: Arc::new(Mutex::new(HashMap::new())),
            // Primed so the first disk write of a session also prunes an over-budget cache.
            writes_since_prune: AtomicUsize::new(PRUNE_EVERY_N_WRITES - 1),
            pruning: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cache_dir(&self) -> &std::path::Path {
        &self.cache_dir
    }

    fn disk_path_for_key(&self, key: &str) -> PathBuf {
        self.cache_dir.join(format!("{key}.bin"))
    }

    fn memory_get(&self, key: &str) -> Option<Bytes> {
        self.memory.lock().ok().and_then(|mut mem| mem.get(key))
    }

    fn memory_insert(&self, key: &str, bytes: Bytes) {
        if let Ok(mut mem) = self.memory.lock() {
            mem.insert(key.to_string(), bytes);
        }
    }

    /// Fetches media bytes for `url` from RAM cache, disk cache, or remote HTTP(S).
    ///
    /// Concurrent calls for the same URL are coalesced: one leader does the disk/HTTP work and
    /// broadcasts the result; if the leader is cancelled, a waiting follower takes over.
    pub async fn fetch_bytes(&self, url: &str) -> Result<Bytes, String> {
        let parsed = validate_media_url(url)?;
        let normalized = parsed.as_str();
        let key = cache_key_for_url(normalized);

        loop {
            if let Some(hit) = self.memory_get(&key) {
                return Ok(hit);
            }

            let role = {
                let mut inflight = lock_ignoring_poison(&self.inflight);
                if let Some(rx) = inflight.get(&key).cloned() {
                    FetchRole::Follower(rx)
                } else {
                    let (tx, rx) = watch::channel(None);
                    inflight.insert(key.clone(), rx);
                    FetchRole::Leader(
                        tx,
                        InflightGuard {
                            inflight: Arc::clone(&self.inflight),
                            key: key.clone(),
                        },
                    )
                }
            };

            match role {
                FetchRole::Follower(mut rx) => {
                    if let Some(res) = wait_for_leader(&mut rx).await {
                        return res;
                    }
                    // Leader was dropped without a result (cancelled): retry cleanly.
                }
                FetchRole::Leader(tx, _guard) => {
                    let res = self.fetch_uncoalesced(normalized, &key).await;
                    let _ = tx.send_replace(Some(res.clone()));
                    return res;
                }
            }
        }
    }

    /// Disk-then-network fetch for one key; only ever run by the coalescing leader.
    async fn fetch_uncoalesced(&self, normalized: &str, key: &str) -> Result<Bytes, String> {
        let disk_path = self.disk_path_for_key(key);
        if let Ok(bytes) = tokio::fs::read(&disk_path).await {
            if !bytes.is_empty() {
                let bytes = Bytes::from(bytes);
                self.memory_insert(key, bytes.clone());
                // Bump mtime so disk pruning evicts least-recently *used* files, not oldest writes.
                let _detached = tokio::task::spawn_blocking(move || touch_mtime(&disk_path));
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
        if let Some(len) = resp
            .content_length()
            .filter(|&n| n > MAX_SINGLE_OBJECT_BYTES as u64)
        {
            return Err(format!("Media object exceeds max size ({len} bytes)"));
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

        self.memory_insert(key, bytes.clone());

        // Disk write is best-effort (the cache is rebuildable) and kept off the async workers.
        let bytes_for_disk = bytes.clone();
        let written = tokio::task::spawn_blocking(move || {
            atomic_write_bytes_no_sync(&disk_path, &bytes_for_disk)
        })
        .await;
        if matches!(written, Ok(Ok(()))) {
            self.maybe_schedule_prune();
        }

        Ok(bytes)
    }

    /// Every `PRUNE_EVERY_N_WRITES` disk writes, prunes the disk cache on a blocking thread
    /// unless a prune is already running.
    fn maybe_schedule_prune(&self) {
        let writes = self
            .writes_since_prune
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        if writes < PRUNE_EVERY_N_WRITES {
            return;
        }
        self.writes_since_prune.store(0, Ordering::Relaxed);
        if self
            .pruning
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        // Created before spawning so the flag is reset even if the task never runs.
        let reset = PruneFlagReset(Arc::clone(&self.pruning));
        let cache_dir = self.cache_dir.clone();
        let _detached = tokio::task::spawn_blocking(move || {
            let _reset = reset;
            prune_disk_dir(&cache_dir, MAX_DISK_BYTES, MAX_DISK_FILES);
        });
    }

    /// Prunes the on-disk cache to `max_bytes` / `max_files` (see [`prune_disk_dir`]),
    /// returning the number of files removed.
    pub fn prune_disk(&self, max_bytes: u64, max_files: usize) -> usize {
        prune_disk_dir(&self.cache_dir, max_bytes, max_files)
    }

    /// Drops what was downloaded from `url`, which was no use (the sign-in page of a public Wi-Fi,
    /// say), so that it's downloaded anew the next time it's asked for.
    pub fn forget(&self, url: &str) {
        let Ok(parsed) = validate_media_url(url) else {
            return;
        };
        let key = cache_key_for_url(parsed.as_str());
        if let Ok(mut mem) = self.memory.lock() {
            mem.remove(&key);
        }
        let _ = fs::remove_file(self.disk_path_for_key(&key));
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

/// Best-effort: sets `path`'s modification time to now (used as the LRU clock for pruning).
fn touch_mtime(path: &Path) {
    if let Ok(file) = fs::File::options().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

/// If the regular files directly inside `dir` exceed `max_bytes` or `max_files`, deletes the
/// oldest (by modification time) until both are at or below 80% of their caps.
/// Returns the number of files removed (0 when already within budget).
fn prune_disk_dir(dir: &Path, max_bytes: u64, max_files: usize) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            Some((modified, meta.len(), entry.path()))
        })
        .collect();

    let mut total_bytes: u64 = files.iter().map(|(_, len, _)| *len).sum();
    let mut count = files.len();
    if total_bytes <= max_bytes && count <= max_files {
        return 0;
    }

    let target_bytes = max_bytes.saturating_mul(4) / 5;
    let target_files = max_files.saturating_mul(4) / 5;
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));

    let mut removed = 0usize;
    for (_, len, path) in files {
        if total_bytes <= target_bytes && count <= target_files {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total_bytes = total_bytes.saturating_sub(len);
            count -= 1;
            removed += 1;
        }
    }
    removed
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

/// Empties `dir`. A file that is gone by the time it's its turn is fine: the window and the
/// background process both use the cache.
fn clear_dir_contents(dir: &std::path::Path) -> Result<u64, String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("Failed to read media cache directory {}: {e}", dir.display())),
    };
    let mut freed = 0u64;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Failed to inspect media cache entry: {e}"))?;
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let removed = if kind.is_dir() {
            freed = freed.saturating_add(clear_dir_contents(&path)?);
            fs::remove_dir(&path)
        } else {
            fs::remove_file(&path)
        };
        match removed {
            Ok(()) if kind.is_dir() => {}
            Ok(()) => freed = freed.saturating_add(len),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Failed to remove {}: {e}", path.display())),
        }
    }
    Ok(freed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::settings_store::atomic_write_bytes;
    use std::time::UNIX_EPOCH;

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
        assert_eq!(got1.as_ref(), expected.as_slice());

        // Remove disk file -> second call must still succeed from RAM cache!
        fs::remove_file(dir.join(format!("{key}.bin"))).unwrap();
        let got2 = cache.fetch_bytes(url).await.unwrap();
        assert_eq!(got2.as_ref(), expected.as_slice());

        cache.clear().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_may_vanish_while_the_cache_is_cleared() {
        let dir = temp_dir("zalo-media-cache-race");
        for n in 0..400 {
            fs::write(dir.join(format!("{n}.bin")), b"x").unwrap();
        }
        let freed: u64 = std::thread::scope(|scope| {
            let clearing: Vec<_> = (0..2).map(|_| scope.spawn(|| clear_dir_contents(&dir).unwrap())).collect();
            clearing.into_iter().map(|thread| thread.join().unwrap()).sum()
        });
        assert_eq!((freed, dir_disk_stats(&dir)), (400, (0, 0)));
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
        assert_eq!(
            cache.fetch_bytes(url1).await.unwrap().as_ref(),
            payload1.as_slice()
        );

        assert_eq!(cache.disk_stats(), (425, 2));

        let freed = cache.clear_all().unwrap();
        assert_eq!(freed, 425);
        assert_eq!(cache.disk_stats(), (0, 0));

        // RAM cache was also cleared, so memory should be empty.
        assert!(cache.memory.lock().unwrap().entries.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_disk_evicts_oldest_files_down_to_target() {
        let dir = temp_dir("zalo-media-cache-prune");
        let cache = MediaCache::new(dir.clone());

        // 10 files x 100 bytes, file i has mtime base + i seconds (file 0 is the oldest).
        let base = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for i in 0..10u64 {
            let path = dir.join(format!("f{i}.bin"));
            fs::write(&path, vec![i as u8; 100]).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(base + Duration::from_secs(i))
                .unwrap();
        }

        // Within budget -> nothing removed.
        assert_eq!(cache.prune_disk(1_000, 10), 0);
        assert_eq!(cache.disk_stats(), (1_000, 10));

        // Byte cap 500 -> prune to <= 400 bytes: the 6 oldest go, the 4 newest stay.
        assert_eq!(cache.prune_disk(500, 100), 6);
        assert_eq!(cache.disk_stats(), (400, 4));
        for i in 0..6 {
            assert!(!dir.join(format!("f{i}.bin")).exists(), "f{i} should be evicted");
        }
        for i in 6..10 {
            assert!(dir.join(format!("f{i}.bin")).exists(), "f{i} should be kept");
        }

        // File cap 3 -> prune to <= 2 files (3 * 4 / 5): the 2 newest stay.
        assert_eq!(cache.prune_disk(u64::MAX, 3), 2);
        assert_eq!(cache.disk_stats(), (200, 2));
        assert!(dir.join("f8.bin").exists());
        assert!(dir.join("f9.bin").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn disk_hit_refreshes_mtime_so_pruning_is_lru() {
        let dir = temp_dir("zalo-media-cache-lru");
        let cache = MediaCache::new(dir.clone());

        let url = "https://invalid.example.invalid/old-but-used.png";
        let key = cache_key_for_url(validate_media_url(url).unwrap().as_str());
        let used = dir.join(format!("{key}.bin"));
        let unused = dir.join("newer-but-unused.bin");
        let base = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for (path, age) in [(&used, 0u64), (&unused, 10)] {
            fs::write(path, vec![7u8; 100]).unwrap();
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(base + Duration::from_secs(age))
                .unwrap();
        }

        // Disk hit on the oldest file should bump its mtime (on a blocking thread).
        cache.fetch_bytes(url).await.unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while fs::metadata(&used).unwrap().modified().unwrap() <= base + Duration::from_secs(10) {
            assert!(std::time::Instant::now() < deadline, "mtime was never refreshed");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // 200 bytes over a 150-byte cap (target 120): only the least recently used file goes.
        assert_eq!(cache.prune_disk(150, 100), 1);
        assert!(used.exists());
        assert!(!unused.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_fetches_of_one_url_share_a_single_http_request() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = temp_dir("zalo-media-cache-coalesce");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let body: &'static [u8] = b"\x89PNG\r\n\x1a\nCOALESCED";

        let server_requests = Arc::clone(&requests);
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let counter = Arc::clone(&server_requests);
                tokio::spawn(async move {
                    let mut req = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                        match sock.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => req.extend_from_slice(&buf[..n]),
                        }
                    }
                    counter.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(body).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let cache = Arc::new(MediaCache::with_client(dir.clone(), client));
        let url = format!("http://{addr}/avatar.png");

        let handles: Vec<_> = (0..5)
            .map(|_| {
                let cache = Arc::clone(&cache);
                let url = url.clone();
                tokio::spawn(async move { cache.fetch_bytes(&url).await })
            })
            .collect();
        for handle in handles {
            let got = handle.await.unwrap().expect("coalesced fetch should succeed");
            assert_eq!(got.as_ref(), body);
        }

        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert!(lock_ignoring_poison(&cache.inflight).is_empty());
        let key = cache_key_for_url(validate_media_url(&url).unwrap().as_str());
        assert_eq!(fs::read(dir.join(format!("{key}.bin"))).unwrap(), body);

        server.abort();
        let _ = fs::remove_dir_all(&dir);
    }
}
