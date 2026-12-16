use crate::config;
use crate::logger;
use crate::models::{
    AppVersionInfo, DownloadedUpdateInfo, LogComponent, LogLevel, UpdateCheckResult,
    UpdateDownloadProgress,
};
use chrono::Utc;
use futures_util::StreamExt;
use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncWriteExt;

pub const DEFAULT_GITHUB_REPO: &str = "LionKo/PrismDesk";
pub const UPDATE_PROGRESS_EVENT: &str = "prismdesk://update-progress";

static RUSTLS_INIT: OnceLock<()> = OnceLock::new();
static DOWNLOAD_CANCELLED: AtomicBool = AtomicBool::new(false);
static DOWNLOAD_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

fn ensure_rustls_provider() {
    RUSTLS_INIT.get_or_init(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

pub fn current_app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn configured_repo() -> String {
    if let Ok(custom) = std::env::var("PRISMDESK_UPDATE_REPO") {
        let trimmed = custom.trim().trim_matches('/');
        if trimmed.contains('/') && trimmed.split('/').count() == 2 {
            return trimmed.to_string();
        }
    }
    DEFAULT_GITHUB_REPO.to_string()
}

pub fn releases_page_url() -> String {
    format!("https://github.com/{}/releases", configured_repo())
}

pub fn updates_cache_dir() -> PathBuf {
    config::prismdesk_data_dir().join("updates")
}

fn normalized_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "x86",
        other => other,
    }
}

fn detect_install_mode() -> &'static str {
    if let Ok(exe) = std::env::current_exe() {
        let lower = exe.to_string_lossy().to_ascii_lowercase();
        if lower.contains("\\program files\\prismdesk\\")
            || lower.contains("\\program files (x86)\\prismdesk\\")
        {
            return "installed";
        }
    }
    #[cfg(windows)]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                if dir.join("Uninstall.exe").exists() {
                    return "installed";
                }
            }
        }
    }
    "portable"
}

pub fn build_app_version_info() -> AppVersionInfo {
    let version = current_app_version().to_string();
    AppVersionInfo {
        product_name: "PrismDesk".to_string(),
        tag: format!("v{}", version),
        version,
        platform: std::env::consts::OS.to_string(),
        arch: normalized_arch().to_string(),
        repository: configured_repo(),
        releases_url: releases_page_url(),
        install_mode: detect_install_mode().to_string(),
        build_profile: if cfg!(debug_assertions) {
            "debug".to_string()
        } else {
            "release".to_string()
        },
    }
}

#[tauri::command]
pub fn get_app_version_info() -> AppVersionInfo {
    build_app_version_info()
}

fn resolve_github_token() -> Option<String> {
    let cfg = config::get_config_snapshot();
    if let Some(tok) = cfg.update_github_token {
        let trimmed = tok.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Ok(env_tok) = std::env::var("PRISMDESK_GITHUB_TOKEN") {
        let trimmed = env_tok.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn resolve_channel_url() -> Option<String> {
    let cfg = config::get_config_snapshot();
    if let Some(url) = cfg.update_channel_url {
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Ok(env_url) = std::env::var("PRISMDESK_UPDATE_URL") {
        let trimmed = env_url.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn build_http_client(timeout_secs: u64, follow_redirects: bool) -> Result<reqwest::Client, String> {
    ensure_rustls_provider();
    let policy = if follow_redirects {
        reqwest::redirect::Policy::limited(10)
    } else {
        reqwest::redirect::Policy::none()
    };
    reqwest::Client::builder()
        .redirect(policy)
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(format!(
            "PrismDesk/{} ({}; {})",
            current_app_version(),
            std::env::consts::OS,
            normalized_arch()
        ))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败：{}", e))
}

pub fn normalize_version_str(raw: &str) -> String {
    raw.trim().trim_start_matches(['v', 'V']).to_string()
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let cur_norm = normalize_version_str(current);
    let cand_norm = normalize_version_str(candidate);
    if cur_norm.is_empty() || cand_norm.is_empty() {
        return false;
    }
    if let (Ok(c), Ok(n)) = (Version::parse(&cur_norm), Version::parse(&cand_norm)) {
        return n > c;
    }
    // Fallback numeric dot comparison when non-strict semver strings are encountered
    let parse_tuple = |s: &str| -> Vec<u64> {
        s.split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .filter_map(|p| p.parse::<u64>().ok())
            .collect()
    };
    let ct = parse_tuple(&cur_norm);
    let nt = parse_tuple(&cand_norm);
    let max_len = ct.len().max(nt.len());
    for idx in 0..max_len {
        let cv = *ct.get(idx).unwrap_or(&0);
        let nv = *nt.get(idx).unwrap_or(&0);
        if nv != cv {
            return nv > cv;
        }
    }
    false
}

pub fn is_direct_manifest_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    let path_part = lower.split('?').next().unwrap_or(&lower);
    path_part.ends_with(".json")
}

pub fn apply_mirror_prefix(download_url: &str, channel_url: Option<&str>) -> String {
    let Some(channel) = channel_url else {
        return download_url.to_string();
    };
    let trimmed = channel.trim();
    if trimmed.is_empty() || is_direct_manifest_url(trimmed) {
        return download_url.to_string();
    }
    if !download_url.starts_with("https://github.com/") {
        return download_url.to_string();
    }
    let prefix = if trimmed.ends_with('/') {
        trimmed.to_string()
    } else {
        format!("{}/", trimmed)
    };
    format!("{}{}", prefix, download_url)
}

pub fn is_github_token_eligible_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    matches!(parsed.host_str(), Some("github.com") | Some("api.github.com"))
}

pub fn require_expected_sha256(expected_sha256: Option<&str>) -> Result<String, String> {
    expected_sha256
        .and_then(parse_sha256_digest)
        .ok_or_else(|| {
            "安全拦截：缺少有效的安装包 SHA-256 校验值，已拒绝下载或执行提权安装。请重新检查更新或前往 Release 页面手动下载校验。"
                .to_string()
        })
}

pub fn require_verified_installer_sha256(
    path: &Path,
    expected_sha256: Option<&str>,
) -> Result<String, String> {
    let expected = require_expected_sha256(expected_sha256)?;
    let (actual, _) = compute_file_sha256(path)?;
    if !actual.eq_ignore_ascii_case(&expected) {
        return Err("安装前二次 SHA-256 校验失败，已中止更新执行".to_string());
    }
    Ok(actual)
}

pub fn validate_remote_url(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed.starts_with("https://") {
        return Ok(());
    }
    if trimmed.starts_with("http://127.0.0.1") || trimmed.starts_with("http://localhost") {
        return Ok(());
    }
    Err(format!(
        "拒绝不安全的更新地址（仅允许 HTTPS 或本机回环地址）：{}",
        trimmed
    ))
}

pub fn is_safe_installer_filename(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 160 {
        return false;
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.ends_with(".exe") {
        return false;
    }
    trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

pub fn parse_sha256_from_sums(sums_text: &str, target_filename: &str) -> Option<String> {
    let target_lower = target_filename.trim().to_ascii_lowercase();
    if target_lower.is_empty() {
        return None;
    }
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash_part) = parts.next() else {
            continue;
        };
        let Some(file_part) = parts.next() else {
            continue;
        };
        let clean_name = file_part
            .trim_start_matches('*')
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(file_part)
            .to_ascii_lowercase();
        if clean_name == target_lower && is_valid_sha256_hex(hash_part) {
            return Some(hash_part.to_ascii_lowercase());
        }
    }
    None
}

pub fn parse_sha256_digest(digest: &str) -> Option<String> {
    let trimmed = digest.trim();
    let hex_part = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .unwrap_or(trimmed);
    if is_valid_sha256_hex(hex_part) {
        Some(hex_part.to_ascii_lowercase())
    } else {
        None
    }
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Debug, Clone, Deserialize)]
struct CustomUpdateManifest {
    version: String,
    #[serde(default)]
    tag: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    release_name: Option<String>,
    #[serde(default)]
    release_notes: Option<String>,
    #[serde(default)]
    release_url: Option<String>,
    #[serde(default)]
    installer_name: Option<String>,
    #[serde(default)]
    installer_url: Option<String>,
    #[serde(default)]
    download_url: Option<String>,
    #[serde(default)]
    installer_size: Option<u64>,
    #[serde(default)]
    file_size: Option<u64>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    prerelease: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    assets: Vec<GitHubReleaseAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubReleaseAsset {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

fn pick_installer_asset(assets: &[GitHubReleaseAsset]) -> Option<&GitHubReleaseAsset> {
    // 1. Exact PrismDesk-Setup-*-x64.exe naming convention
    if let Some(a) = assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        lower.starts_with("prismdesk-setup-") && lower.ends_with("-x64.exe")
    }) {
        return Some(a);
    }
    // 2. Fallback: any Setup .exe for x64
    assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        lower.contains("setup") && lower.ends_with(".exe")
    })
}

fn find_asset_by_name<'a>(
    assets: &'a [GitHubReleaseAsset],
    exact_name: &str,
) -> Option<&'a GitHubReleaseAsset> {
    assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(exact_name))
}

