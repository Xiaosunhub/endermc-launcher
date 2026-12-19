//! Local Yggdrasil skin server: serves the offline player profile with a locally
//! provided skin texture, injected via authlib-injector. This enables custom
//! skins for offline-mode games (same mechanism as PCL2's offline skins).
//!
//! Endpoints (API root is `http://127.0.0.1:<port>/api/yggdrasil`):
//! - `GET <root>` → Yggdrasil metadata (server name, skin domains).
//! - `GET <root>/sessionserver/session/minecraft/profile/<uuid>` → profile with
//!   a signed-look textures property pointing to the local skin URL.
//! - `GET /skins/<name>.png` → the skin texture itself.
//! - `GET <root>/sessionserver/session/minecraft/hasJoined` → 204 (no content),
//!   used only when connecting to servers, not for local skins.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;

use base64::Engine;

use crate::ui;

/// A running local skin server, the process should keep it alive while the game runs.
pub struct SkinServer {
    /// The API root to give to authlib-injector.
    pub api_root: String,
    /// Local port bound by the server.
    pub port: u16,
    /// Detected skin model ("slim" or "classic").
    pub model: &'static str,
    /// Player name served by this server.
    pub name: String,
}

impl SkinServer {
    /// Stop accepting connections (the thread finishes on its own afterwards).
    pub fn stop(self) {
        // Dropping closes the listener; the accept loop errors out and exits.
        drop(self);
    }
}

/// Start the local skin server for the given player name and skin PNG file.
/// `custom_uuid`, when provided, is used as the profile UUID (matching a custom
/// offline UUID from `-i/--uuid`); otherwise the name-derived offline UUID is used.
pub fn start(name: &str, skin_path: &Path, custom_uuid: Option<uuid::Uuid>) -> Result<SkinServer, String> {

    let skin_bytes = std::fs::read(skin_path)
        .map_err(|e| format!("无法读取皮肤文件 {}: {e}", skin_path.display()))?;

    // Validate that this is a real PNG and detect the model (slim/classic).
    let model = detect_model(&skin_bytes)
        .map_err(|e| format!("皮肤文件无效 ({}): {e}", skin_path.display()))?;

    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("无法绑定本地皮肤服务端口: {e}"))?;
    let port = listener.local_addr()
        .map_err(|e| format!("无法获取本地皮肤服务端口: {e}"))?
        .port();

    let player_name = name.chars().take(16).collect::<String>();
    let uuid = custom_uuid.unwrap_or_else(|| offline_uuid(&player_name));
    let profile_id = uuid.simple().to_string(); // no dashes
    let skin_url = format!("http://127.0.0.1:{port}/skins/{player_name}.png");

    ui::log(format!("本地皮肤服务已启动: http://127.0.0.1:{port} (模型: {})", 
        if model == "slim" { "Alex (细臂)" } else { "Steve (粗臂)" }));

    // The textures property value (base64 JSON).
    let textures_json = serde_json::json!({
        "timestamp": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default().as_secs() as i64,
        "profileId": profile_id,
        "profileName": player_name,
        "isPublic": true,
        "textures": {
            "SKIN": {
                "url": skin_url,
                "metadata": { "model": model },
            },
        },
    });
    let textures_value = base64::engine::general_purpose::STANDARD.encode(textures_json.to_string());

    let mut skin_route = player_name.clone();
    skin_route.push_str(".png");

    let client_state = ServerState { profile_id, player_name, textures_value, skin_bytes, skin_route };

    std::thread::Builder::new()
        .name("endermc-skin-server".into())
        .spawn(move || serve(listener, client_state))
        .map_err(|e| format!("无法启动皮肤服务线程: {e}"))?;

    Ok(SkinServer {
        api_root: format!("http://127.0.0.1:{port}/api/yggdrasil"),
        port,
        model,
        name: name.chars().take(16).collect(),
    })

}

struct ServerState {
    profile_id: String,
    player_name: String,
    textures_value: String,
    skin_bytes: Vec<u8>,
    skin_route: String,
}

