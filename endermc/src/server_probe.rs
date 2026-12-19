//! Minecraft Java server probe — Server List Ping + login handshake.
//!
//! Tells the player, before launching, whether a server is online-mode
//! (premium account required) or offline-mode (offline accounts allowed),
//! its version / player count, and whether secure chat is enforced.
//! This is a read-only probe: no credentials are sent, no session is created.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

/// Result of probing one server, safe to serialize into the JS bridge.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ServerProbeResult {
    pub address: String,
    pub host: String,
    pub port: u16,
    pub version_name: String,
    pub protocol: i32,
    pub players_online: u32,
    pub players_max: u32,
    pub motd: String,
    pub secure_chat: bool,
    /// "online" / "offline" / "unknown"
    pub auth_mode: String,
    pub verdict: String,
    pub hint: String,
}

fn write_varint(buf: &mut Vec<u8>, mut val: i64) {
    loop {
        let mut b = (val as u8) & 0x7f;
        val >>= 7;
        if val != 0 { b |= 0x80; }
        buf.push(b);
        if val == 0 { break; }
    }
}

fn read_varint_buf(buf: &[u8], pos: &mut usize) -> Result<i32, String> {
    let mut val = 0i32;
    for i in 0..5 {
        if *pos >= buf.len() { return Err("数据不足".into()); }
        let b = buf[*pos];
        *pos += 1;
        val |= ((b & 0x7f) as i32) << (7 * i);
        if b & 0x80 == 0 { return Ok(val); }
    }
    Err("VarInt 无效".into())
}

fn write_string(buf: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    write_varint(buf, bytes.len() as i64);
    buf.extend_from_slice(bytes);
}

fn read_string_buf(buf: &[u8], pos: &mut usize) -> Result<String, String> {
    let len = read_varint_buf(buf, pos)?;
    if len < 0 || *pos + len as usize > buf.len() { return Err("字符串越界".into()); }
    let s = String::from_utf8_lossy(&buf[*pos..*pos + len as usize]).to_string();
    *pos += len as usize;
    Ok(s)
}

fn send_frame(stream: &mut TcpStream, body: &[u8]) -> Result<(), String> {
    let mut frame = Vec::new();
    write_varint(&mut frame, body.len() as i64);
    frame.extend_from_slice(body);
    stream.write_all(&frame).map_err(|e| format!("发送失败: {e}"))
}

fn recv_packet(stream: &mut TcpStream) -> Result<(i32, Vec<u8>), String> {
    // Read the frame length as a VarInt, one byte at a time.
    let mut len = 0i32;
    for i in 0..5 {
        let mut b = [0u8; 1];
        stream.read_exact(&mut b).map_err(|_| "连接中断".to_string())?;
        len |= ((b[0] & 0x7f) as i32) << (7 * i);
        if b[0] & 0x80 == 0 { break; }
    }
    if len <= 0 || len > 2_097_152 { return Err("包长度异常".into()); }
    let mut body = vec![0u8; len as usize];
    stream.read_exact(&mut body).map_err(|_| "读取数据包失败".to_string())?;
    let mut pos = 0usize;
    let id = read_varint_buf(&body, &mut pos)?;
    Ok((id, body[pos..].to_vec()))
}

fn strip_colors(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        // Both section-sign (§) and ampersand (&) color codes are common.
        if (chars[i] == '\u{00a7}' || chars[i] == '&') && i + 1 < chars.len()
            && "0123456789abcdefkKmMnNoOrRlLxX".contains(chars[i + 1]) {
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Flatten a chat component (string or {text, extra}) into plain text.
fn extract_text(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Object(o) => {
            let mut out = String::new();
            if let Some(t) = o.get("text").and_then(|x| x.as_str()) { out.push_str(t); }
            if let Some(arr) = o.get("extra").and_then(|x| x.as_array()) {
                for item in arr { out.push_str(&extract_text(item)); }
            }
            out
        }
        _ => String::new(),
    }
}

fn split_address(address: &str) -> (String, u16) {
    let a = address.trim();
    if let Some((h, p)) = a.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() { return (h.to_string(), port); }
    }
    (a.to_string(), 25565)
}

fn open_stream(addr: &SocketAddr) -> Result<TcpStream, String> {
    let s = TcpStream::connect_timeout(addr, Duration::from_secs(6))
        .map_err(|e| format!("连接超时或拒绝: {e}"))?;
    s.set_read_timeout(Some(Duration::from_secs(6))).ok();
    s.set_write_timeout(Some(Duration::from_secs(6))).ok();
    Ok(s)
}

/// Status ping: version, player count, MOTD, secure-chat flag.
fn status_ping(addr: &SocketAddr, host: &str, port: u16, proto: i32)
    -> Result<serde_json::Value, String>
{
    let mut stream = open_stream(addr)?;
    // Handshake (id 0), next state = 1 (status).
    let mut hs = Vec::new();
    write_varint(&mut hs, 0);
    write_varint(&mut hs, proto as i64);
    write_string(&mut hs, host);
    hs.extend_from_slice(&port.to_be_bytes());
    write_varint(&mut hs, 1);
    send_frame(&mut stream, &hs)?;
    // Status request (id 0, empty payload).
    send_frame(&mut stream, &[0])?;
    // Status response (id 0) -> JSON string.
    let (id, payload) = recv_packet(&mut stream)?;
    if id != 0 { return Err("状态响应包 ID 异常".into()); }
    let mut pos = 0usize;
    let json_str = read_string_buf(&payload, &mut pos)?;
    serde_json::from_str(&json_str).map_err(|e| format!("状态解析失败: {e}"))
}