async fn check_via_custom_manifest(
    manifest_url: &str,
    token: Option<&str>,
) -> Result<UpdateCheckResult, String> {
    validate_remote_url(manifest_url)?;
    let client = build_http_client(20, true)?;
    let mut req = client.get(manifest_url).header(ACCEPT, "application/json");
    if let Some(tok) = token {
        if is_github_token_eligible_url(manifest_url) {
            req = req.header(AUTHORIZATION, format!("Bearer {}", tok));
        }
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("无法访问自定义更新清单：{}", e))?;
    if !resp.status().is_success() {
        return Err(format!("自定义更新清单返回 HTTP {}", resp.status()));
    }
    let manifest: CustomUpdateManifest = resp
        .json()
        .await
        .map_err(|e| format!("解析自定义更新清单 JSON 失败：{}", e))?;

    let current = current_app_version().to_string();
    let latest = normalize_version_str(&manifest.version);
    if latest.is_empty() {
        return Err("更新清单缺少有效的 version 字段".to_string());
    }
    let tag = manifest.tag.unwrap_or_else(|| format!("v{}", latest));
    let download_url = manifest.installer_url.or(manifest.download_url);
    let installer_name = manifest.installer_name.or_else(|| {
        download_url
            .as_deref()
            .and_then(|u| u.split('?').next())
            .and_then(|u| u.rsplit('/').next())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    });
    let expected_sha256 = manifest.sha256.as_deref().and_then(parse_sha256_digest);

    Ok(UpdateCheckResult {
        update_available: is_newer_version(&current, &latest),
        current_version: current,
        latest_version: latest,
        latest_tag: tag.clone(),
        is_prerelease: manifest.prerelease.unwrap_or(false),
        published_at: manifest.published_at,
        release_name: manifest
            .release_name
            .or_else(|| Some(format!("PrismDesk {}", tag))),
        release_notes: manifest.release_notes.unwrap_or_default(),
        release_url: manifest.release_url.unwrap_or_else(releases_page_url),
        installer_name,
        download_url,
        asset_api_url: None,
        expected_sha256,
        file_size: manifest.installer_size.or(manifest.file_size),
        checked_at: Utc::now().to_rfc3339(),
        source: "custom_manifest".to_string(),
    })
}

pub fn parse_sha256_from_latest_json(json_text: &str) -> Option<String> {
    let manifest = serde_json::from_str::<CustomUpdateManifest>(json_text).ok()?;
    manifest.sha256.as_deref().and_then(parse_sha256_digest)
}

async fn fetch_sha256_sums_text(
    client: &reqwest::Client,
    asset: &GitHubReleaseAsset,
    token: Option<&str>,
    channel_url: Option<&str>,
) -> Option<String> {
    let req = if let (Some(tok), Some(api_url)) = (token, asset.url.as_deref()) {
        if is_github_token_eligible_url(api_url) {
            client
                .get(api_url)
                .header(ACCEPT, "application/octet-stream")
                .header(AUTHORIZATION, format!("Bearer {}", tok))
        } else {
            let dl = apply_mirror_prefix(&asset.browser_download_url, channel_url);
            client.get(dl)
        }
    } else {
        let dl = apply_mirror_prefix(&asset.browser_download_url, channel_url);
        client.get(dl)
    };
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.text().await.ok()
}

