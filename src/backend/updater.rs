//! In-app GitHub Releases auto-updater with SHA-256 checksum verification.
//!
//! Queries `ReptalicaReborn/zalom3uiwindows` latest GitHub Release, compares semantic versions,
//! selects the matching asset (`Zalo-Windows-Setup.exe` for installed mode,
//! `zalom3ui-windows-portable.zip` when `portable.flag` is present, or the
//! `zalom3ui-linux-<arch>.tar.gz` bundle on Linux), downloads it into `<app data>/updates/`, and
//! enforces SHA-256 verification whenever a digest or `SHA256SUMS.txt` is published.
//!
//! A verified download is staged in the background so "Restart to update" only has to swap it in:
//! - Linux and Windows portable: the new executable replaces the running one in place
//!   ([`replace_executable`]) and a fresh `--relaunch-after-update` process starts it.
//! - Windows installer: the NSIS installer runs silently (`/S`) and relaunches Zalỏ itself.
//!
//! Unverified downloads, read-only installs, AppImages and development builds fall back to
//! opening the download (folder) for a manual install.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::backend::core_manager::sanitize_filename;
use crate::backend::settings_store::rename_when_free;

/// Current crate version embedded at compile time.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Upstream GitHub repository checked for desktop releases.
pub const GITHUB_REPO: &str = "ReptalicaReborn/zalom3uiwindows";

/// Maximum accepted update artifact size (250 MiB).
const MAX_UPDATE_BYTES: usize = 250 * 1024 * 1024;

/// A download with no new data for this long is given up.
const DOWNLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(60);
/// Upper bound for one whole download, however slow the connection.
const DOWNLOAD_TOTAL_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);

/// Executable names inside the release bundles (`cargo build --bin zalom3ui-windows`).
#[cfg(target_os = "linux")]
const LINUX_BINARY_NAMES: &[&str] = &["zalom3ui-windows", "zalom3ui"];
const WINDOWS_BINARY_NAME: &str = "zalom3ui-windows.exe";

/// CLI flag for the process that starts the new version once the old one has exited.
pub const RELAUNCH_FLAG: &str = "--relaunch-after-update";

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
    /// Native GitHub Releases API digest field (`"sha256:<64 hex>"`), when present.
    #[serde(default)]
    pub digest: Option<String>,
}

/// Summary of the latest GitHub Release relative to [`CURRENT_VERSION`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: String,
    pub title: String,
    pub notes: String,
    pub html_url: String,
    pub asset_name: Option<String>,
    pub download_url: Option<String>,
    pub expected_sha256: Option<String>,
    pub has_update: bool,
    pub is_portable: bool,
}

/// How a downloaded update is applied when the user picks "Restart to update".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallMethod {
    /// Swap the verified executable already extracted to `staged` into `target`, then relaunch.
    ReplaceExecutable { staged: PathBuf, target: PathBuf },
    /// Run the verified NSIS installer silently; it closes the daemon and relaunches Zalỏ.
    SilentInstaller,
    /// Self-install isn't safe here (`reason` says why): open the download for a manual install.
    Manual { reason: String },
}

/// A downloaded (and, when possible, verified and staged) update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedUpdate {
    /// The downloaded release asset.
    pub path: PathBuf,
    pub sha256_verified: bool,
    pub is_portable: bool,
    pub method: InstallMethod,
}

impl PreparedUpdate {
    /// Whether "Restart to update" installs it without further steps.
    pub fn installs_automatically(&self) -> bool {
        !matches!(self.method, InstallMethod::Manual { .. })
    }
}

/// UI state machine for the in-app updater (Settings → Account).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate {
        latest_version: String,
    },
    Available(ReleaseInfo),
    Downloading {
        version: String,
    },
    ReadyToInstall {
        version: String,
        update: PreparedUpdate,
    },
    /// Swapping the new version in before the app restarts.
    Installing {
        version: String,
    },
    Error(String),
}

/// Returns true when the current installation is running in portable mode (`portable.flag`).
pub fn is_portable_install() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|dir| dir.join("portable.flag").exists()))
        .unwrap_or(false)
}

/// Parses a semantic version like `"v0.2.1"` or `"1.0.0-beta.2"` into `(major, minor, patch, pre)`.
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64, String)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let (core, pre) = match trimmed.split_once('-') {
        Some((c, p)) => (c, p.split('+').next().unwrap_or(p).to_string()),
        None => (trimmed.split('+').next().unwrap_or(trimmed), String::new()),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch, pre))
}

