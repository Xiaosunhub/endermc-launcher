//! Modrinth mod search and download support.
//!
//! Uses the public Modrinth API v2 (api.modrinth.com / cdn.modrinth.com). The
//! HTTP client comes from `portablemc::http::client()` so system trust store,
//! proxies and custom CAs all apply. Downloads go straight into `.minecraft/mods`.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::ui;

/// Modrinth API base (v2). Can be overridden for third-party mirrors.
const API_BASE: &str = "https://api.modrinth.com/v2";
const API_BASE_ENV: &str = "ENDERMC_MODRINTH_API";

fn api_base() -> String {
    std::env::var(API_BASE_ENV)
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| API_BASE.to_string())
}

/// A search hit returned by `/search`.
#[derive(Debug, Clone, Deserialize)]
pub struct SearchHit {
    pub project_id: String,
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub downloads: u64,
}

/// A file belonging to a version.
#[derive(Debug, Clone, Deserialize)]
pub struct VersionFile {
    pub url: String,
    pub filename: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub primary: bool,
}

/// A project version returned by `/project/{id}/version`.
#[derive(Debug, Clone, Deserialize)]
pub struct Version {
    pub id: String,
    pub project_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version_number: String,
    #[serde(default)]
    pub game_versions: Vec<String>,
    #[serde(default)]
    pub loaders: Vec<String>,
    #[serde(default)]
    pub files: Vec<VersionFile>,
}

/// Search mods by keyword, optionally filtering by loader and game version.
pub fn search(query: &str, loader: Option<&str>, game_version: Option<&str>, limit: usize) -> Result<Vec<SearchHit>, String> {
    let client = portablemc::http::client().map_err(|e| format!("HTTP 客户端初始化失败: {e}"))?;

    // Facets is a JSON array of arrays, URL-encoded as a query value.
    let mut facets: Vec<Vec<String>> = vec![vec!["project_type:mod".to_string()]];
    if let Some(loader) = loader.filter(|l| !l.is_empty()) {
        facets.push(vec![format!("categories:{loader}")]);
    }
    if let Some(gv) = game_version.filter(|v| !v.is_empty()) {
        facets.push(vec![format!("versions:{gv}")]);
    }
    let facets_json = serde_json::to_string(&facets).map_err(|e| e.to_string())?;

    let url = format!(
        "{}/search?query={}&limit={}&facets={}",
        api_base(),
        urlencode(query),
        limit.min(100),
        urlencode(&facets_json),
    );

    let response = portablemc::tokio::sync(async {
        client.get(&url)
            .header(reqwest::header::ACCEPT, "application/json")
            .send().await?
            .error_for_status()?
            .json::<serde_json::Value>().await
    }).map_err(|e| format!("搜索 Modrinth 失败: {e}"))?;

    let hits = response.get("hits")
        .and_then(|h| h.as_array())
        .ok_or_else(|| "Modrinth 搜索响应格式异常 (缺少 hits)".to_string())?;

    let mut result = Vec::new();
    for hit in hits {
        if let Ok(parsed) = serde_json::from_value::<SearchHit>(hit.clone()) {
            result.push(parsed);
        }
    }
    Ok(result)
}

/// List available versions of a project, filtered by loader and game version.
pub fn versions(project_id: &str, loader: Option<&str>, game_version: Option<&str>, limit: usize) -> Result<Vec<Version>, String> {
    let client = portablemc::http::client().map_err(|e| format!("HTTP 客户端初始化失败: {e}"))?;

    let mut query = Vec::new();
    if let Some(loader) = loader.filter(|l| !l.is_empty()) {
        query.push(format!("loaders={}", urlencode(&format!("[\"{loader}\"]"))));
    }
    if let Some(gv) = game_version.filter(|v| !v.is_empty()) {
        query.push(format!("game_versions={}", urlencode(&format!("[\"{gv}\"]"))));
    }
    let suffix = if query.is_empty() { String::new() } else { format!("?{}", query.join("&")) };
    let url = format!("{}/project/{}/version{}", api_base(), urlencode(project_id), suffix);

    let list = portablemc::tokio::sync(async {
        client.get(&url)
            .header(reqwest::header::ACCEPT, "application/json")
            .send().await?
            .error_for_status()?
            .json::<Vec<Version>>().await
    }).map_err(|e| format!("获取版本列表失败: {e}"))?;

    Ok(list.into_iter().take(limit.max(1)).collect())
}

/// Download a single version's primary (or first) file into `mods_dir`.
/// Returns the full path of the downloaded jar.
pub fn download_version(version: &Version, mods_dir: &Path) -> Result<PathBuf, String> {
    let file = version.files.iter()
        .find(|f| f.primary)
        .or_else(|| version.files.first())
        .ok_or_else(|| format!("版本 {} 没有可下载文件", version.name))?;

    download_file(&file.url, &file.filename, mods_dir)
}

/// Download a file from an arbitrary URL into `mods_dir`.
pub fn download_file(url: &str, filename: &str, mods_dir: &Path) -> Result<PathBuf, String> {
    let client = portablemc::http::client().map_err(|e| format!("HTTP 客户端初始化失败: {e}"))?;

    std::fs::create_dir_all(mods_dir)
        .map_err(|e| format!("无法创建 mods 目录 {}: {e}", mods_dir.display()))?;

    // Sanitize the filename: no path separators allowed.
    let safe_name = filename.replace(['/', '\\'], "_");
    let target = mods_dir.join(&safe_name);

    ui::log(format!("正在下载 Mod: {safe_name} ..."));

    let response = portablemc::tokio::sync(async {
        client.get(url)
            .header(reqwest::header::USER_AGENT, "EnderMC/0.2")
            .send().await?
            .error_for_status().map_err(reqwest::Error::from)?
            .bytes().await
    }).map_err(|e| format!("下载失败 ({url}): {e}"))?;

    std::fs::write(&target, &response)
        .map_err(|e| format!("无法写入 {}: {e}", target.display()))?;

    ui::log(format!("下载完成: {} ({:.1} KiB)", target.display(), response.len() as f64 / 1024.0));
    Ok(target)
}

/// Minimal percent-encoding for query values.
fn urlencode(input: &str) -> String {
    let mut out = String::new();
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urlencode_basic() {
        assert_eq!(urlencode("fabric api"), "fabric%20api");
        assert_eq!(urlencode("[[\"project_type:mod\"]]"), "%5B%5B%22project_type%3Amod%22%5D%5D");
        assert_eq!(urlencode("1.21.1"), "1.21.1");
    }
}