async fn check_via_github_web_redirect(
    repo: &str,
    channel_url: Option<&str>,
) -> Result<UpdateCheckResult, String> {
    let client_no_redir = build_http_client(15, false)?;
    let latest_url = format!("https://github.com/{}/releases/latest", repo);
    let resp = client_no_redir
        .head(&latest_url)
        .send()
        .await
        .map_err(|e| format!("无法连接 GitHub Releases：{}", e))?;

    let location = resp
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            format!(
                "无法获取最新版本跳转（HTTP {}；若为私有仓库，请在高级更新设置中配置 GitHub Token）",
                resp.status()
            )
        })?;

    let tag = location
        .rsplit("/tag/")
        .next()
        .map(|s| s.split(['?', '#']).next().unwrap_or(s).trim())
        .filter(|s| !s.is_empty() && *s != location)
        .ok_or_else(|| format!("无法从跳转地址解析版本标签：{}", location))?
        .to_string();

    let latest_version = normalize_version_str(&tag);
    let installer_name = format!("PrismDesk-Setup-{}-x64.exe", latest_version);
    let raw_download_url = format!(
        "https://github.com/{}/releases/download/{}/{}",
        repo, tag, installer_name
    );

    // Opportunistically fetch latest.json or SHA256SUMS.txt from the release assets
    let client = build_http_client(15, true)?;
    let latest_json_url = apply_mirror_prefix(
        &format!(
            "https://github.com/{}/releases/download/{}/latest.json",
            repo, tag
        ),
        channel_url,
    );
    if let Ok(mut manifest_res) = check_via_custom_manifest(&latest_json_url, None).await {
        if let Some(ref dl) = manifest_res.download_url {
            manifest_res.download_url = Some(apply_mirror_prefix(dl, channel_url));
        }
        manifest_res.source = "github_release_manifest".to_string();
        return Ok(manifest_res);
    }

    let sums_url = apply_mirror_prefix(
        &format!(
            "https://github.com/{}/releases/download/{}/SHA256SUMS.txt",
            repo, tag
        ),
        channel_url,
    );
    let expected_sha256 = match client.get(&sums_url).send().await {
        Ok(r) if r.status().is_success() => r
            .text()
            .await
            .ok()
            .and_then(|txt| parse_sha256_from_sums(&txt, &installer_name)),
        _ => None,
    };

    let current = current_app_version().to_string();
    Ok(UpdateCheckResult {
        update_available: is_newer_version(&current, &latest_version),
        current_version: current,
        latest_version,
        latest_tag: tag.clone(),
        is_prerelease: false,
        published_at: None,
        release_name: Some(format!("PrismDesk {}", tag)),
        release_notes: String::new(),
        release_url: format!("https://github.com/{}/releases/tag/{}", repo, tag),
        installer_name: Some(installer_name),
        download_url: Some(apply_mirror_prefix(&raw_download_url, channel_url)),
        asset_api_url: None,
        expected_sha256,
        file_size: None,
        checked_at: Utc::now().to_rfc3339(),
        source: "github_web_redirect".to_string(),
    })
}

async fn check_via_github_api(
    repo: &str,
    include_prerelease: bool,
    token: Option<&str>,
    channel_url: Option<&str>,
) -> Result<UpdateCheckResult, String> {
    let client = build_http_client(20, true)?;
    let api_url = if include_prerelease {
        format!(
            "https://api.github.com/repos/{}/releases?per_page=10",
            repo
        )
    } else {
        format!("https://api.github.com/repos/{}/releases/latest", repo)
    };

    let mut req = client
        .get(&api_url)
        .header(ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(tok) = token {
        req = req.header(AUTHORIZATION, format!("Bearer {}", tok));
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("连接 GitHub Releases API 失败：{}", e))?;

    let status = resp.status();
    if status == reqwest::StatusCode::FORBIDDEN && token.is_none() && !include_prerelease {
        logger::log_entry(
            LogLevel::Warn,
            LogComponent::App,
            "prismdesk::updater",
            "GitHub API 触发匿名限流 (403)，自动回退至 Release 重定向检测",
        );
        return check_via_github_web_redirect(repo, channel_url).await;
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(if token.is_none() {
            format!(
                "未找到可公开访问的 Release（{}）。若该仓库为私有仓库，请在「高级更新源设置」中填写 GitHub Token 或自定义更新清单 URL。",
                repo
            )
        } else {
            format!(
                "仓库 {} 暂无已发布的 Release，或当前 GitHub Token 无仓库读取权限。",
                repo
            )
        });
    }
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err("GitHub Token 无效或已过期，请在「高级更新源设置」中检查配置。".to_string());
    }
    if !status.is_success() {
        return Err(format!("GitHub Releases API 返回异常状态 HTTP {}", status));
    }

    let release: GitHubRelease = if include_prerelease {
        let list: Vec<GitHubRelease> = resp
            .json()
            .await
            .map_err(|e| format!("解析 Release 列表失败：{}", e))?;
        list.into_iter()
            .find(|r| !r.draft)
            .ok_or_else(|| "仓库中尚未发布任何非草稿版本".to_string())?
    } else {
        resp.json()
            .await
            .map_err(|e| format!("解析最新 Release 信息失败：{}", e))?
    };

    let current = current_app_version().to_string();
    let latest_version = normalize_version_str(&release.tag_name);
    let installer = pick_installer_asset(&release.assets);

    let mut expected_sha256 = installer
        .and_then(|a| a.digest.as_deref())
        .and_then(parse_sha256_digest);

    if expected_sha256.is_none() {
        if let (Some(inst), Some(sums_asset)) = (
            installer,
            find_asset_by_name(&release.assets, "SHA256SUMS.txt"),
        ) {
            if let Some(sums_text) =
                fetch_sha256_sums_text(&client, sums_asset, token, channel_url).await
            {
                expected_sha256 = parse_sha256_from_sums(&sums_text, &inst.name);
            }
        }
    }

    if expected_sha256.is_none() {
        if let Some(manifest_asset) = find_asset_by_name(&release.assets, "latest.json") {
            if let Some(manifest_text) =
                fetch_sha256_sums_text(&client, manifest_asset, token, channel_url).await
            {
                expected_sha256 = parse_sha256_from_latest_json(&manifest_text);
            }
        }
    }

    let download_url = installer.map(|a| {
        if token.is_some() {
            a.browser_download_url.clone()
        } else {
            apply_mirror_prefix(&a.browser_download_url, channel_url)
        }
    });
    let asset_api_url = installer.and_then(|a| a.url.clone());

    Ok(UpdateCheckResult {
        update_available: is_newer_version(&current, &latest_version),
        current_version: current,
        latest_version,
        latest_tag: release.tag_name.clone(),
        is_prerelease: release.prerelease,
        published_at: release.published_at,
        release_name: release
            .name
            .filter(|s| !s.trim().is_empty())
            .or_else(|| Some(format!("PrismDesk {}", release.tag_name))),
        release_notes: release.body.unwrap_or_default(),
        release_url: release
            .html_url
            .unwrap_or_else(|| format!("https://github.com/{}/releases/tag/{}", repo, release.tag_name)),
        installer_name: installer.map(|a| a.name.clone()),
        download_url,
        asset_api_url,
        expected_sha256,
        file_size: installer.map(|a| a.size),
        checked_at: Utc::now().to_rfc3339(),
        source: if token.is_some() {
            "github_api_authenticated".to_string()
        } else {
            "github_api".to_string()
        },
    })
}

