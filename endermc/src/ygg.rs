//! Yggdrasil third-party authentication client (authlib-injector standard), used for
//! services such as LittleSkin.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use portablemc::http;


/// Well-known auth servers, used when the user gives a shorthand name instead of a
/// full Yggdrasil API root URL.
pub const WELL_KNOWN_SERVERS: &[(&str, &str)] = &[
    ("littleskin", "https://littleskin.cn/api/yggdrasil"),
    ("little_skin", "https://littleskin.cn/api/yggdrasil"),
    ("mojang", "https://authserver.mojang.com"),
    ("ely", "https://auth.ely.by/api/authlib-injector"),
    ("elyby", "https://auth.ely.by/api/authlib-injector"),
];

/// Resolve a server name or URL to a Yggdrasil API root URL (without trailing slash).
pub fn resolve_api_root(server: &str) -> String {
    let server = server.trim();
    for (name, url) in WELL_KNOWN_SERVERS {
        if server.eq_ignore_ascii_case(name) {
            return url.trim_end_matches('/').to_string();
        }
    }
    server.trim_end_matches('/').to_string()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AuthenticateBody<'a> {
    agent: AgentBody,
    username: &'a str,
    password: &'a str,
    client_token: &'a str,
    request_user: bool,
}

#[derive(Debug, Serialize)]
struct AgentBody {
    name: &'static str,
    version: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthResponse {
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub client_token: Option<String>,
    #[serde(default)]
    pub selected_profile: Option<Profile>,
    #[serde(default)]
    pub available_profiles: Vec<Profile>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawResponse {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    client_token: Option<String>,
    #[serde(default)]
    selected_profile: Option<Profile>,
    #[serde(default)]
    available_profiles: Vec<Profile>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_message: Option<String>,
}

impl From<RawResponse> for AuthResponse {
    fn from(raw: RawResponse) -> Self {
        Self {
            access_token: raw.access_token,
            client_token: raw.client_token,
            selected_profile: raw.selected_profile,
            available_profiles: raw.available_profiles,
            error: raw.error,
            error_message: raw.error_message,
        }
    }
}

/// Error type for the Yggdrasil client.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct Error {
    pub message: String,
    /// True if this error comes from the auth server itself (HTTP level error reported
    /// by the server), false for network or protocol errors.
    pub server_side: bool,
}

impl Error {
    pub fn server(message: String) -> Self {
        Self { message, server_side: true }
    }
    pub fn local(message: String) -> Self {
        Self { message, server_side: false }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// A Yggdrasil auth server client for the given API root.
pub struct Client {
    pub api_root: String,
    pub client_token: String,
}

impl Client {

    pub fn new(api_root: impl Into<String>, client_token: impl Into<String>) -> Self {
        Self {
            api_root: api_root.into().trim_end_matches('/').to_string(),
            client_token: client_token.into(),
        }
    }

    /// Authenticate with the given username (email) and password, returns the auth
    /// response, which should contain a selected profile.
    pub async fn authenticate(&self, username: &str, password: &str) -> Result<AuthResponse> {
        let body = AuthenticateBody {
            agent: AgentBody { name: "Minecraft", version: 1 },
            username,
            password,
            client_token: &self.client_token,
            request_user: true,
        };
        let url = format!("{}/authserver/authenticate", self.api_root);
        self.request(&url, Some(&body)).await
    }

    /// Check if the given access token is valid, returns true when valid.
    pub async fn validate(&self, access_token: &str) -> Result<bool> {
        let url = format!("{}/authserver/validate", self.api_root);
        let body = serde_json::json!({
            "accessToken": access_token,
            "clientToken": self.client_token,
        });
        let client = http::client().map_err(|e| Error::local(e.to_string()))?;
        let res = client.post(&url)
            .json(&body)
            .send().await
            .map_err(|e| Error::local(format!("无法连接认证服务器: {e}")))?;
        Ok(res.status().as_u16() == 204)
    }

    /// Refresh the given access token, returns the auth response with a new token.
    pub async fn refresh(&self, access_token: &str) -> Result<AuthResponse> {
        let url = format!("{}/authserver/refresh", self.api_root);
        let body = serde_json::json!({
            "accessToken": access_token,
            "clientToken": self.client_token,
            "requestUser": true,
        });
        self.request(&url, Some(&body)).await
    }

    async fn request(&self, url: &str, body: Option<&impl Serialize>) -> Result<AuthResponse> {

        let client = http::client().map_err(|e| Error::local(e.to_string()))?;

        let mut req = client.post(url)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(body) = body {
            req = req.json(body);
        } else {
            req = req.json(&serde_json::json!({}));
        }

        let res = req.send().await
            .map_err(|e| Error::local(format!("无法连接认证服务器: {e}")))?;

        // Some endpoints (validate) return 204 without content, but this function is
        // only used for endpoints that always return JSON (even on error).
        let raw: RawResponse = res.json().await
            .map_err(|e| Error::local(format!("认证服务器返回了无效的响应: {e}")))?;

        let ret = AuthResponse::from(raw);
        if let Some(error) = &ret.error {
            return Err(Error::server(
                ret.error_message.clone().unwrap_or_else(|| error.clone()),
            ));
        }

        Ok(ret)

    }

}
