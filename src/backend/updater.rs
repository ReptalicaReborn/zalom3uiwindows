//! In-app GitHub Releases auto-updater with SHA-256 checksum verification.
//!
//! Queries `ReptalicaReborn/zalom3uiwindows` latest GitHub Release, compares semantic versions,
//! selects the matching Windows asset (`Zalo-Windows-Setup.exe` for installed mode or
//! `zalom3ui-windows-portable.zip` when `portable.flag` is present), downloads to a temporary
//! update folder, and enforces SHA-256 verification whenever a digest or `SHA256SUMS.txt` is
//! published alongside the release.
//!
//! On Linux it selects a `*linux*.tar.gz` / `*.AppImage` asset instead and, once verified,
//! opens its folder (no self-replacement); without one the UI links to the release page.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::backend::core_manager::sanitize_filename;

/// Current crate version embedded at compile time.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Upstream GitHub repository checked for desktop releases.
pub const GITHUB_REPO: &str = "ReptalicaReborn/zalom3uiwindows";

/// Maximum accepted update artifact size (250 MiB).
const MAX_UPDATE_BYTES: usize = 250 * 1024 * 1024;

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
        path: PathBuf,
        sha256_verified: bool,
        is_portable: bool,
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
        return Ok(ReleaseInfo {
            tag_name: format!("v{CURRENT_VERSION}"),
            version: CURRENT_VERSION.to_string(),
            title: "No GitHub releases published yet".to_string(),
            notes: String::new(),
            html_url: format!("https://github.com/{GITHUB_REPO}/releases"),
            asset_name: None,
            download_url: None,
            expected_sha256: None,
            has_update: false,
            is_portable: portable,
        });
    }

    if !resp.status().is_success() {
        return Err(format!("GitHub Releases API returned HTTP {}", resp.status()));
    }

    let release: GitHubRelease = resp
        .json()
        .await
        .map_err(|e| format!("Invalid GitHub Releases JSON: {e}"))?;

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

/// Downloads the selected release asset, enforces SHA-256 verification when published,
/// and saves it to `%TEMP%/zalom3ui-update/`.
pub async fn download_and_verify_release(
    client: &reqwest::Client,
    info: &ReleaseInfo,
) -> Result<(PathBuf, bool), String> {
    let url_str = info
        .download_url
        .as_deref()
        .ok_or_else(|| "Release has no downloadable asset for this platform".to_string())?;
    let parsed = validate_release_download_url(url_str)?;

    let resp = client
        .get(parsed)
        .header("User-Agent", format!("zalom3ui-windows/{CURRENT_VERSION}"))
        .send()
        .await
        .map_err(|e| format!("Failed to download update: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Update download returned HTTP {}", resp.status()));
    }
    if let Some(len) = resp.content_length() {
        if len as usize > MAX_UPDATE_BYTES {
            return Err("Update asset exceeds 250 MiB safety limit".to_string());
        }
    }

    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Failed reading update download: {e}"))?;
    if bytes.len() > MAX_UPDATE_BYTES {
        return Err("Update asset exceeds 250 MiB safety limit".to_string());
    }

    let sha256_verified = if let Some(expected) = info.expected_sha256.as_deref() {
        verify_sha256_bytes(&bytes, expected)?;
        true
    } else {
        false
    };

    let dir = std::env::temp_dir().join("zalom3ui-update");
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create update directory: {e}"))?;
    let name = sanitize_filename(
        info.asset_name
            .as_deref()
            .unwrap_or("Zalo-Windows-Setup.exe"),
    );
    let target = dir.join(name);
    fs::write(&target, &bytes).map_err(|e| format!("Failed writing update file: {e}"))?;

    Ok((target, sha256_verified))
}

/// Launches the downloaded installer (or opens the folder containing the portable ZIP).
pub fn launch_downloaded_update(path: &Path, is_portable: bool) -> Result<String, String> {
    if !path.exists() {
        return Err("Downloaded update file no longer exists".to_string());
    }
    if is_portable || cfg!(target_os = "linux") {
        let dir = path.parent().unwrap_or(path);
        open::that(dir).map_err(|e| format!("Failed to open update folder: {e}"))?;
        Ok(format!("Opened update folder: {}", dir.display()))
    } else {
        open::that(path).map_err(|e| format!("Failed to launch installer: {e}"))?;
        Ok(format!("Launched installer: {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