/// Returns `true` when `candidate` is strictly newer than `current` under SemVer rules.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let (Some(cur), Some(cand)) = (parse_semver(current), parse_semver(candidate)) else {
        return false;
    };
    let cur_num = (cur.0, cur.1, cur.2);
    let cand_num = (cand.0, cand.1, cand.2);
    if cand_num != cur_num {
        return cand_num > cur_num;
    }
    // Same major.minor.patch: stable (empty pre-release) > pre-release.
    match (cur.3.is_empty(), cand.3.is_empty()) {
        (false, true) => true,
        (true, false) => false,
        (true, true) => false,
        (false, false) => cand.3 > cur.3,
    }
}

/// Extracts a 64-char lowercase SHA-256 hex digest from GitHub's `"sha256:<hex>"` field.
pub fn parse_github_digest(digest: Option<&str>) -> Option<String> {
    let raw = digest?.trim();
    let hex_part = raw
        .strip_prefix("sha256:")
        .or_else(|| raw.strip_prefix("SHA256:"))
        .unwrap_or(raw)
        .trim();
    if hex_part.len() == 64 && hex_part.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(hex_part.to_ascii_lowercase())
    } else {
        None
    }
}

/// Parses a `SHA256SUMS.txt` or `.sha256` file for the checksum of `asset_name`.
pub fn parse_sha256_sums(text: &str, asset_name: &str) -> Option<String> {
    let target = asset_name.trim().to_ascii_lowercase();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        if let Some(file_part) = parts.next() {
            let cleaned = file_part
                .trim_start_matches('*')
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(file_part)
                .to_ascii_lowercase();
            if cleaned == target {
                return Some(hash.to_ascii_lowercase());
            }
        } else if text.lines().count() == 1 {
            // Single-hash `.sha256` file without filename.
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Selects the release asset for the current OS (see [`select_windows_release_asset`] and
/// [`select_linux_release_asset`]).
pub fn select_release_asset(assets: &[GitHubAsset], portable: bool) -> Option<&GitHubAsset> {
    if cfg!(target_os = "linux") {
        select_linux_release_asset(assets)
    } else {
        select_windows_release_asset(assets, portable)
    }
}

/// Selects a Linux bundle matching the current CPU architecture (`x86_64`/`amd64`,
/// `aarch64`/`arm64`), falling back only to an arch-neutral `*linux*` bundle (never a different
/// architecture's binary).
pub fn select_linux_release_asset(assets: &[GitHubAsset]) -> Option<&GitHubAsset> {
    let is_bundle = |n: &str| {
        n.contains("linux") && (n.ends_with(".tar.gz") || n.ends_with(".appimage"))
    };
    let arch_aliases: &[&str] = match std::env::consts::ARCH {
        "x86_64" => &["x86_64", "amd64", "x64"],
        "aarch64" => &["aarch64", "arm64"],
        other => &[other],
    };
    let other_arches: &[&str] = match std::env::consts::ARCH {
        "x86_64" => &["aarch64", "arm64", "armv7", "riscv64", "i686", "x86-32"],
        "aarch64" => &["x86_64", "amd64", "x64", "armv7", "riscv64", "i686"],
        _ => &["x86_64", "amd64", "aarch64", "arm64"],
    };
    assets
        .iter()
        .find(|a| {
            let n = a.name.to_ascii_lowercase();
            is_bundle(&n) && arch_aliases.iter().any(|tag| n.contains(tag))
        })
        .or_else(|| {
            assets.iter().find(|a| {
                let n = a.name.to_ascii_lowercase();
                is_bundle(&n) && !other_arches.iter().any(|tag| n.contains(tag))
            })
        })
}

/// Selects the best Windows release asset for installer vs. portable mode.
pub fn select_windows_release_asset(assets: &[GitHubAsset], portable: bool) -> Option<&GitHubAsset> {
    if portable {
        assets
            .iter()
            .find(|a| {
                let n = a.name.to_ascii_lowercase();
                n.contains("portable") && n.ends_with(".zip")
            })
            .or_else(|| {
                assets
                    .iter()
                    .find(|a| a.name.to_ascii_lowercase().ends_with(".zip"))
            })
    } else {
        assets
            .iter()
            .find(|a| {
                let n = a.name.to_ascii_lowercase();
                n.contains("setup") && n.ends_with(".exe")
            })
            .or_else(|| {
                assets
                    .iter()
                    .find(|a| a.name.to_ascii_lowercase().ends_with(".exe"))
            })
    }
}

/// Verifies that `bytes` hashes to `expected_hex` (case-insensitive 64-char SHA-256).
pub fn verify_sha256_bytes(bytes: &[u8], expected_hex: &str) -> Result<(), String> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("Invalid expected SHA-256 digest".to_string());
    }
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let actual = hex::encode(hasher.finalize());
    if actual != expected {
        return Err(format!(
            "SHA-256 mismatch! Expected {expected}, got {actual}"
        ));
    }
    Ok(())
}

/// Validates that a release download URL uses HTTPS on an official GitHub release host.
pub fn validate_release_download_url(raw: &str) -> Result<url::Url, String> {
    let parsed = url::Url::parse(raw.trim()).map_err(|e| format!("Invalid update URL: {e}"))?;
    if parsed.scheme() != "https" {
        return Err("Update download URL must use HTTPS".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "Update URL missing host".to_string())?
        .to_ascii_lowercase();
    let allowed = host == "github.com"
        || host.ends_with(".githubusercontent.com")
        || host.ends_with(".github.com");
    if !allowed {
        return Err(format!("Refusing update download from untrusted host '{host}'"));
    }
    Ok(parsed)
}

/// Queries GitHub Releases API for the latest release of [`GITHUB_REPO`].
pub async fn check_latest_release(
    client: &reqwest::Client,
    portable: bool,
) -> Result<ReleaseInfo, String> {
    let api_url = format!("https://api.github.com/repos/{GITHUB_REPO}/releases/latest");
    let resp = client
        .get(&api_url)
        .header("User-Agent", format!("zalom3ui-windows/{CURRENT_VERSION}"))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Update check failed: {e}"))?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err("No stable GitHub release is available to compare.".to_string());
    }

    if !resp.status().is_success() {
        return Err(format!("Update check failed: GitHub returned HTTP {}", resp.status()));
    }

    let release: GitHubRelease = resp
        .json()
        .await
        .map_err(|e| format!("Update check failed: GitHub sent an unreadable reply ({e})"))?;

    let version = release
        .tag_name
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_string();
    let has_update = is_newer_version(CURRENT_VERSION, &version);
    let selected = select_release_asset(&release.assets, portable);

    let mut expected_sha256 = selected.and_then(|a| parse_github_digest(a.digest.as_deref()));

    // Fallback: look for a companion `SHA256SUMS.txt` or `<asset>.sha256` release asset.
    if expected_sha256.is_none() {
        if let Some(asset) = selected {
            let checksum_asset = release.assets.iter().find(|a| {
                let n = a.name.to_ascii_lowercase();
                n == "sha256sums.txt"
                    || n == "sha256sums"
                    || n == format!("{}.sha256", asset.name.to_ascii_lowercase())
            });
            if let Some(cs) = checksum_asset {
                if validate_release_download_url(&cs.browser_download_url).is_ok() {
                    if let Ok(r) = client
                        .get(&cs.browser_download_url)
                        .header("User-Agent", format!("zalom3ui-windows/{CURRENT_VERSION}"))
                        .send()
                        .await
                    {
                        if let Ok(body) = r.text().await {
                            expected_sha256 = parse_sha256_sums(&body, &asset.name);
                        }
                    }
                }
            }
        }
    }

    let notes = release
        .body
        .unwrap_or_default()
        .lines()
        .take(12)
        .collect::<Vec<_>>()
        .join("\n");

    Ok(ReleaseInfo {
        tag_name: release.tag_name.clone(),
        version,
        title: release
            .name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(release.tag_name),
        notes,
        html_url: if release.html_url.is_empty() {
            format!("https://github.com/{GITHUB_REPO}/releases")
        } else {
            release.html_url
        },
        asset_name: selected.map(|a| a.name.clone()),
        download_url: selected.map(|a| a.browser_download_url.clone()),
        expected_sha256,
        has_update,
        is_portable: portable,
    })
}

/// Folder for downloaded updates inside the user's own app data (never the shared temp dir,
/// where another local user could swap files between verification and installation).
pub fn updates_dir() -> PathBuf {
    crate::backend::settings_store::resolve_app_root_dir().join("updates")
}

fn version_dir(root: &Path, version: &str) -> PathBuf {
    root.join(sanitize_filename(&format!("v{version}")))
}

/// Deletes downloaded updates for every version except `keep_version` (all when `None`).
pub fn prune_updates(keep_version: Option<&str>) {
    prune_updates_in(&updates_dir(), keep_version);
}

fn prune_updates_in(root: &Path, keep_version: Option<&str>) {
    let keep = keep_version.map(|v| version_dir(root, v));
    let Ok(entries) = fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if keep.as_deref() == Some(path.as_path()) {
            continue;
        }
        let _ = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
    }
}

