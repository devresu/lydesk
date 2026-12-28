use crate::config::data_dir;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use tracing::{info, warn};

pub const GITHUB_REPO: &str = "devresu/lydesk";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_UPDATE_BYTES: u64 = 100 * 1024 * 1024; // 100 MB safety cap
const RELEASES_API_URL: &str = "https://api.github.com/repos/devresu/lydesk/releases/latest";
const ALLOWED_DOWNLOAD_PREFIX: &str = "https://github.com/devresu/lydesk/releases/download/";
const ALLOWED_RELEASE_PAGE_PREFIX: &str = "https://github.com/devresu/lydesk/releases/";

static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Serialize)]
pub struct UpdateInfoDto {
    pub current_version: String,
    pub latest_version: String,
    pub tag_name: String,
    pub update_available: bool,
    pub release_url: String,
    pub release_notes: String,
    pub published_at: Option<String>,
    pub asset_name: Option<String>,
    pub asset_size: u64,
    pub download_url: Option<String>,
    pub expected_sha256: Option<String>,
    pub install_mode: String, // "portable" | "installer" | "manual"
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateProgressDto {
    pub status: String, // "downloading" | "verifying" | "installing" | "done" | "error"
    pub downloaded: u64,
    pub total: u64,
    pub percent: u8,
    pub message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

pub fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = stripped
        .split(&['-', '+'][..])
        .next()
        .unwrap_or(stripped)
        .trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some(SemVer {
        major,
        minor,
        patch,
    })
}

fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(c), Some(l)) => l > c,
        _ => false,
    }
}

fn extract_sha256_from_digest_or_notes(
    asset_name: &str,
    digest_field: Option<&str>,
    notes: &str,
) -> Option<String> {
    if let Some(d) = digest_field {
        let hex_part = d.trim().strip_prefix("sha256:").unwrap_or(d.trim());
        if hex_part.len() == 64 && hex_part.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hex_part.to_ascii_lowercase());
        }
    }
    let needle = asset_name.to_ascii_lowercase();
    for line in notes.lines() {
        if !line.to_ascii_lowercase().contains(&needle) {
            continue;
        }
        for tok in line.split(|c: char| !c.is_ascii_hexdigit()) {
            if tok.len() == 64 {
                return Some(tok.to_ascii_lowercase());
            }
        }
    }
    None
}

fn is_allowed_host(host: &str) -> bool {
    matches!(
        host.to_ascii_lowercase().as_str(),
        "api.github.com"
            | "github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
    )
}

fn build_http_client() -> Result<reqwest::Client, String> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("Too many redirects while contacting GitHub");
        }
        let url = attempt.url();
        if url.scheme() != "https" {
            return attempt.error("Refusing non-HTTPS redirect");
        }
        let Some(host) = url.host_str() else {
            return attempt.error("Redirect missing host");
        };
        if !is_allowed_host(host) {
            return attempt.error("Refusing redirect to untrusted host");
        }
        attempt.follow()
    });

    reqwest::Client::builder()
        .user_agent(format!("LyDesk/{CURRENT_VERSION}"))
        .redirect(policy)
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| format!("Failed to initialize HTTP client: {e}"))
}

fn exe_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(".lydesk_write_probe");
    match std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&probe)
    {
        Ok(f) => {
            drop(f);
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn detect_is_portable() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    let has_uninstaller = dir.join("uninstall.exe").exists();
    !has_uninstaller && exe_dir_writable(dir)
}

fn select_asset<'a>(
    assets: &'a [GithubAsset],
    is_portable: bool,
) -> (Option<&'a GithubAsset>, &'static str) {
    let find_setup = || {
        assets.iter().find(|a| {
            let low = a.name.to_ascii_lowercase();
            low.ends_with("-setup.exe") && low.contains("x64")
        })
    };
    let find_portable = || {
        assets.iter().find(|a| {
            let low = a.name.to_ascii_lowercase();
            low == "lydesk.exe"
        })
    };

    if is_portable {
        if let Some(a) = find_portable() {
            return (Some(a), "portable");
        }
        if let Some(a) = find_setup() {
            return (Some(a), "installer");
        }
    } else {
        if let Some(a) = find_setup() {
            return (Some(a), "installer");
        }
        if let Some(a) = find_portable() {
            return (Some(a), "portable");
        }
    }
    (None, "manual")
}