#[tauri::command]
pub async fn check_for_updates(
    include_prerelease: Option<bool>,
) -> Result<UpdateCheckResult, String> {
    let cfg = config::get_config_snapshot();
    let allow_pre = include_prerelease.unwrap_or(cfg.include_prerelease);
    let token = resolve_github_token();
    let channel_url = resolve_channel_url();
    let repo = configured_repo();

    let result = if let Some(ref custom) = channel_url {
        if is_direct_manifest_url(custom) {
            check_via_custom_manifest(custom, token.as_deref()).await
        } else {
            check_via_github_api(&repo, allow_pre, token.as_deref(), Some(custom.as_str())).await
        }
    } else {
        check_via_github_api(&repo, allow_pre, token.as_deref(), None).await
    };

    match &result {
        Ok(res) => {
            logger::log_entry(
                LogLevel::Info,
                LogComponent::App,
                "prismdesk::updater",
                format!(
                    "检查更新完成：当前 v{}，最新 v{}（可更新={}，来源={}）",
                    res.current_version, res.latest_version, res.update_available, res.source
                ),
            );
        }
        Err(err) => {
            logger::log_entry(
                LogLevel::Warn,
                LogComponent::App,
                "prismdesk::updater",
                format!("检查更新失败：{}", err),
            );
        }
    }

    result
}

pub fn compute_file_sha256(path: &Path) -> Result<(String, u64), String> {
    use std::io::Read;
    let mut file = fs::File::open(path)
        .map_err(|e| format!("无法打开安装包进行完整性校验：{}", e))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("读取安装包失败：{}", e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex::encode(hasher.finalize()), total))
}

struct DownloadActiveGuard;
impl Drop for DownloadActiveGuard {
    fn drop(&mut self) {
        DOWNLOAD_IN_PROGRESS.store(false, Ordering::Release);
    }
}

#[tauri::command]
pub fn cancel_update_download() -> bool {
    let was_running = DOWNLOAD_IN_PROGRESS.load(Ordering::Acquire);
    DOWNLOAD_CANCELLED.store(true, Ordering::Release);
    if was_running {
        logger::log_entry(
            LogLevel::Info,
            LogComponent::App,
            "prismdesk::updater",
            "用户请求取消更新包下载",
        );
    }
    was_running
}