fn sha256_file(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(hex::encode(hasher.finalize()))
}

/// Whether `path` already holds a download matching `expected_hex` (so it isn't fetched again).
fn cached_download_matches(path: &Path, expected_hex: &str) -> bool {
    sha256_file(path).is_some_and(|actual| actual.eq_ignore_ascii_case(expected_hex.trim()))
}

/// Writes `bytes` to `path` via a sibling temp file + rename, so a partial write never looks
/// like a finished download or executable.
fn write_atomically(path: &Path, bytes: &[u8], executable: bool) -> Result<(), String> {
    let dir = path.parent().ok_or_else(|| "Update path has no parent folder".to_string())?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("update");
    let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
    let write = || -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        #[cfg(unix)]
        if executable {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        file.sync_all()?;
        drop(file);
        rename_when_free(&tmp, path)
    };
    #[cfg(not(unix))]
    let _ = executable;
    write().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Failed writing {}: {e}", path.display())
    })
}

/// Downloads `url` into memory. The client's own 30 s limit covers a whole request, too short for
/// an update on a slow connection, so this one only gives up when no data arrives for `stall`.
async fn fetch_limited(
    client: &reqwest::Client,
    url: url::Url,
    max_bytes: usize,
    stall: Duration,
) -> Result<Vec<u8>, String> {
    let too_big = || format!("Update asset exceeds {} MiB safety limit", max_bytes / (1024 * 1024));
    let stalled = |_| "The update download stalled. Check your connection and try again.".to_string();
    let request = client
        .get(url)
        .header("User-Agent", format!("zalom3ui-windows/{CURRENT_VERSION}"))
        .timeout(DOWNLOAD_TOTAL_TIMEOUT)
        .send();
    let mut resp = tokio::time::timeout(stall, request)
        .await
        .map_err(stalled)?
        .map_err(|e| format!("Failed to download update: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Update download returned HTTP {}", resp.status()));
    }
    let len = resp.content_length().unwrap_or(0);
    if len > max_bytes as u64 {
        return Err(too_big());
    }
    let mut bytes = Vec::with_capacity(len as usize);
    while let Some(chunk) = tokio::time::timeout(stall, resp.chunk())
        .await
        .map_err(stalled)?
        .map_err(|e| format!("Failed reading update download: {e}"))?
    {
        if bytes.len() + chunk.len() > max_bytes {
            return Err(too_big());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Downloads the selected release asset into `<app data>/updates/v<version>/`, enforcing SHA-256
/// verification when a checksum is published. A matching earlier download is reused.
/// Returns the file path and whether its checksum was verified.
pub async fn download_and_verify_release(
    client: &reqwest::Client,
    info: &ReleaseInfo,
) -> Result<(PathBuf, bool), String> {
    let url_str = info
        .download_url
        .as_deref()
        .ok_or_else(|| "Release has no downloadable asset for this platform".to_string())?;
    let parsed = validate_release_download_url(url_str)?;

    let root = updates_dir();
    let dir = version_dir(&root, &info.version);
    let target = dir.join(sanitize_filename(
        info.asset_name.as_deref().unwrap_or("Zalo-Windows-Setup.exe"),
    ));

    if let Some(expected) = info.expected_sha256.clone() {
        let cached = target.clone();
        let reuse = tokio::task::spawn_blocking(move || cached_download_matches(&cached, &expected))
            .await
            .unwrap_or(false);
        if reuse {
            return Ok((target, true));
        }
    }

    let bytes = fetch_limited(client, parsed, MAX_UPDATE_BYTES, DOWNLOAD_STALL_TIMEOUT).await?;

    let sha256_verified = if let Some(expected) = info.expected_sha256.as_deref() {
        verify_sha256_bytes(&bytes, expected)?;
        true
    } else {
        false
    };

    let version = info.version.clone();
    let path = target.clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        prune_updates_in(&root, Some(&version));
        fs::create_dir_all(path.parent().unwrap_or(&root))
            .map_err(|e| format!("Failed to create update directory: {e}"))?;
        write_atomically(&path, &bytes, false)
    })
    .await
    .map_err(|e| format!("Update write task failed: {e}"))??;

    Ok((target, sha256_verified))
}