/// Remove stale `.old`/`.new` binaries left after a portable self-swap and old downloaded installers.
pub fn cleanup_stale_update_files() {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Some(fname) = exe.file_name().and_then(|s| s.to_str()) {
                for suffix in [".old", ".new"] {
                    let candidate = dir.join(format!("{fname}{suffix}"));
                    if candidate.exists() {
                        let _ = std::fs::remove_file(&candidate);
                    }
                }
            }
            for legacy in ["LyDesk.exe.old", "LyDesk.exe.new"] {
                let p = dir.join(legacy);
                if p.exists() {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
    }
    let updates_dir = data_dir().join("updates");
    if let Ok(entries) = std::fs::read_dir(&updates_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}

pub fn is_valid_release_page_url(url: &str) -> bool {
    url.starts_with(ALLOWED_RELEASE_PAGE_PREFIX)
        || url == format!("https://github.com/{GITHUB_REPO}/releases")
}

pub fn open_release_page(url: &str) -> Result<(), String> {
    if !is_valid_release_page_url(url) {
        return Err("Refusing to open non-GitHub release URL".into());
    }
    #[cfg(windows)]
    {
        std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()
            .map_err(|e| format!("Failed to open browser: {e}"))?;
    }
    Ok(())
}

pub async fn check_for_updates() -> Result<UpdateInfoDto, String> {
    let client = build_http_client()?;
    let resp = tokio::time::timeout(
        Duration::from_secs(12),
        client
            .get(RELEASES_API_URL)
            .header("Accept", "application/vnd.github+json")
            .send(),
    )
    .await
    .map_err(|_| "Update check timed out contacting GitHub".to_string())?
    .map_err(|e| format!("Could not reach GitHub Releases: {e}"))?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err("No published GitHub release found yet".into());
    }
    if resp.status() == reqwest::StatusCode::FORBIDDEN {
        return Err("GitHub API rate limit reached — try again in a few minutes".into());
    }
    if !resp.status().is_success() {
        return Err(format!("GitHub returned HTTP {}", resp.status()));
    }

    let release: GithubRelease = resp
        .json()
        .await
        .map_err(|e| format!("Invalid GitHub release payload: {e}"))?;

    if release.draft || release.prerelease {
        return Ok(UpdateInfoDto {
            current_version: CURRENT_VERSION.to_string(),
            latest_version: CURRENT_VERSION.to_string(),
            tag_name: release.tag_name,
            update_available: false,
            release_url: format!("https://github.com/{GITHUB_REPO}/releases"),
            release_notes: String::new(),
            published_at: release.published_at,
            asset_name: None,
            asset_size: 0,
            download_url: None,
            expected_sha256: None,
            install_mode: "manual".into(),
        });
    }

    let clean_latest = release
        .tag_name
        .trim()
        .strip_prefix('v')
        .or_else(|| release.tag_name.trim().strip_prefix('V'))
        .unwrap_or(release.tag_name.trim())
        .to_string();
    let update_available = is_newer_version(CURRENT_VERSION, &release.tag_name);
    let notes = release.body.unwrap_or_default();
    let portable = detect_is_portable();
    let (asset_opt, mode) = select_asset(&release.assets, portable);

    let (asset_name, asset_size, download_url, expected_sha256) = match asset_opt {
        Some(a) if a.browser_download_url.starts_with(ALLOWED_DOWNLOAD_PREFIX) => {
            let sha = extract_sha256_from_digest_or_notes(&a.name, a.digest.as_deref(), &notes);
            (
                Some(a.name.clone()),
                a.size,
                Some(a.browser_download_url.clone()),
                sha,
            )
        }
        _ => (None, 0, None, None),
    };

    let release_url = if is_valid_release_page_url(&release.html_url) {
        release.html_url
    } else {
        format!("https://github.com/{GITHUB_REPO}/releases")
    };

    let install_mode = if download_url.is_some() {
        mode.into()
    } else {
        "manual".into()
    };

    Ok(UpdateInfoDto {
        current_version: CURRENT_VERSION.to_string(),
        latest_version: clean_latest,
        tag_name: release.tag_name,
        update_available,
        release_url,
        release_notes: notes,
        published_at: release.published_at,
        asset_name,
        asset_size,
        download_url,
        expected_sha256,
        install_mode,
    })
}

fn emit_progress(app: &AppHandle, dto: UpdateProgressDto) {
    let _ = app.emit("update-progress", dto);
}

fn sanitize_asset_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect()
}

pub async fn download_and_install_update(app: AppHandle) -> Result<(), String> {
    if UPDATE_IN_PROGRESS
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("An update is already downloading".into());
    }

    let result = download_and_install_inner(&app).await;
    if let Err(ref e) = result {
        emit_progress(
            &app,
            UpdateProgressDto {
                status: "error".into(),
                downloaded: 0,
                total: 0,
                percent: 0,
                message: Some(e.clone()),
            },
        );
    }
    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
    result
}