/// Login handshake: Encryption Request (id 1) means online-mode=true;
/// Login Success (id 2) means offline-mode. No credentials are sent.
fn probe_auth_mode(addr: &SocketAddr, host: &str, port: u16, proto: i32) -> String {
    let mut stream = match open_stream(addr) {
        Ok(s) => s,
        Err(_) => return "unknown".into(),
    };
    // Handshake, next state = 2 (login).
    let mut hs = Vec::new();
    write_varint(&mut hs, 0);
    write_varint(&mut hs, proto as i64);
    write_string(&mut hs, host);
    hs.extend_from_slice(&port.to_be_bytes());
    write_varint(&mut hs, 2);
    if send_frame(&mut stream, &hs).is_err() { return "unknown".into(); }

    // Login Start (id 0): name + UUID. A throwaway identity, never used to join.
    let mut ls = Vec::new();
    write_varint(&mut ls, 0);
    write_string(&mut ls, "EnderMCProbe");
    ls.extend_from_slice(&[0u8; 16]);
    if send_frame(&mut stream, &ls).is_err() { return "unknown".into(); }

    // Some proxies send plugin requests first; scan a few packets.
    for _ in 0..4 {
        match recv_packet(&mut stream) {
            Ok((1, _)) => return "online".into(),
            Ok((2, _)) => return "offline".into(),
            Ok((0, _)) => return "unknown".into(), // disconnect (whitelist, etc.)
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    "unknown".into()
}

/// Probe a server. `address` may be `host` or `host:port`.
pub fn probe(address: &str) -> Result<ServerProbeResult, String> {
    let (host, port) = split_address(address);
    if host.is_empty() { return Err("请输入服务器地址".into()); }

    let resolved: Vec<SocketAddr> = format!("{host}:{port}")
        .to_socket_addrs()
        .map_err(|e| format!("无法解析 {host}: {e}"))?
        .collect();
    let addr = *resolved.first().ok_or_else(|| "无法解析服务器地址".to_string())?;

    // Use a broadly accepted protocol version for the handshake; the actual
    // version is read from the status response below.
    let probe_proto = 765i32;
    let status = status_ping(&addr, &host, port, probe_proto)?;

    let version_name = status.get("version")
        .and_then(|v| v.get("name")).and_then(|s| s.as_str())
        .unwrap_or("未知").to_string();
    let protocol = status.get("version")
        .and_then(|v| v.get("protocol")).and_then(|n| n.as_i64())
        .unwrap_or(0) as i32;
    let players_online = status.get("players")
        .and_then(|p| p.get("online")).and_then(|n| n.as_u64())
        .unwrap_or(0) as u32;
    let players_max = status.get("players")
        .and_then(|p| p.get("max")).and_then(|n| n.as_u64())
        .unwrap_or(0) as u32;
    let motd = status.get("description")
        .map(extract_text).map(|s| strip_colors(&s))
        .unwrap_or_default();
    let secure_chat = status.get("enforcesSecureChat").and_then(|b| b.as_bool())
        .or_else(|| status.get("preventsChatReports").and_then(|b| b.as_bool()))
        .unwrap_or(false);

    // Use the server's real protocol for the login probe when available.
    let login_proto = if protocol > 0 { protocol } else { probe_proto };
    let auth_mode = probe_auth_mode(&addr, &host, port, login_proto);

    // A MOTD that says the server is down, or a zero player cap, usually means
    // the server is offline / unpaid — nobody can join regardless of account.
    let motd_lower = motd.to_lowercase();
    let looks_down = players_max == 0
        || ["server down", "server offline", "not paying", "closed", "停机", "关服"]
            .iter().any(|k| motd_lower.contains(k));

    let (verdict, mut hint): (String, String) = if looks_down {
        (
            "服务器当前未开机 / 已停机 · 任何账号都进不去".to_string(),
            format!("服务器 MOTD 显示「{}」。这通常意味着服主未续费或服务器已关闭，与账号类型、证书无关。请稍后再试或联系服主。",
                if motd.is_empty() { "无响应" } else { &motd }),
        )
    } else {
        match auth_mode.as_str() {
            "offline" => (
                "离线服 (online-mode=false) · 离线账号可以直接进".to_string(),
                "进不去通常是版本不匹配，或服主开了登录插件 / enforce-secure-profile。".to_string(),
            ),
            "online" => (
                "正版验证服 (online-mode=true) · 离线账号进不去".to_string(),
                "请在「账号」页用微软正版登录后再进。伪造官方证书不可行也不合法。".to_string(),
            ),
            _ => (
                "验证模式未能确定（可能开了白名单或使用了代理）".to_string(),
                "请确认游戏版本与服务端一致；下方安全聊天提示也要看。".to_string(),
            ),
        }
    };
    if secure_chat {
        hint.push_str(" 该服强制安全聊天签名(enforce-secure-profile)，纯离线客户端可能被踢，需外置登录或正版账号。");
    }
    if protocol > 0 && protocol != 765 {
        hint.push_str(&format!(" 服务器版本 {}（协议 {}），启动时请选择兼容版本。", version_name, protocol));
    }

    Ok(ServerProbeResult {
        address: address.trim().to_string(),
        host, port, version_name, protocol, players_online, players_max,
        motd, secure_chat, auth_mode, verdict, hint,
    })
}