/// Strips the ` (deleted)` suffix Linux adds to `/proc/self/exe` once the file was replaced.
fn strip_deleted_suffix(exe: PathBuf) -> PathBuf {
    match exe.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(stripped) => PathBuf::from(stripped),
        None => exe,
    }
}

/// The installed executable's path (still correct after it has been replaced on Linux).
pub fn installed_exe_path() -> Result<PathBuf, String> {
    std::env::current_exe()
        .map(strip_deleted_suffix)
        .map_err(|e| format!("Couldn't locate the Zalỏ executable: {e}"))
}

/// Why `target` mustn't be replaced in place, if anything.
fn self_replace_blocker(target: &Path) -> Option<String> {
    if std::env::var_os("APPIMAGE").is_some() {
        return Some("AppImage builds can't replace themselves".to_string());
    }
    let parent = target.parent()?;
    let profile = parent.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let in_cargo_target = parent
        .parent()
        .and_then(|p| p.file_name())
        .is_some_and(|n| n == "target")
        && (profile == "debug" || profile == "release" || profile.starts_with("release-"));
    if in_cargo_target {
        return Some("Development builds aren't replaced automatically".to_string());
    }
    let probe = parent.join(format!(".zalom3ui-write-test-{}", std::process::id()));
    match fs::File::create(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            None
        }
        Err(_) => Some(format!("{} isn't writable", parent.display())),
    }
}

