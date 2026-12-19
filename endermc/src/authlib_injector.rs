//! Download and injection of the authlib-injector agent, used for third-party (Yggdrasil)
//! login services such as LittleSkin.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use portablemc::http;
use portablemc::mirror;

/// Official metadata endpoint of authlib-injector.
pub const OFFICIAL_LATEST_URL: &str = "https://authlib-injector.yushi.moe/artifact/latest.json";

/// BMCLAPI mirror of the metadata endpoint, used when a mirror is configured.
pub const BMCLAPI_LATEST_URL: &str = "https://bmclapi2.bangbang93.com/mirrors/authlib-injector/artifact/latest.json";

/// Latest authlib-injector artifact metadata, supporting both the official (camelCase)
/// and BMCLAPI mirror (snake_case) formats.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestArtifact {
    /// Build number (official format).
    #[serde(default, alias = "build_number")]
    pub build_number: u32,
    /// Version string.
    #[serde(default, alias = "version")]
    pub version: String,
    /// Release time (informational).
    #[serde(default, alias = "release_time")]
    pub release_time: Option<String>,
    /// Download URL of the agent JAR.
    #[serde(default, alias = "download_url")]
    pub download_url: String,
    /// Checksums, only SHA-256 is used.
    #[serde(default, alias = "checksums")]
    pub checksums: Checksums,
}

#[derive(Debug, serde::Deserialize, serde::Serialize, Default)]
pub struct Checksums {
    #[serde(default)]
    pub sha256: String,
}

/// Download URL rewrite for the official artifact URL to the BMCLAPI mirror, the
/// official URL has the form `https://authlib-injector.yushi.moe/artifact/<...>`.
fn mirror_artifact_url(url: &str) -> String {
    if mirror::mirror_base().is_some() {
        if let Some(rest) = url.strip_prefix("https://authlib-injector.yushi.moe/artifact/") {
            return format!("https://bmclapi2.bangbang93.com/mirrors/authlib-injector/artifact/{rest}");
        }
    }
    url.to_string()
}

/// Ensure the authlib-injector agent JAR is present and up-to-date in the given main
/// directory, downloading it if needed. Returns the JAR path and its version.
pub fn ensure_agent(main_dir: &Path) -> Result<(PathBuf, String), String> {

    let agent_dir = main_dir.join("authlib-injector");
    let jar_path = agent_dir.join("authlib-injector.jar");
    let meta_path = agent_dir.join("latest.json");

    // Choose the metadata endpoint, prefer the mirror when configured.
    let latest_url = if mirror::mirror_base().is_some() {
        BMCLAPI_LATEST_URL
    } else {
        OFFICIAL_LATEST_URL
    };

    // Fetch the latest artifact metadata.
    let latest = portablemc::tokio::sync(fetch_metadata(latest_url))?;

    // If the JAR is already present with the expected SHA-256, we are done.
    if jar_path.is_file() && meta_path.is_file() {
        if let Ok(content) = std::fs::read_to_string(&meta_path) {
            if let Ok(saved) = serde_json::from_str::<LatestArtifact>(&content) {
                if saved.sha256_checksum() == latest.sha256_checksum()
                    && file_sha256(&jar_path).map(|h| h == saved.sha256_checksum()).unwrap_or(false)
                {
                    return Ok((jar_path, latest.version.clone()));
                }
            }
        }
    }

    // Otherwise download the agent.
    let download_url = mirror_artifact_url(&latest.download_url);
    println!("正在下载 authlib-injector {version} (来自 {download_url})...", version = latest.version);

    let (bytes, actual_sha256) = portablemc::tokio::sync(download_and_hash(&download_url))?;

    let expected_sha256 = latest.sha256_checksum();
    if !expected_sha256.is_empty() && actual_sha256 != expected_sha256 {
        return Err(format!(
            "authlib-injector 下载校验失败: 期望 SHA-256 {expected_sha256}, 实际 {actual_sha256}"
        ));
    }

    std::fs::create_dir_all(&agent_dir).map_err(|e| e.to_string())?;
    std::fs::write(&jar_path, &bytes).map_err(|e| e.to_string())?;
    std::fs::write(&meta_path, serde_json::to_vec_pretty(&latest).unwrap_or_default())
        .map_err(|e| e.to_string())?;

    println!("authlib-injector {version} 就绪 ({jar_path})", version = latest.version, jar_path = jar_path.display());
    Ok((jar_path, latest.version))

}

impl LatestArtifact {
    fn sha256_checksum(&self) -> String {
        self.checksums.sha256.to_lowercase()
    }
}

async fn fetch_metadata(url: &str) -> Result<LatestArtifact, String> {
    let client = http::client().map_err(|e| e.to_string())?;
    let res = client.get(url).send().await
        .map_err(|e| format!("无法获取 authlib-injector 元数据: {e}"))?;
    res.json::<LatestArtifact>().await
        .map_err(|e| format!("authlib-injector 元数据无效: {e}"))
}

async fn download_and_hash(url: &str) -> Result<(Vec<u8>, String), String> {

    let client = http::client().map_err(|e| e.to_string())?;

    let mut res = client.get(url).send().await
        .map_err(|e| format!("无法下载 authlib-injector: {e}"))?;

    // Retry once on transient errors.
    if res.status() != reqwest::StatusCode::OK {
        let status = res.status();
        if status.is_server_error() || status == reqwest::StatusCode::NOT_FOUND {
            res = client.get(url).send().await
                .map_err(|e| format!("无法下载 authlib-injector: {e}"))?;
        }
    }

    if res.status() != reqwest::StatusCode::OK {
        return Err(format!("无法下载 authlib-injector: HTTP {}", res.status().as_u16()));
    }

    let mut bytes = Vec::new();
    let mut digest = Sha256::new();
    while let Some(chunk) = res.chunk().await.map_err(|e| format!("下载 authlib-injector 失败: {e}"))? {
        digest.update(&chunk);
        bytes.extend_from_slice(&chunk);
    }

    Ok((bytes, format!("{:x}", digest.finalize())))

}

/// Compute the SHA-256 of a local file, returns none if the file cannot be read.
fn file_sha256(path: &Path) -> Option<String> {
    let data = std::fs::read(path).ok()?;
    let mut digest = Sha256::new();
    digest.update(&data);
    Some(format!("{:x}", digest.finalize()))
}

/// Build the `-javaagent` JVM argument that enables the Yggdrasil injection for the
/// given API root URL.
pub fn javaagent_arg(jar_path: &Path, api_root: &str) -> String {
    format!("-javaagent:{}={}", jar_path.display(), api_root)
}