async fn download_and_install_inner(app: &AppHandle) -> Result<(), String> {
    let info = check_for_updates().await?;
    if !info.update_available {
        return Err(format!("Already up to date (v{})", info.current_version));
    }
    let Some(dl_url) = info.download_url.clone() else {
        open_release_page(&info.release_url)?;
        return Ok(());
    };
    if !dl_url.starts_with(ALLOWED_DOWNLOAD_PREFIX) {
        return Err("Blocked unexpected download URL".into());
    }
    let asset_name = sanitize_asset_name(info.asset_name.as_deref().unwrap_or("LyDesk-update.exe"));
    if asset_name.is_empty() || !asset_name.to_ascii_lowercase().ends_with(".exe") {
        return Err("Unexpected update asset filename".into());
    }

    let use_portable = info.install_mode == "portable";
    let (dest_path, current_exe_opt) = if use_portable {
        let exe = std::env::current_exe().map_err(|e| format!("Cannot locate running exe: {e}"))?;
        let dir = exe
            .parent()
            .ok_or_else(|| "Cannot locate application directory".to_string())?;
        let fname = exe
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("LyDesk.exe");
        (dir.join(format!("{fname}.new")), Some(exe))
    } else {
        let dir = data_dir().join("updates");
        let _ = std::fs::create_dir_all(&dir);
        (dir.join(&asset_name), None)
    };

    emit_progress(
        app,
        UpdateProgressDto {
            status: "downloading".into(),
            downloaded: 0,
            total: info.asset_size,
            percent: 0,
            message: Some(format!("Downloading {asset_name}…")),
        },
    );

    let client = build_http_client()?;
    let mut resp = client
        .get(&dl_url)
        .send()
        .await
        .map_err(|e| format!("Failed to start download: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Download failed (HTTP {})", resp.status()));
    }

    let total = resp.content_length().unwrap_or(info.asset_size);
    if total > MAX_UPDATE_BYTES {
        return Err("Update file exceeds 100 MB safety limit".into());
    }

    let mut file = File::create(&dest_path)
        .await
        .map_err(|e| format!("Could not write update file: {e}"))?;
    let mut hasher = Sha256::new();
    let mut downloaded = 0u64;
    let mut last_pct = 255u8;

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Download interrupted: {e}"))?
    {
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > MAX_UPDATE_BYTES {
            drop(file);
            let _ = tokio::fs::remove_file(&dest_path).await;
            return Err("Update exceeded 100 MB safety limit".into());
        }
        if let Err(e) = file.write_all(&chunk).await {
            drop(file);
            let _ = tokio::fs::remove_file(&dest_path).await;
            return Err(format!("Failed writing update file: {e}"));
        }
        hasher.update(&chunk);

        let pct = if total > 0 {
            ((downloaded as f64 / total as f64) * 100.0).round().clamp(0.0, 100.0) as u8
        } else {
            0
        };
        if pct != last_pct {
            last_pct = pct;
            emit_progress(
                app,
                UpdateProgressDto {
                    status: "downloading".into(),
                    downloaded,
                    total,
                    percent: pct,
                    message: None,
                },
            );
        }
    }

    file.flush()
        .await
        .map_err(|e| format!("Failed flushing update file: {e}"))?;
    drop(file);

    emit_progress(
        app,
        UpdateProgressDto {
            status: "verifying".into(),
            downloaded,
            total: total.max(downloaded),
            percent: 100,
            message: Some("Verifying SHA-256 checksum…".into()),
        },
    );

    let actual_sha = hex::encode(hasher.finalize());
    if let Some(expected) = info.expected_sha256.as_deref() {
        if !actual_sha.eq_ignore_ascii_case(expected) {
            let _ = tokio::fs::remove_file(&dest_path).await;
            return Err(format!(
                "Update verification failed (SHA-256 mismatch: expected {}, got {})",
                &expected[..12.min(expected.len())],
                &actual_sha[..12.min(actual_sha.len())]
            ));
        }
        info!("Update SHA-256 verified: {actual_sha}");
    } else {
        warn!("No SHA-256 checksum published for {asset_name}; continuing with HTTPS download");
    }

    emit_progress(
        app,
        UpdateProgressDto {
            status: "installing".into(),
            downloaded,
            total: total.max(downloaded),
            percent: 100,
            message: Some("Applying update and restarting…".into()),
        },
    );
    tokio::time::sleep(Duration::from_millis(100)).await;

    if let Some(current_exe) = current_exe_opt {
        apply_portable_swap(&current_exe, &dest_path)?;
        std::process::Command::new(&current_exe)
            .spawn()
            .map_err(|e| format!("Updated binary failed to launch: {e}"))?;
    } else {
        std::process::Command::new(&dest_path)
            .spawn()
            .map_err(|e| format!("Failed to launch installer: {e}"))?;
    }

    emit_progress(
        app,
        UpdateProgressDto {
            status: "done".into(),
            downloaded,
            total: total.max(downloaded),
            percent: 100,
            message: Some("Restarting LyDesk…".into()),
        },
    );

    // Exit immediately so the new process never collides with host TCP port 47920
    app.exit(0);
    Ok(())
}