#[tauri::command]
pub async fn download_update(
    app: AppHandle,
    download_url: String,
    asset_api_url: Option<String>,
    installer_name: String,
    expected_sha256: Option<String>,
    version: String,
) -> Result<DownloadedUpdateInfo, String> {
    if !is_safe_installer_filename(&installer_name) {
        return Err(format!("非法安装包文件名：{}", installer_name));
    }

    if DOWNLOAD_IN_PROGRESS
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("已有更新包正在下载中，请稍候或先取消当前下载".to_string());
    }
    let _active_guard = DownloadActiveGuard;
    DOWNLOAD_CANCELLED.store(false, Ordering::Release);

    let expected_norm = require_expected_sha256(expected_sha256.as_deref())?;

    let cache_dir = updates_cache_dir();
    fs::create_dir_all(&cache_dir)
        .map_err(|e| format!("创建更新缓存目录失败：{}", e))?;

    let final_path = cache_dir.join(&installer_name);
    let part_path = cache_dir.join(format!("{}.part", installer_name));

    // Reuse already-downloaded verified installer if present
    if final_path.exists() {
        if let Ok((existing_hash, existing_size)) = compute_file_sha256(&final_path) {
            if existing_hash.eq_ignore_ascii_case(&expected_norm) && existing_size > 0 {
                    let _ = app.emit(
                        UPDATE_PROGRESS_EVENT,
                        UpdateDownloadProgress {
                            version: version.clone(),
                            stage: "ready".to_string(),
                            downloaded_bytes: existing_size,
                            total_bytes: Some(existing_size),
                            percent: Some(100.0),
                            speed_bps: 0,
                        },
                    );
                    logger::log_entry(
                        LogLevel::Info,
                        LogComponent::App,
                        "prismdesk::updater",
                        format!(
                            "命中已校验本地缓存安装包 {}（SHA-256 校验通过）",
                            installer_name
                        ),
                    );
                    return Ok(DownloadedUpdateInfo {
                        version,
                        installer_name,
                        installer_path: final_path.to_string_lossy().to_string(),
                        file_size: existing_size,
                        sha256: existing_hash,
                        sha256_verified: true,
                        reused_cached: true,
                    });
            }
        }
    }

    let token = resolve_github_token();
    let channel_url = resolve_channel_url();
    let use_api_asset = token.is_some()
        && asset_api_url
            .as_deref()
            .map(|u| !u.trim().is_empty())
            .unwrap_or(false);

    let effective_url = if use_api_asset {
        asset_api_url.clone().unwrap_or_default()
    } else {
        apply_mirror_prefix(&download_url, channel_url.as_deref())
    };
    validate_remote_url(&effective_url)?;

    logger::log_entry(
        LogLevel::Info,
        LogComponent::App,
        "prismdesk::updater",
        format!("开始下载更新包 {} (v{})", installer_name, version),
    );

    let client = build_http_client(600, true)?;
    let mut req = client.get(&effective_url).header(
        USER_AGENT,
        format!("PrismDesk/{}", current_app_version()),
    );
    if use_api_asset && is_github_token_eligible_url(&effective_url) {
        if let Some(ref tok) = token {
            req = req
                .header(ACCEPT, "application/octet-stream")
                .header(AUTHORIZATION, format!("Bearer {}", tok));
        }
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("下载更新包连接失败：{}", e))?;
    if !resp.status().is_success() {
        return Err(format!("下载更新包失败，服务器返回 HTTP {}", resp.status()));
    }

    let total_bytes = resp.content_length();
    let mut file = tokio::fs::File::create(&part_path)
        .await
        .map_err(|e| format!("创建临时安装包文件失败：{}", e))?;

    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let started = Instant::now();
    let mut last_emit = Instant::now() - Duration::from_millis(200);
    let mut stream = resp.bytes_stream();

    let _ = app.emit(
        UPDATE_PROGRESS_EVENT,
        UpdateDownloadProgress {
            version: version.clone(),
            stage: "downloading".to_string(),
            downloaded_bytes: 0,
            total_bytes,
            percent: Some(0.0),
            speed_bps: 0,
        },
    );

    while let Some(chunk_res) = stream.next().await {
        if DOWNLOAD_CANCELLED.load(Ordering::Acquire) {
            drop(file);
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err("已取消下载".to_string());
        }
        let chunk = match chunk_res {
            Ok(c) => c,
            Err(e) => {
                drop(file);
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(format!("下载流中断：{}", e));
            }
        };
        if let Err(e) = file.write_all(&chunk).await {
            drop(file);
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(format!("写入更新包失败：{}", e));
        }
        hasher.update(&chunk);
        downloaded += chunk.len() as u64;

        if last_emit.elapsed() >= Duration::from_millis(120) {
            let elapsed = started.elapsed().as_secs_f64().max(0.001);
            let speed_bps = (downloaded as f64 / elapsed) as u64;
            let percent = total_bytes.map(|t| {
                if t == 0 {
                    0.0
                } else {
                    ((downloaded as f64 / t as f64) * 100.0).clamp(0.0, 99.9)
                }
            });
            let _ = app.emit(
                UPDATE_PROGRESS_EVENT,
                UpdateDownloadProgress {
                    version: version.clone(),
                    stage: "downloading".to_string(),
                    downloaded_bytes: downloaded,
                    total_bytes,
                    percent,
                    speed_bps,
                },
            );
            last_emit = Instant::now();
        }
    }

    if let Err(e) = file.flush().await {
        drop(file);
        let _ = tokio::fs::remove_file(&part_path).await;
        return Err(format!("落盘更新包失败：{}", e));
    }
    drop(file);

    let _ = app.emit(
        UPDATE_PROGRESS_EVENT,
        UpdateDownloadProgress {
            version: version.clone(),
            stage: "verifying".to_string(),
            downloaded_bytes: downloaded,
            total_bytes: total_bytes.or(Some(downloaded)),
            percent: Some(100.0),
            speed_bps: 0,
        },
    );

    let actual_sha256 = hex::encode(hasher.finalize());
    if !actual_sha256.eq_ignore_ascii_case(&expected_norm) {
        let _ = fs::remove_file(&part_path);
        logger::log_entry(
            LogLevel::Error,
            LogComponent::App,
            "prismdesk::updater",
            format!(
                "安装包 {} SHA-256 校验失败（期望={}，实际={}），已删除损坏文件",
                installer_name, expected_norm, actual_sha256
            ),
        );
        return Err("安装包 SHA-256 完整性校验失败，文件可能已损坏，请重试下载。".to_string());
    }
    let sha256_verified = true;

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&part_path, &final_path)
        .map_err(|e| format!("保存已校验安装包失败：{}", e))?;

    let _ = app.emit(
        UPDATE_PROGRESS_EVENT,
        UpdateDownloadProgress {
            version: version.clone(),
            stage: "ready".to_string(),
            downloaded_bytes: downloaded,
            total_bytes: Some(downloaded),
            percent: Some(100.0),
            speed_bps: 0,
        },
    );

    logger::log_entry(
        LogLevel::Info,
        LogComponent::App,
        "prismdesk::updater",
        format!(
            "更新包 {} 下载完成（{} 字节，SHA-256 校验={}）",
            installer_name, downloaded, sha256_verified
        ),
    );

    Ok(DownloadedUpdateInfo {
        version,
        installer_name,
        installer_path: final_path.to_string_lossy().to_string(),
        file_size: downloaded,
        sha256: actual_sha256,
        sha256_verified,
        reused_cached: false,
    })
}

#[cfg(windows)]
fn is_reparse_point(path: &Path) -> Result<bool, String> {
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileAttributesW(lp_file_name: *const u16) -> u32;
    }
    let wide: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return Err(format!("无法读取文件属性：{}", path.display()));
    }
    Ok((attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
}

#[cfg(windows)]
fn apply_readonly_uac_stage_acl(path: &Path) -> Result<(), String> {
    use std::ffi::c_void;
    const SDDL_REVISION_1: u32 = 1;
    const SE_FILE_OBJECT: u32 = 1;
    const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
    const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;

    #[link(name = "advapi32")]
    extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_sd: *const u16,
            string_sd_revision: u32,
            sd_out: *mut *mut c_void,
            sd_size_out: *mut u32,
        ) -> i32;
        fn GetSecurityDescriptorDacl(
            sd: *mut c_void,
            dacl_present: *mut i32,
            dacl: *mut *mut c_void,
            dacl_defaulted: *mut i32,
        ) -> i32;
        fn SetNamedSecurityInfoW(
            object_name: *const u16,
            object_type: u32,
            security_info: u32,
            owner: *mut c_void,
            group: *mut c_void,
            dacl: *mut c_void,
            sacl: *mut c_void,
        ) -> u32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(hmem: *mut c_void) -> *mut c_void;
    }

    // SYSTEM + Administrators: Full Access; Owner (current non-elevated user): Read & Execute only.
    // Strips WRITE_DATA / DELETE / WRITE_DAC from the current user to seal the UAC TOCTOU window.
    let sddl: Vec<u16> = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FRFX;;;OW)\0"
        .encode_utf16()
        .collect();
    let target: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let mut sd: *mut c_void = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        ) == 0
            || sd.is_null()
        {
            return Err("构建安全描述符失败".to_string());
        }
        let mut dacl_present = 0i32;
        let mut dacl_defaulted = 0i32;
        let mut dacl: *mut c_void = std::ptr::null_mut();
        let rc = if GetSecurityDescriptorDacl(
            sd,
            &mut dacl_present,
            &mut dacl,
            &mut dacl_defaulted,
        ) != 0
            && dacl_present != 0
        {
            SetNamedSecurityInfoW(
                target.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null_mut(),
            )
        } else {
            1
        };
        let _ = LocalFree(sd);
        if rc != 0 {
            return Err(format!("应用 UAC 暂存安全 ACL 失败 (Win32 error {rc})"));
        }
    }
    Ok(())
}