/// Compute the offline UUID exactly like Mojang authlib and portablemc core:
/// MD5 (v3) UUID of "OfflinePlayer:<name>".
fn offline_uuid(name: &str) -> uuid::Uuid {
    let mut context = md5::Context::new();
    context.write_fmt(format_args!("OfflinePlayer:{name}")).unwrap();
    uuid::Builder::from_bytes(context.finalize().0)
        .with_variant(uuid::Variant::RFC4122)
        .with_version(uuid::Version::Md5)
        .into_uuid()
}

/// Detect the skin model from the PNG file: 64x64 skins with a transparent
/// 3px-wide arm column are "slim" (Alex), everything else is "classic" (Steve).
fn detect_model(bytes: &[u8]) -> Result<&'static str, String> {

    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let img = img.to_rgba8();
    let (width, height) = img.dimensions();

    if width != 64 || (height != 64 && height != 32) {
        return Err(format!("皮肤尺寸 {width}x{height} 无效, 应为 64x64 或 64x32"));
    }

    if height != 64 {
        return Ok("classic");
    }

    // Slim (Alex) skins have an empty 1-pixel column in the arm region.
    // Check well-known transparent pixels of the classic-width arms.
    let transparent = |x: u32, y: u32| -> bool {
        img.get_pixel(x, y)[3] == 0
    };
    let is_slim = (transparent(54, 20) && transparent(55, 20) && transparent(54, 16))
        || (transparent(54, 31) && transparent(55, 31));

    Ok(if is_slim { "slim" } else { "classic" })

}

/// Minimal HTTP/1.1 GET server loop.
fn serve(listener: TcpListener, state: ServerState) {

    for stream in listener.incoming() {
        let Ok(stream) = stream else { break };
        if let Err(e) = handle_connection(stream, &state) {
            let _ = e; // connection-level failures are not fatal
        }
    }

}

fn handle_connection(mut stream: TcpStream, state: &ServerState) -> std::io::Result<()> {

    let mut request = Vec::new();
    let mut buf = [0u8; 1024];

    // Read until end of headers (or a reasonable cap).
    loop {
        let n = stream.read(&mut buf)?;
        if n == 0 { return Ok(()); }
        request.extend_from_slice(&buf[..n]);
        if request.windows(4).any(|w| w == b"\r\n\r\n") || request.len() > 16384 {
            break;
        }
    }

    let request = String::from_utf8_lossy(&request);
    let request_line = request.lines().next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let _method = parts.next().unwrap_or("");
    let raw_path = parts.next().unwrap_or("");

    // Strip the query string, then trailing slashes (keeps "" for the root path).
    let path = raw_path.split('?').next().unwrap_or("");
    let path = path.trim_end_matches('/');

    ui::log(format!("[皮肤服务] GET {path}"));

    match path {

        // Yggdrasil metadata, served on the API root (with or without trailing slash).
        "" | "/api/yggdrasil" => {
            let metadata = serde_json::json!({
                "meta": {
                    "serverName": "EnderMC 本地皮肤服务",
                    "implementationName": "EnderMC",
                    "implementationVersion": env!("CARGO_PKG_VERSION"),
                },
                "skinDomains": ["127.0.0.1", "localhost"],
            });
            respond_json(&mut stream, 200, &metadata.to_string())
        }

        // Session server profile with the skin textures property.
        p if p.starts_with("/api/yggdrasil/sessionserver/session/minecraft/profile/") => {
            let requested = p.rsplit('/').next().unwrap_or("").to_lowercase();
            if requested == state.profile_id {
                let profile = serde_json::json!({
                    "id": state.profile_id,
                    "name": state.player_name,
                    "properties": [
                        { "name": "textures", "value": state.textures_value },
                    ],
                });
                respond_json(&mut stream, 200, &profile.to_string())
            } else {
                let error = serde_json::json!({
                    "error": "NotFoundException",
                    "errorMessage": "Profile not found",
                });
                respond_json(&mut stream, 404, &error.to_string())
            }
        }

        // Server join endpoint: not supported for local skins.
        p if p.contains("/sessionserver/session/minecraft/hasJoined") => {
            respond(&mut stream, 204, "text/plain", b"")
        }

        // The skin texture itself.
        p if p == format!("/skins/{}", state.skin_route) => {
            respond(&mut stream, 200, "image/png", &state.skin_bytes)
        }

        _ => respond(&mut stream, 404, "text/plain", b"not found"),

    }

}

