//! This module provides various HTTP(S) request utilities, everything is based on 
//! async reqwest with tokio.

use std::time::Duration;

use once_cell::sync::OnceCell;
use reqwest::{Client, ClientBuilder};


/// The user agent to be used on each HTTP request.
pub const USER_AGENT: &str = concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION"));

/// Environment variable to skip TLS certificate verification entirely (last-resort
/// fallback for networks with broken TLS interception, similar to HMCL's 
/// "跳过 HTTPS 证书验证" option). Set to `1`/`true`/`yes`/`on` to enable.
pub const TLS_SKIP_VERIFY_ENV_VAR: &str = "PMC_TLS_SKIP_VERIFY";

/// Environment variable pointing to a PEM file containing additional trusted CA
/// certificates (custom root CA, corporate or school proxy certificate, ...). These
/// are added on top of the platform certificate store.
pub const TLS_CA_FILE_ENV_VAR: &str = "PMC_TLS_CA_FILE";

/// Environment variable to force the use of the given HTTP(S)/SOCKS proxy for all
/// requests, e.g. `http://127.0.0.1:7890` or `socks5://127.0.0.1:1080`.
pub const PROXY_ENV_VAR: &str = "PMC_PROXY";

/// Get a new client builder for async HTTP(S) requests.
pub fn builder() -> ClientBuilder {
    // Reqwest requires a process-wide rustls crypto provider, we install ring unless
    // the application has already installed its own, so the error is ignored.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut builder = Client::builder()
        .user_agent(USER_AGENT)
        // Avoid hanging forever on unreachable or filtered endpoints (e.g. when a 
        // mirror host is blocked), any of these errors trigger the download retry logic.
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        // Keep enough idle connections alive to avoid re-handshaking TLS on the 
        // concurrent batch downloads (default batch concurrency is 40).
        .pool_idle_timeout(Duration::from_secs(60))
        .pool_max_idle_per_host(64)
        .tcp_nodelay(true);

    // Custom CA certificates, on top of the platform certificate store.
    if let Some(ca_file) = std::env::var_os(TLS_CA_FILE_ENV_VAR) {
        let ca_file = std::path::PathBuf::from(ca_file);
        if !ca_file.as_os_str().is_empty() {
            match std::fs::read(&ca_file) {
                Ok(buf) => match reqwest::Certificate::from_pem(&buf) {
                    Ok(cert) => {
                        builder = builder.add_root_certificate(cert);
                    }
                    Err(e) => {
                        eprintln!("警告: 无法解析 CA 证书文件 {}: {e}", ca_file.display());
                    }
                },
                Err(e) => {
                    eprintln!("警告: 无法读取 CA 证书文件 {}: {e}", ca_file.display());
                }
            }
        }
    }

    // Skip TLS certificate verification (last resort fallback, like HMCL's option).
    // This is insecure and must only be enabled when nothing else works.
    if env_flag_is_truthy(TLS_SKIP_VERIFY_ENV_VAR) {
        eprintln!("警告: 已跳过 HTTPS 证书验证 (PMC_TLS_SKIP_VERIFY)，此模式不安全，仅在证书问题无法解决时使用");
        builder = builder.danger_accept_invalid_certs(true);
    }

    // Explicit proxy override.
    if let Ok(proxy_url) = std::env::var(PROXY_ENV_VAR) {
        let proxy_url = proxy_url.trim();
        if !proxy_url.is_empty() {
            match reqwest::Proxy::all(proxy_url) {
                Ok(proxy) => {
                    builder = builder.proxy(proxy);
                }
                Err(e) => {
                    eprintln!("警告: 无效的代理地址 {proxy_url}: {e}");
                }
            }
        }
    }

    builder
}

/// Return true if the given environment variable is set to a truthy value.
fn env_flag_is_truthy(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| {
        matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
    })
}

/// Return the singleton instance for the HTTP client to be used internally by PMC.
pub fn client() -> reqwest::Result<Client> {
    static INSTANCE: OnceCell<Client> = OnceCell::new();
    let inst = INSTANCE.get_or_try_init(|| {
        builder().build()
    })?;
    Ok(inst.clone())
}