/// Anti-TOCTOU & anti-DLL-hijack staging for non-service UAC installer elevation:
/// 1. Rejects symlink/junction reparse points on the source installer and updates directory.
/// 2. Copies into a fresh empty per-run directory so adjacent untrusted DLLs cannot be hijacked.
/// 3. Re-verifies SHA-256 on the staged copy, then strips write/modify rights from the current
///    non-elevated user before invoking `ShellExecuteW("runas")`.
#[cfg(windows)]
fn stage_installer_for_uac_elevation(
    src_path: &Path,
    expected_sha256: Option<&str>,
) -> Result<PathBuf, String> {
    if is_reparse_point(src_path)? {
        return Err("安全拦截：更新安装包为符号链接或重解析点".to_string());
    }
    if let Some(parent) = src_path.parent() {
        if is_reparse_point(parent)? {
            return Err("安全拦截：更新目录为重解析点".to_string());
        }
    }
    let file_name = src_path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| is_safe_installer_filename(n))
        .ok_or_else(|| "非法的安装包文件名".to_string())?;

    let stage_root = config::prismdesk_data_dir().join("uac-stage");
    fs::create_dir_all(&stage_root).map_err(|e| format!("创建 UAC 安全暂存目录失败：{e}"))?;
    let nonce = format!(
        "{}-{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    );
    let stage_dir = stage_root.join(nonce);
    fs::create_dir(&stage_dir).map_err(|e| format!("创建隔离暂存子目录失败：{e}"))?;
    let staged_file = stage_dir.join(file_name);
    fs::copy(src_path, &staged_file).map_err(|e| format!("复制更新安装包到暂存目录失败：{e}"))?;

    // Re-verify SHA-256 on the isolated copy before locking down ACLs.
    require_verified_installer_sha256(&staged_file, expected_sha256)?;
    apply_readonly_uac_stage_acl(&staged_file)?;
    apply_readonly_uac_stage_acl(&stage_dir)?;
    Ok(staged_file)
}

#[cfg(windows)]
fn shell_execute_wide(verb: &str, file: &str, params: Option<&str>) -> Result<(), String> {
    use std::ffi::c_void;

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    let to_wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let verb_w = to_wide(verb);
    let file_w = to_wide(file);
    let params_w = params.map(to_wide);
    let params_ptr = params_w
        .as_ref()
        .map(|v| v.as_ptr())
        .unwrap_or(std::ptr::null());

    const SW_SHOWNORMAL: i32 = 1;
    let res = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb_w.as_ptr(),
            file_w.as_ptr(),
            params_ptr,
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if res <= 32 {
        return Err(match res {
            5 => "管理员权限被拒绝或取消，更新未启动".to_string(),
            2 | 3 => "找不到指定的更新安装包文件".to_string(),
            _ => format!("启动更新程序失败（Windows ShellExecute 返回码 {}）", res),
        });
    }
    Ok(())
}

fn ensure_path_inside_updates_dir(path: &Path) -> Result<PathBuf, String> {
    let updates_dir = updates_cache_dir();
    let canonical_dir = fs::canonicalize(&updates_dir)
        .map_err(|e| format!("无法访问更新缓存目录：{}", e))?;
    let canonical_file = fs::canonicalize(path)
        .map_err(|e| format!("安装包路径不存在或不可访问：{}", e))?;
    if !canonical_file.starts_with(&canonical_dir) {
        return Err("安全拦截：仅允许执行 PrismDesk 更新缓存目录中的已下载安装包".to_string());
    }
    let name = canonical_file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if !is_safe_installer_filename(name) {
        return Err(format!("安全拦截：非法的安装包文件名 {}", name));
    }
    Ok(canonical_file)
}

// The normal user process handles the relaunch. Never launch the GUI as SYSTEM.
#[cfg(windows)]
fn relaunch_after_service_update(version: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let path = std::env::current_exe().map_err(|e| e.to_string())?;
    let shell = PathBuf::from(std::env::var_os("SystemRoot").ok_or("找不到 Windows")?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    std::process::Command::new(shell)
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command",
            r#"$end=(Get-Date).AddMinutes(3); while ((Get-Date) -lt $end) {
                Start-Sleep -Seconds 2
                $app=Get-Item -LiteralPath $env:PRISMDESK_RESTART_APP -ErrorAction SilentlyContinue
                $svc=Get-Service -Name PrismDeskService -ErrorAction SilentlyContinue
                if ($app.VersionInfo.ProductVersion -eq $env:PRISMDESK_RESTART_VERSION -and $svc.Status -eq 'Running') {
                    Start-Sleep -Seconds 3
                    Start-Process -FilePath $app.FullName
                    break
                }
            }"#])
        .env("PRISMDESK_RESTART_APP", path).env("PRISMDESK_RESTART_VERSION", version)
        .creation_flags(0x08000000).spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(windows)]