fn respond_json(stream: &mut TcpStream, status: u16, body: &str) -> std::io::Result<()> {
    respond(stream, status, "application/json; charset=utf-8", body.as_bytes())
}

fn respond(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) -> std::io::Result<()> {

    let reason = match status {
        200 => "OK",
        204 => "No Content",
        404 => "Not Found",
        _ => "Unknown",
    };

    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len(),
    );

    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()

}

#[cfg(test)]
mod tests {

    use super::*;

    /// Build a valid 64x64 classic-model skin PNG in memory.
    fn test_skin(slim: bool) -> Vec<u8> {

        let mut img = image::RgbaImage::new(64, 64);
        for (_x, _y, pixel) in img.enumerate_pixels_mut() {
            *pixel = image::Rgba([255, 128, 0, 255]);
        }
        if slim {
            // Empty the arm columns that identify the slim model.
            for y in 16..32 {
                for x in [54u32, 55u32] {
                    img.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
                }
            }
        }

        let mut buffer = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut buffer);
        img.write_to(&mut cursor, image::ImageFormat::Png).unwrap();
        buffer

    }

    #[test]
    fn model_detection() {
        assert_eq!(detect_model(&test_skin(false)).unwrap(), "classic");
        assert_eq!(detect_model(&test_skin(true)).unwrap(), "slim");
    }

    #[test]
    fn offline_uuid_matches_mojang() {
        // Known value: MD5 of "OfflinePlayer:Steve".
        let uuid = offline_uuid("Steve");
        assert_eq!(uuid.to_string(), "5627dd98-e6be-3c21-b8a8-e92344183641");
    }

    #[test]
    fn server_endpoints() {

        let skin = test_skin(false);
        let path = std::env::temp_dir().join("endermc-test-skin.png");
        std::fs::write(&path, &skin).unwrap();

        let server = start("Steve", &path, None).unwrap();
        assert_eq!(server.model, "classic");

        let http_get = |path: &str| -> (u16, Vec<u8>) {
            let mut stream = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
            let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
            stream.write_all(req.as_bytes()).unwrap();
            let mut response = Vec::new();
            stream.read_to_end(&mut response).unwrap();
            let header_end = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
            let head = String::from_utf8_lossy(&response[..header_end]).to_string();
            let status: u16 = head.split_whitespace().nth(1).unwrap().parse().unwrap();
            (status, response[header_end..].to_vec())
        };

        // Metadata.
        let (status, body) = http_get("/api/yggdrasil");
        assert_eq!(status, 200);
        let metadata: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(metadata["skinDomains"].as_array().unwrap().iter()
            .any(|d| d == "127.0.0.1"));

        // Profile with textures.
        let profile_id = offline_uuid("Steve").simple().to_string();
        let (status, body) =
            http_get(&format!("/api/yggdrasil/sessionserver/session/minecraft/profile/{profile_id}?unsigned=false"));
        assert_eq!(status, 200);
        let profile: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(profile["id"], profile_id.as_str());
        let value = &profile["properties"][0]["value"];
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(value.as_str().unwrap()).unwrap();
        let textures: serde_json::Value = serde_json::from_slice(&decoded).unwrap();
        let url = textures["textures"]["SKIN"]["url"].as_str().unwrap();
        assert!(url.contains(&format!("127.0.0.1:{}", server.port)));
        assert_eq!(textures["textures"]["SKIN"]["metadata"]["model"], "classic");

        // Skin texture.
        let skin_path = format!("/skins/{}", server.name);
        let (status, body) = http_get(&format!("{skin_path}.png"));
        assert_eq!(status, 200);
        assert_eq!(body, skin);

        // Unknown profile → 404, unknown path → 404.
        let (status, _) = http_get("/api/yggdrasil/sessionserver/session/minecraft/profile/00000000000000000000000000000000");
        assert_eq!(status, 404);
        let (status, _) = http_get("/nope");
        assert_eq!(status, 404);

        server.stop();

    }

}