fn apply_portable_swap(current_exe: &Path, new_exe: &Path) -> Result<(), String> {
    let dir = current_exe
        .parent()
        .ok_or_else(|| "Missing parent directory for running exe".to_string())?;
    let fname = current_exe
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("LyDesk.exe");
    let old_backup: PathBuf = dir.join(format!("{fname}.old"));
    if old_backup.exists() {
        let _ = std::fs::remove_file(&old_backup);
    }
    std::fs::rename(current_exe, &old_backup)
        .map_err(|e| format!("Could not move current binary aside: {e}"))?;
    if let Err(e) = std::fs::rename(new_exe, current_exe) {
        // Attempt clean rollback so user is never left without a binary
        let _ = std::fs::rename(&old_backup, current_exe);
        return Err(format!("Could not install new binary (rolled back): {e}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_compares_semver() {
        assert_eq!(
            parse_semver("v1.5.0"),
            Some(SemVer {
                major: 1,
                minor: 5,
                patch: 0
            })
        );
        assert_eq!(
            parse_semver("1.10.2-beta.1+meta"),
            Some(SemVer {
                major: 1,
                minor: 10,
                patch: 2
            })
        );
        assert!(is_newer_version("1.5.0", "v1.6.0"));
        assert!(is_newer_version("1.9.0", "v1.10.0"));
        assert!(is_newer_version("1.5.0", "2.0.0"));
        assert!(!is_newer_version("1.5.0", "v1.5.0"));
        assert!(!is_newer_version("1.6.0", "v1.5.0"));
        assert!(parse_semver("not-a-version").is_none());
    }

    #[test]
    fn extracts_sha256_from_digest_and_release_notes() {
        let hash = "bd3dc0db2cb667108bc0a9e74b97c13380f570254522ed16346547a6d9ac95d2";
        assert_eq!(
            extract_sha256_from_digest_or_notes("LyDesk.exe", Some(&format!("sha256:{hash}")), ""),
            Some(hash.to_string())
        );

        let notes = "| File | Size | SHA-256 |\n\
                     | `LyDesk.exe` | 7,325,184 B | `d2e78a1a6bcf503d47594f2a05254144e13ca9bce230cbbbb95ecbb46d8e6ad9` |\n\
                     | `LyDesk_1.5.0_x64-setup.exe` | 2,252,696 B | `bd3dc0db2cb667108bc0a9e74b97c13380f570254522ed16346547a6d9ac95d2` |";
        assert_eq!(
            extract_sha256_from_digest_or_notes("LyDesk_1.5.0_x64-setup.exe", None, notes),
            Some(hash.to_string())
        );
        assert_eq!(
            extract_sha256_from_digest_or_notes("LyDesk.exe", None, notes),
            Some("d2e78a1a6bcf503d47594f2a05254144e13ca9bce230cbbbb95ecbb46d8e6ad9".into())
        );
    }

    #[test]
    fn validates_github_hosts_and_release_urls() {
        assert!(is_allowed_host("api.github.com"));
        assert!(is_allowed_host("objects.githubusercontent.com"));
        assert!(is_allowed_host("release-assets.githubusercontent.com"));
        assert!(!is_allowed_host("evil.example.com"));
        assert!(is_valid_release_page_url(
            "https://github.com/devresu/lydesk/releases/tag/v1.6.0"
        ));
        assert!(!is_valid_release_page_url("https://evil.example.com/tag/v1.6.0"));
    }

    #[test]
    fn selects_correct_asset_per_mode() {
        let assets = vec![
            GithubAsset {
                name: "LyDesk.exe".into(),
                browser_download_url: "https://github.com/devresu/lydesk/releases/download/v1.6.0/LyDesk.exe".into(),
                size: 7_000_000,
                digest: None,
            },
            GithubAsset {
                name: "LyDesk_1.6.0_x64-setup.exe".into(),
                browser_download_url: "https://github.com/devresu/lydesk/releases/download/v1.6.0/LyDesk_1.6.0_x64-setup.exe".into(),
                size: 2_200_000,
                digest: None,
            },
        ];
        let (p, pm) = select_asset(&assets, true);
        assert_eq!(pm, "portable");
        assert_eq!(p.unwrap().name, "LyDesk.exe");

        let (i, im) = select_asset(&assets, false);
        assert_eq!(im, "installer");
        assert_eq!(i.unwrap().name, "LyDesk_1.6.0_x64-setup.exe");
    }
}