async fn stage_official_update(path: &Path) -> Result<(), String> {
    use prismdesk_host::ipc::{send_ipc_request_async, IpcRequest, IpcResponseData, DEFAULT_PIPE_NAME};
    let file = path.file_name().and_then(|v| v.to_str()).ok_or("安装包名称错误")?;
    let version = file.strip_prefix("PrismDesk-Setup-")
        .and_then(|v| v.strip_suffix("-x64.exe")).ok_or("服务更新仅支持官方稳定版")?;
    if !version.bytes().all(|c| c.is_ascii_digit() || c == b'.') || !is_newer_version(current_app_version(), version) {
        return Err("仅允许安装更新的稳定版本".into());
    }
    let url = format!("https://github.com/{DEFAULT_GITHUB_REPO}/releases/download/v{version}/{file}.sig");
    let mut response = build_http_client(20, true)?.get(url).send().await
        .and_then(|r| r.error_for_status()).map_err(|e| format!("无法下载官方签名，未安装更新。{e}"))?;
    let mut signature = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if signature.len() + chunk.len() > 820 { return Err("更新签名过长".into()); }
        signature.extend_from_slice(&chunk);
    }
    let proof = String::from_utf8(signature).map_err(|_| "更新签名格式错误")?;
    if tokio::fs::metadata(path).await.map_err(|e| e.to_string())?.len() > 32 * 1024 * 1024 {
        return Err("更新包超出服务安装大小限制，请使用安装向导".into());
    }
    let bytes = tokio::fs::read(path).await.map_err(|e| e.to_string())?;
    if prismdesk_host::signed_update::verify(&proof, &bytes).map_err(|_| "官方签名验证未通过，已停止安装")? != version {
        return Err("签名版本与安装包不符".into());
    }
    let request = IpcRequest::StageSignedUpdate { proof, installer_hex: hex::encode(bytes) };
    let result = tokio::time::timeout(Duration::from_secs(30), send_ipc_request_async(DEFAULT_PIPE_NAME, request))
        .await.map_err(|_| "更新服务未及时响应，请先确认安装状态")??;
    if !result.ok || !matches!(result.data, Some(IpcResponseData::Bool(true))) {
        return Err(result.error.unwrap_or_else(|| "后台服务未接受更新".into()));
    }
    if let Err(e) = relaunch_after_service_update(version) {
        logger::log_entry(LogLevel::Warn, LogComponent::App, "prismdesk::updater", format!("更新后需手动重新打开客户端：{e}"));
    }
    Ok(())
}

#[tauri::command]
pub async fn install_downloaded_update(
    app: AppHandle,
    installer_path: String,
    expected_sha256: Option<String>,
    silent: Option<bool>,
) -> Result<bool, String> {
    let safe_path = ensure_path_inside_updates_dir(Path::new(&installer_path))?;

    require_verified_installer_sha256(&safe_path, expected_sha256.as_deref())?;

    let silent_mode = silent.unwrap_or(true);
    #[cfg(windows)]
    if silent_mode && configured_repo() == DEFAULT_GITHUB_REPO {
        let service = tokio::task::spawn_blocking(crate::host_ipc::query_host_status_snapshot_sync)
            .await.ok().flatten();
        if service.is_some_and(|s| s.run_mode == "windows_service_worker") {
            stage_official_update(&safe_path).await?;
            logger::log_entry(LogLevel::Info, LogComponent::App, "prismdesk::updater",
                "官方签名已验证，系统服务已接受更新，即将断开当前会话");
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(750)).await;
                app.exit(0);
            });
            return Ok(true);
        }
    }
    let args = if silent_mode {
        "/S /UPDATE=1 /RELAUNCH=1"
    } else {
        "/UPDATE=1 /RELAUNCH=1"
    };

    logger::log_entry(
        LogLevel::Info,
        LogComponent::App,
        "prismdesk::updater",
        format!(
            "准备启动更新安装包 {}（模式={}），即将退出当前实例以完成覆盖升级",
            safe_path.display(),
            if silent_mode { "静默自动升级" } else { "向导安装" }
        ),
    );

    // Stop active streaming sessions cleanly before launching the installer
    crate::native_client::stop_all_local_sessions_silent();

    #[cfg(windows)]
    {
        let staged_path = stage_installer_for_uac_elevation(&safe_path, expected_sha256.as_deref())?;
        let path_str = staged_path.to_string_lossy().to_string();
        shell_execute_wide("runas", &path_str, Some(args))?;
    }

    #[cfg(not(windows))]
    {
        let _ = args;
        return Err("自动安装更新当前仅支持 Windows 平台".to_string());
    }

    // Exit PrismDesk shortly after returning Ok so the NSIS installer can overwrite PrismDesk.exe
    let app_handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(250));
        app_handle.exit(0);
    });

    Ok(true)
}

