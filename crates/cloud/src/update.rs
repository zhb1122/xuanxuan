//! GitHub release update checker.
//!
//! Checks the configured GitHub repository's latest release and reports whether a newer
//! version than the running one is available.

use serde::Deserialize;
use std::path::Path;
use std::time::Duration;

/// GitHub repository that hosts releases of this app.
pub const UPDATE_REPO: &str = "zhb1122/xuanxuan";
/// Public page of the repository.
pub const UPDATE_PAGE: &str = "https://github.com/zhb1122/xuanxuan";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    /// Version without a leading `v`, e.g. `0.1.1`.
    pub version: String,
    /// Release tag, e.g. `v0.1.1`.
    pub tag: String,
    /// Direct download URL of the Windows installer asset.
    pub download_url: String,
    /// HTML page of the release.
    pub html_url: String,
    /// Release notes.
    pub notes: String,
}

#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

fn parse_version(raw: &str) -> Option<(u64, u64, u64)> {
    let s = raw.trim().trim_start_matches(|c: char| c == 'v' || c == 'V');
    let mut parts = s.split('.');
    let take = |p: Option<&str>| -> Option<u64> {
        let digits: String = p?.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            None
        } else {
            digits.parse().ok()
        }
    };
    let major = take(parts.next())?;
    let minor = take(parts.next()).unwrap_or(0);
    let patch = take(parts.next()).unwrap_or(0);
    Some((major, minor, patch))
}

fn build_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(concat!("xuanxuan-updater/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| "更新客户端初始化失败".to_string())
}

/// Returns `Ok(Some(info))` when the latest GitHub release is newer than `current_version`.
///
/// Uses the public `releases/latest` redirect first (no GitHub API rate limit), falling back
/// to the REST API only if that fails.
pub async fn check_latest_update(current_version: &str) -> Result<Option<UpdateInfo>, String> {
    let Some(current) = parse_version(current_version) else {
        return Err("当前版本号无效".to_string());
    };
    let info = match check_via_redirect().await {
        Ok(info) => info,
        Err(redirect_err) => check_via_api().await.map_err(|api_err| format!("{redirect_err}；{api_err}"))?,
    };
    let Some(info) = info else {
        return Ok(None);
    };
    let Some(latest) = parse_version(&info.version) else {
        return Ok(None);
    };
    if latest <= current {
        return Ok(None);
    }
    Ok(Some(info))
}

/// Resolve the latest release tag from `github.com/<repo>/releases/latest` without following
/// redirects and without touching the rate-limited REST API.
async fn check_via_redirect() -> Result<Option<UpdateInfo>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(concat!("xuanxuan-updater/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "更新客户端初始化失败".to_string())?;
    let url = format!("https://github.com/{UPDATE_REPO}/releases/latest");
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|_| "无法连接更新服务器".to_string())?;
    let status = response.status().as_u16();
    if status == 404 {
        return Err("尚未发布任何版本".to_string());
    }
    let location = response
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let Some((_, tag)) = location.rsplit_once("/releases/tag/") else {
        return Err(format!("更新地址异常（HTTP {status}）"));
    };
    let tag = tag.split(['?', '#', '/']).next().unwrap_or("").trim().to_string();
    if tag.is_empty() {
        return Err("更新地址异常".to_string());
    }
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    let download_url = format!(
        "https://github.com/{UPDATE_REPO}/releases/download/{tag}/XuanXuan-Setup.exe"
    );
    let html_url = format!("https://github.com/{UPDATE_REPO}/releases/tag/{tag}");
    Ok(Some(UpdateInfo {
        version,
        tag,
        download_url,
        html_url,
        notes: String::new(),
    }))
}

async fn check_via_api() -> Result<Option<UpdateInfo>, String> {
    let client = build_client()?;
    let url = format!("https://api.github.com/repos/{UPDATE_REPO}/releases/latest");
    let response = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|_| "无法连接更新服务器".to_string())?;
    if response.status().as_u16() == 404 {
        return Err("尚未发布任何版本".to_string());
    }
    if !response.status().is_success() {
        return Err(format!("更新接口返回异常（HTTP {}）", response.status().as_u16()));
    }
    let release: Release = response
        .json()
        .await
        .map_err(|_| "更新信息解析失败".to_string())?;
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let lower = |name: &str| name.to_ascii_lowercase();
    let asset = release
        .assets
        .iter()
        .find(|a| lower(&a.name).ends_with("setup.exe"))
        .or_else(|| release.assets.iter().find(|a| lower(&a.name).ends_with(".exe")));
    let Some(asset) = asset else {
        return Err("新版本没有可用的安装包".to_string());
    };
    Ok(Some(UpdateInfo {
        version: release.tag_name.trim_start_matches(['v', 'V']).to_string(),
        tag: release.tag_name,
        download_url: asset.browser_download_url.clone(),
        html_url: release.html_url,
        notes: release.body,
    }))
}

/// Download the installer asset to `dest` (overwrites).
pub async fn download_installer(info: &UpdateInfo, dest: &Path) -> Result<(), String> {
    let client = build_client()?;
    let response = client
        .get(&info.download_url)
        .timeout(Duration::from_secs(300))
        .send()
        .await
        .map_err(|_| "下载更新安装包失败".to_string())?;
    if !response.status().is_success() {
        return Err(format!("下载更新安装包失败（HTTP {}）", response.status().as_u16()));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|_| "下载更新安装包失败".to_string())?;
    if bytes.len() < 1024 * 1024 {
        return Err("下载的安装包不完整".to_string());
    }
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(dest, &bytes).map_err(|e| format!("保存更新安装包失败：{e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing_and_ordering() {
        assert_eq!(parse_version("0.1.0"), Some((0, 1, 0)));
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("1.2.3-beta"), Some((1, 2, 3)));
        assert_eq!(parse_version("1.2"), Some((1, 2, 0)));
        assert!(parse_version("1.2.3") > parse_version("1.2.2"));
        assert!(parse_version("v0.2.0") > parse_version("0.1.9"));
        assert_eq!(parse_version(""), None);
    }
}