/// Extracts the Linux executable from a `zalom3ui-linux-*.tar.gz` bundle into `dest`.
#[cfg(target_os = "linux")]
fn extract_linux_binary(archive: &Path, dest: &Path) -> Result<(), String> {
    let file = fs::File::open(archive).map_err(|e| format!("Couldn't open the update: {e}"))?;
    let mut bundle = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let entries = bundle
        .entries()
        .map_err(|e| format!("The update archive is unreadable: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("The update archive is unreadable: {e}"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let is_binary = entry
            .path()
            .ok()
            .and_then(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
            .is_some_and(|n| LINUX_BINARY_NAMES.contains(&n.as_str()));
        if !is_binary {
            continue;
        }
        let mut bytes = Vec::new();
        entry
            .take(MAX_UPDATE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Couldn't unpack the update: {e}"))?;
        if bytes.len() > MAX_UPDATE_BYTES {
            return Err("Update executable exceeds 250 MiB safety limit".to_string());
        }
        if !bytes.starts_with(b"\x7fELF") {
            return Err("The update bundle's executable isn't a Linux program".to_string());
        }
        return write_atomically(dest, &bytes, true);
    }
    Err("The update bundle doesn't contain the Zalỏ executable".to_string())
}

/// Extracts `zalom3ui-windows.exe` from the portable ZIP into `dest`.
#[cfg_attr(not(windows), allow(dead_code))]
fn extract_windows_exe(archive: &Path, dest: &Path) -> Result<(), String> {
    let file = fs::File::open(archive).map_err(|e| format!("Couldn't open the update: {e}"))?;
    let mut zip =
        zip::ZipArchive::new(file).map_err(|e| format!("The update ZIP is unreadable: {e}"))?;
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|e| format!("The update ZIP is unreadable: {e}"))?;
        let is_exe = entry.is_file()
            && entry
                .enclosed_name()
                .and_then(|p| p.file_name().map(|n| n.eq_ignore_ascii_case(WINDOWS_BINARY_NAME)))
                .unwrap_or(false);
        if !is_exe {
            continue;
        }
        let mut bytes = Vec::new();
        entry
            .take(MAX_UPDATE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Couldn't unpack the update: {e}"))?;
        if bytes.len() > MAX_UPDATE_BYTES {
            return Err("Update executable exceeds 250 MiB safety limit".to_string());
        }
        if !bytes.starts_with(b"MZ") {
            return Err("The update ZIP's executable isn't a Windows program".to_string());
        }
        return write_atomically(dest, &bytes, false);
    }
    Err(format!("The update ZIP doesn't contain {WINDOWS_BINARY_NAME}"))
}

/// Decides how a downloaded update will be installed and, for in-place updates, extracts the new
/// executable next to the download so "Restart to update" only has to swap it in. Blocking.
pub fn stage_update(path: PathBuf, sha256_verified: bool, is_portable: bool) -> PreparedUpdate {
    let method = if !sha256_verified {
        InstallMethod::Manual {
            reason: "The release has no published checksum, so it can't be installed automatically."
                .to_string(),
        }
    } else if cfg!(windows) && !is_portable {
        InstallMethod::SilentInstaller
    } else {
        stage_executable(&path).unwrap_or_else(|reason| InstallMethod::Manual { reason })
    };
    PreparedUpdate { path, sha256_verified, is_portable, method }
}

fn stage_executable(download: &Path) -> Result<InstallMethod, String> {
    let target = installed_exe_path()?;
    if let Some(reason) = self_replace_blocker(&target) {
        return Err(reason);
    }
    let dir = download
        .parent()
        .ok_or_else(|| "Update path has no parent folder".to_string())?;
    let name = download.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    #[cfg(target_os = "linux")]
    {
        if !name.ends_with(".tar.gz") {
            return Err("Only the .tar.gz bundle can be installed automatically.".to_string());
        }
        let staged = dir.join(LINUX_BINARY_NAMES[0]);
        extract_linux_binary(download, &staged)?;
        Ok(InstallMethod::ReplaceExecutable { staged, target })
    }
    #[cfg(not(target_os = "linux"))]
    {
        if !name.ends_with(".zip") {
            return Err("Only the portable ZIP can be installed in place.".to_string());
        }
        let staged = dir.join(WINDOWS_BINARY_NAME);
        extract_windows_exe(download, &staged)?;
        Ok(InstallMethod::ReplaceExecutable { staged, target })
    }
}

/// Atomically replaces `target` with a copy of `staged`.
///
/// On Unix the copy is renamed over `target`; processes already running the old file keep their
/// copy. Windows can't overwrite a running executable but can rename it, so the old file moves to
/// `<target>.old` (removed on the next start by [`cleanup_replaced_executable`]).
pub fn replace_executable(staged: &Path, target: &Path) -> Result<(), String> {
    let bytes = fs::read(staged).map_err(|e| format!("Staged update is missing: {e}"))?;
    let dir = target
        .parent()
        .ok_or_else(|| "Executable path has no parent folder".to_string())?;
    let name = target.file_name().and_then(|n| n.to_str()).unwrap_or("zalom3ui");
    let incoming = dir.join(format!(".{name}.new-{}", std::process::id()));
    write_atomically(&incoming, &bytes, true)?;

    #[cfg(windows)]
    {
        let old = target.with_extension("exe.old");
        let _ = fs::remove_file(&old);
        if let Err(e) = rename_when_free(target, &old) {
            let _ = fs::remove_file(&incoming);
            return Err(format!("Couldn't move the running Zalỏ aside: {e}"));
        }
        if let Err(e) = rename_when_free(&incoming, target) {
            let _ = rename_when_free(&old, target);
            let _ = fs::remove_file(&incoming);
            return Err(format!("Couldn't install the update: {e}"));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::rename(&incoming, target).map_err(|e| {
            let _ = fs::remove_file(&incoming);
            format!("Couldn't install the update: {e}")
        })
    }
}

/// Removes the `<exe>.old` file a previous in-place Windows update left behind.
pub fn cleanup_replaced_executable() {
    #[cfg(windows)]
    if let Ok(exe) = installed_exe_path() {
        let _ = fs::remove_file(exe.with_extension("exe.old"));
    }
}

/// Installs a prepared update and schedules the relaunch. On success the caller must quit so
/// the new version can start. [`InstallMethod::Manual`] updates go through
/// [`open_manual_update`] instead.
pub fn apply_update(update: &PreparedUpdate) -> Result<(), String> {
    match &update.method {
        InstallMethod::ReplaceExecutable { staged, target } => {
            replace_executable(staged, target)?;
            crate::backend::daemon::spawn_detached(target, &[RELAUNCH_FLAG])
                .map_err(|e| format!("Update installed, but Zalỏ couldn't restart: {e}"))
        }
        InstallMethod::SilentInstaller => {
            if !update.path.exists() {
                return Err("Downloaded installer no longer exists".to_string());
            }
            crate::backend::daemon::spawn_detached(&update.path, &["/S"])
                .map_err(|e| format!("Failed to start the installer: {e}"))
        }
        InstallMethod::Manual { .. } => Err("This update has to be installed manually".to_string()),
    }
}

/// Opens a download that can't be installed automatically: runs the Windows installer
/// interactively, or opens the folder holding the Linux bundle / portable ZIP.
/// Returns a status message and whether the app should quit (so the installer can replace it).
pub fn open_manual_update(update: &PreparedUpdate) -> Result<(String, bool), String> {
    let path = &update.path;
    if !path.exists() {
        return Err("Downloaded update file no longer exists".to_string());
    }
    if cfg!(windows) && !update.is_portable {
        open::that(path).map_err(|e| format!("Failed to launch installer: {e}"))?;
        Ok((format!("Launched installer: {}", path.display()), true))
    } else {
        let dir = path.parent().unwrap_or(path);
        open::that(dir).map_err(|e| format!("Failed to open update folder: {e}"))?;
        Ok((format!("Opened update folder: {}", dir.display()), false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zalo-updater-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn downloads_outlast_the_client_timeout_but_not_a_stall_or_the_size_limit() {
        use axum::{body::Body, routing::get, Router};
        // Sends 5 chunks of 4 bytes, one every `gap` ms.
        let drip = |gap: u64| {
            move || async move {
                Body::from_stream(futures_util::stream::unfold(0, move |i| async move {
                    if i == 5 {
                        return None;
                    }
                    tokio::time::sleep(Duration::from_millis(gap)).await;
                    Some((Ok::<_, std::io::Error>("data"), i + 1))
                }))
            }
        };
        let app = Router::new().route("/slow", get(drip(100))).route("/stall", get(drip(5_000)));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(250))
            .build()
            .unwrap();
        let url = |path: &str| url::Url::parse(&format!("{base}{path}")).unwrap();
        let stall = Duration::from_secs(1);

        let bytes = fetch_limited(&client, url("/slow"), 1024, stall).await.unwrap();
        assert_eq!(bytes, b"data".repeat(5));
        assert!(fetch_limited(&client, url("/slow"), 10, stall).await.unwrap_err().contains("limit"));
        assert!(fetch_limited(&client, url("/stall"), 1024, stall).await.unwrap_err().contains("stalled"));
        assert!(fetch_limited(&client, url("/none"), 1024, stall).await.unwrap_err().contains("404"));
        server.abort();
    }

    #[test]
    fn strips_linux_deleted_suffix_from_replaced_exe() {
        assert_eq!(
            strip_deleted_suffix(PathBuf::from("/home/u/.local/bin/zalom3ui (deleted)")),
            PathBuf::from("/home/u/.local/bin/zalom3ui")
        );
        assert_eq!(
            strip_deleted_suffix(PathBuf::from("/home/u/.local/bin/zalom3ui")),
            PathBuf::from("/home/u/.local/bin/zalom3ui")
        );
    }

    #[test]
    fn refuses_to_replace_cargo_builds_but_allows_user_installs() {
        let root = scratch_dir("blocker");
        let dev = root.join("target").join("release-linux");
        fs::create_dir_all(&dev).unwrap();
        assert!(self_replace_blocker(&dev.join("zalom3ui-windows")).is_some());

        let bin = root.join(".local").join("bin");
        fs::create_dir_all(&bin).unwrap();
        assert_eq!(self_replace_blocker(&bin.join("zalom3ui")), None);
        // The writability probe leaves nothing behind.
        assert_eq!(fs::read_dir(&bin).unwrap().count(), 0);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o555)).unwrap();
            let blocked = self_replace_blocker(&bin.join("zalom3ui"));
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(blocked.is_some_and(|r| r.contains("isn't writable")));
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "linux")]
    fn linux_bundle(path: &Path, binary: Option<&[u8]>) {
        let gz = flate2::write::GzEncoder::new(
            fs::File::create(path).unwrap(),
            flate2::Compression::fast(),
        );
        let mut builder = tar::Builder::new(gz);
        let mut add = |name: &str, data: &[u8], mode: u32| {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(mode);
            header.set_cksum();
            builder.append_data(&mut header, name, data).unwrap();
        };
        add("zalom3ui-linux-x86_64/install.sh", b"#!/usr/bin/env bash\n", 0o755);
        if let Some(bin) = binary {
            add("zalom3ui-linux-x86_64/zalom3ui-windows", bin, 0o755);
        }
        builder.into_inner().unwrap().finish().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn extracts_the_executable_from_the_linux_bundle() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch_dir("tar");
        let elf = b"\x7fELF\x02\x01\x01 new zalom3ui build".to_vec();

        let good = dir.join("zalom3ui-linux-x86_64.tar.gz");
        linux_bundle(&good, Some(&elf));
        let staged = dir.join("zalom3ui-windows");
        extract_linux_binary(&good, &staged).unwrap();
        assert_eq!(fs::read(&staged).unwrap(), elf);
        assert_eq!(fs::metadata(&staged).unwrap().permissions().mode() & 0o777, 0o755);

        let not_elf = dir.join("not-elf.tar.gz");
        linux_bundle(&not_elf, Some(b"#!/bin/sh\necho hi"));
        assert!(extract_linux_binary(&not_elf, &dir.join("x")).is_err());

        let missing = dir.join("missing.tar.gz");
        linux_bundle(&missing, None);
        assert!(extract_linux_binary(&missing, &dir.join("y")).is_err());
        assert!(!dir.join("x").exists() && !dir.join("y").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_the_executable_from_the_portable_zip() {
        use zip::write::SimpleFileOptions;
        let dir = scratch_dir("zip");
        let archive = dir.join("zalom3ui-windows-portable.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
        zip.start_file("portable.flag", SimpleFileOptions::default()).unwrap();
        zip.start_file("zalom3ui-windows.exe", SimpleFileOptions::default()).unwrap();
        zip.write_all(b"MZ\x90\x00 new windows build").unwrap();
        zip.finish().unwrap();

        let staged = dir.join("zalom3ui-windows.exe");
        extract_windows_exe(&archive, &staged).unwrap();
        assert_eq!(fs::read(&staged).unwrap(), b"MZ\x90\x00 new windows build");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn replaces_the_executable_atomically_while_it_is_open() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch_dir("swap");
        let target = dir.join("zalom3ui");
        let staged = dir.join("staged");
        fs::write(&target, b"old build").unwrap();
        fs::write(&staged, b"\x7fELF new build").unwrap();
        // Stands in for the running process mapping the old binary.
        let mut running = fs::File::open(&target).unwrap();

        replace_executable(&staged, &target).unwrap();

        assert_eq!(fs::read(&target).unwrap(), b"\x7fELF new build");
        assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o755);
        let mut old = Vec::new();
        running.read_to_end(&mut old).unwrap();
        assert_eq!(old, b"old build");
        let mut names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["staged", "zalom3ui"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prunes_old_downloads_and_reuses_matching_ones() {
        let root = scratch_dir("prune");
        let keep = version_dir(&root, "0.2.0");
        fs::create_dir_all(&keep).unwrap();
        fs::create_dir_all(version_dir(&root, "0.1.9")).unwrap();
        fs::write(root.join("stray.tmp"), b"x").unwrap();
        let asset = keep.join("zalom3ui-linux-x86_64.tar.gz");
        fs::write(&asset, b"bundle").unwrap();

        prune_updates_in(&root, Some("0.2.0"));
        let left: Vec<_> = fs::read_dir(&root).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(left, vec![keep.clone()]);

        let mut h = Sha256::new();
        h.update(b"bundle");
        let digest = hex::encode(h.finalize());
        assert!(cached_download_matches(&asset, &digest.to_uppercase()));
        assert!(!cached_download_matches(&asset, &"0".repeat(64)));
        assert!(!cached_download_matches(&keep.join("missing"), &digest));

        prune_updates_in(&root, None);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unverified_downloads_are_never_installed_automatically() {
        let update = stage_update(PathBuf::from("/nonexistent/zalom3ui.tar.gz"), false, false);
        assert!(!update.installs_automatically());
        assert!(apply_update(&update).is_err());
    }

    #[test]
    fn semver_comparison_handles_tags_and_prereleases() {
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(is_newer_version("0.2.0-beta.1", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.2.0-beta.1"));
        assert!(!is_newer_version("0.1.0", "v0.1.0"));
        assert!(!is_newer_version("1.0.0", "0.9.9"));
    }

    #[test]
    fn parses_github_digest_and_sha256sums_lines() {
        let hex64 = "a".repeat(64);
        assert_eq!(
            parse_github_digest(Some(&format!("sha256:{}", hex64.to_uppercase()))),
            Some(hex64.clone())
        );
        assert_eq!(parse_github_digest(Some("sha256:short")), None);

        let sums = format!(
            "# release checksums\n{hex64}  Zalo-Windows-Setup.exe\n{} *zalom3ui-windows-portable.zip\n",
            "b".repeat(64)
        );
        assert_eq!(
            parse_sha256_sums(&sums, "Zalo-Windows-Setup.exe"),
            Some(hex64)
        );
        assert_eq!(
            parse_sha256_sums(&sums, "zalom3ui-windows-portable.zip"),
            Some("b".repeat(64))
        );
        assert_eq!(parse_sha256_sums(&sums, "missing.exe"), None);
    }

    #[test]
    fn selects_linux_bundle_for_current_arch_or_none() {
        let asset = |name: &str| GitHubAsset {
            name: name.into(),
            browser_download_url: format!("https://github.com/x/y/releases/download/v1/{name}"),
            size: 1,
            digest: None,
        };
        let arch = std::env::consts::ARCH;
        let other = if arch == "x86_64" { "aarch64" } else { "x86_64" };
        let assets = vec![
            asset("Zalo-Windows-Setup.exe"),
            asset(&format!("zalom3ui-linux-{other}.tar.gz")),
            asset(&format!("zalom3ui-linux-{arch}.tar.gz")),
        ];
        assert_eq!(
            select_linux_release_asset(&assets).map(|a| a.name.clone()),
            Some(format!("zalom3ui-linux-{arch}.tar.gz"))
        );
        // Must not fall back to another CPU architecture's Linux bundle.
        assert!(select_linux_release_asset(&assets[..2]).is_none());
        assert!(select_linux_release_asset(&assets[..1]).is_none());
    }

    #[test]
    fn selects_portable_zip_or_installer_exe_and_verifies_sha256() {
        let assets = vec![
            GitHubAsset {
                name: "zalom3ui-windows-portable.zip".into(),
                browser_download_url: "https://github.com/ReptalicaReborn/zalom3uiwindows/releases/download/v0.2.0/zalom3ui-windows-portable.zip".into(),
                size: 100,
                digest: None,
            },
            GitHubAsset {
                name: "Zalo-Windows-Setup.exe".into(),
                browser_download_url: "https://github.com/ReptalicaReborn/zalom3uiwindows/releases/download/v0.2.0/Zalo-Windows-Setup.exe".into(),
                size: 200,
                digest: None,
            },
        ];

        assert_eq!(
            select_windows_release_asset(&assets, false).map(|a| a.name.as_str()),
            Some("Zalo-Windows-Setup.exe")
        );
        assert_eq!(
            select_windows_release_asset(&assets, true).map(|a| a.name.as_str()),
            Some("zalom3ui-windows-portable.zip")
        );

        let payload = b"hello zalom3ui update";
        let mut h = Sha256::new();
        h.update(payload);
        let good = hex::encode(h.finalize());
        assert!(verify_sha256_bytes(payload, &good).is_ok());
        assert!(verify_sha256_bytes(payload, &"0".repeat(64)).is_err());

        assert!(validate_release_download_url("https://github.com/ReptalicaReborn/zalom3uiwindows/releases/download/v0.2.0/Zalo-Windows-Setup.exe").is_ok());
        assert!(validate_release_download_url("http://github.com/foo").is_err());
        assert!(validate_release_download_url("https://evil.example/foo.exe").is_err());
    }
}