#[tauri::command]
pub fn open_release_page(url: Option<String>) -> Result<bool, String> {
    let target = url
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(releases_page_url);
    validate_remote_url(&target)?;

    #[cfg(windows)]
    {
        shell_execute_wide("open", &target, None)?;
        Ok(true)
    }

    #[cfg(not(windows))]
    {
        let _ = target;
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_prerelease() {
        assert!(is_newer_version("0.1.4", "0.1.5"));
        assert!(is_newer_version("v0.1.4", "v0.2.0"));
        assert!(is_newer_version("0.1.4", "1.0.0"));
        assert!(!is_newer_version("0.1.4", "0.1.4"));
        assert!(!is_newer_version("0.1.4", "v0.1.3"));
        assert!(is_newer_version("0.1.5-beta.1", "0.1.5"));
        assert!(!is_newer_version("0.1.5", "0.1.5-beta.1"));
        assert!(is_newer_version("0.1.4", "0.1.5-rc.1"));
    }

    #[test]
    fn parses_sha256_sums_lines_accurately() {
        let sums = "\
9a512fe5baa4a9bc0dc8d974929704faea1409a900cddb9e5174dcf1928f6e52  PrismDesk-Setup-0.1.4-x64.exe
0ea02b3d6cfbb8cb0a8f9dc74ebfe5aa6ab0109b63345460aa12c5b43be9c431 *PrismDesk.exe
b9b9bbc3b3b9b0e7944c76383fcf444fae11b0926fdaec65212ff44ea45a9547  PrismDeskService.exe
";
        assert_eq!(
            parse_sha256_from_sums(sums, "PrismDesk-Setup-0.1.4-x64.exe").as_deref(),
            Some("9a512fe5baa4a9bc0dc8d974929704faea1409a900cddb9e5174dcf1928f6e52")
        );
        assert_eq!(
            parse_sha256_from_sums(sums, "prismdesk.exe").as_deref(),
            Some("0ea02b3d6cfbb8cb0a8f9dc74ebfe5aa6ab0109b63345460aa12c5b43be9c431")
        );
        assert_eq!(parse_sha256_from_sums(sums, "missing.exe"), None);
    }

    #[test]
    fn parses_github_digest_field() {
        assert_eq!(
            parse_sha256_digest(
                "sha256:9a512fe5baa4a9bc0dc8d974929704faea1409a900cddb9e5174dcf1928f6e52"
            )
            .as_deref(),
            Some("9a512fe5baa4a9bc0dc8d974929704faea1409a900cddb9e5174dcf1928f6e52")
        );
        assert_eq!(parse_sha256_digest("sha256:not-valid"), None);
    }

    #[test]
    fn mirror_prefix_rewrites_only_github_download_urls() {
        let gh = "https://github.com/LionKo/PrismDesk/releases/download/v0.1.5/PrismDesk-Setup-0.1.5-x64.exe";
        assert_eq!(
            apply_mirror_prefix(gh, Some("https://ghfast.top")),
            format!("https://ghfast.top/{}", gh)
        );
        assert_eq!(
            apply_mirror_prefix(gh, Some("https://ghfast.top/")),
            format!("https://ghfast.top/{}", gh)
        );
        // Direct manifest JSON URL should NOT be treated as a mirror prefix
        assert_eq!(
            apply_mirror_prefix(gh, Some("https://updates.example.com/latest.json")),
            gh
        );
        // Non-github URL untouched
        let custom = "https://cdn.example.com/PrismDesk-Setup-0.1.5-x64.exe";
        assert_eq!(
            apply_mirror_prefix(custom, Some("https://ghfast.top/")),
            custom
        );
    }

    #[test]
    fn validates_safe_installer_filenames_and_urls() {
        assert!(is_safe_installer_filename("PrismDesk-Setup-0.1.5-x64.exe"));
        assert!(!is_safe_installer_filename("../evil.exe"));
        assert!(!is_safe_installer_filename("sub\\PrismDesk.exe"));
        assert!(!is_safe_installer_filename("script.ps1"));
        assert!(!is_safe_installer_filename(""));

        assert!(validate_remote_url("https://github.com/LionKo/PrismDesk/releases").is_ok());
        assert!(validate_remote_url("http://127.0.0.1:8080/latest.json").is_ok());
        assert!(validate_remote_url("http://example.com/setup.exe").is_err());
        assert!(validate_remote_url("file:///C:/setup.exe").is_err());
    }

    #[test]
    fn picks_setup_installer_asset_over_raw_binaries() {
        let assets = vec![
            GitHubReleaseAsset {
                name: "prismdesk.exe".into(),
                size: 7_000_000,
                url: None,
                browser_download_url: "https://github.com/x/prismdesk.exe".into(),
                digest: None,
            },
            GitHubReleaseAsset {
                name: "PrismDesk-Setup-0.1.5-x64.exe".into(),
                size: 3_300_000,
                url: Some("https://api.github.com/repos/x/assets/1".into()),
                browser_download_url: "https://github.com/x/PrismDesk-Setup-0.1.5-x64.exe".into(),
                digest: Some(
                    "sha256:9a512fe5baa4a9bc0dc8d974929704faea1409a900cddb9e5174dcf1928f6e52"
                        .into(),
                ),
            },
        ];
        let picked = pick_installer_asset(&assets).expect("should pick setup exe");
        assert_eq!(picked.name, "PrismDesk-Setup-0.1.5-x64.exe");
    }

    #[test]
    fn computes_file_sha256_accurately() {
        let tmp = std::env::temp_dir().join(format!(
            "prismdesk-updater-sha-test-{}.bin",
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        fs::write(&tmp, b"prismdesk-update-test").expect("write tmp");
        let (hash, len) = compute_file_sha256(&tmp).expect("hash tmp");
        let _ = fs::remove_file(&tmp);
        assert_eq!(len, 21);
        assert_eq!(hash.len(), 64);
        let expected = hex::encode(Sha256::digest(b"prismdesk-update-test"));
        assert_eq!(hash, expected);
    }

    #[test]
    fn version_info_matches_cargo_pkg_version() {
        let info = build_app_version_info();
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(info.tag, format!("v{}", env!("CARGO_PKG_VERSION")));
        assert_eq!(info.product_name, "PrismDesk");
    }

    #[test]
    fn github_token_attached_only_for_exact_github_https_hosts() {
        assert!(is_github_token_eligible_url(
            "https://api.github.com/repos/LionKo/PrismDesk/releases/latest"
        ));
        assert!(is_github_token_eligible_url(
            "https://github.com/LionKo/PrismDesk/releases/download/v0.1.8/latest.json"
        ));
        assert!(!is_github_token_eligible_url(
            "http://api.github.com/repos/LionKo/PrismDesk/releases/latest"
        ));
        assert!(!is_github_token_eligible_url(
            "https://proxy.example.com/https://github.com/LionKo/PrismDesk/latest.json"
        ));
        assert!(!is_github_token_eligible_url(
            "https://evil-github.com/latest.json"
        ));
        assert!(!is_github_token_eligible_url(
            "https://github.com.evil.org/latest.json"
        ));
    }

    #[test]
    fn installer_sha256_verification_rejects_missing_or_mismatched_digests() {
        let tmp = std::env::temp_dir().join(format!(
            "prismdesk-updater-require-sha-{}.exe",
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        fs::write(&tmp, b"fake-installer-bytes").expect("write tmp");
        let good = hex::encode(Sha256::digest(b"fake-installer-bytes"));

        assert!(require_verified_installer_sha256(&tmp, None).is_err());
        assert!(require_verified_installer_sha256(&tmp, Some("not-a-sha")).is_err());
        assert!(require_verified_installer_sha256(
            &tmp,
            Some("0000000000000000000000000000000000000000000000000000000000000000")
        )
        .is_err());
        assert_eq!(
            require_verified_installer_sha256(&tmp, Some(&good)).unwrap(),
            good
        );
        assert_eq!(
            require_verified_installer_sha256(&tmp, Some(&format!("sha256:{good}"))).unwrap(),
            good
        );
        assert!(require_expected_sha256(None).is_err());
        assert_eq!(
            parse_sha256_from_latest_json(&format!(
                r#"{{"version":"0.1.9","sha256":"sha256:{good}"}}"#
            )),
            Some(good)
        );
        assert_eq!(
            parse_sha256_from_latest_json(r#"{"version":"0.1.9"}"#),
            None
        );

        let _ = fs::remove_file(&tmp);
    }
}
