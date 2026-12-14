//! Optional MCP (Model Context Protocol) server for the os-unifi-frontend
//! plugin, ported from `unifi_frontend_mcp.py`. Lets MCP clients drive the
//! same UniFi resource registry the OPNsense GUI uses, through the shared
//! `unifi-frontend-core` client (there is deliberately no second
//! implementation of the controller API).
//!
//! Two transports are served:
//!   * Streamable HTTP at `/mcp`: one endpoint, POST JSON-RPC, sessions via
//!     the `Mcp-Session-Id` header.
//!   * The deprecated 2024-11-05 HTTP+SSE transport: `GET /sse` hands out a
//!     `/message?sessionId=...` POST endpoint in an `endpoint` event, and
//!     responses come back over the SSE stream.
//!
//! Every MCP request must present `Authorization: Bearer <token>`; requests
//! without a valid token are refused before the body is parsed. The listener
//! defaults to 127.0.0.1 and the whole daemon defaults to off, so enabling
//! it is always an explicit act in the plugin settings. `read_only` refuses
//! every mutating tool.

pub mod cidr;
pub mod config;
pub mod lifecycle;
pub mod rpc;
pub mod server;
pub mod tools;

pub use config::{load_config, McpConfig};
pub use lifecycle::McpError;
pub use rpc::{rpc_error, McpServer};
pub use rpc::Session;

/// Protocol revisions this server can speak. `initialize` answers with the
/// client's version when it is one of these, otherwise with the newest.
pub const PROTOCOL_VERSIONS: [&str; 4] =
    ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
pub const LATEST_PROTOCOL: &str = "2025-11-25";
pub const SERVER_NAME: &str = "opnsense-unifi";
pub const SERVER_VERSION: &str = "1.0";

pub const MAX_BODY: usize = 1024 * 1024;
pub const HEALTH_PATH: &str = "/__unifi_frontend_mcp/health";
pub const STREAMABLE_PATH: &str = "/mcp";
pub const SSE_PATH: &str = "/sse";
pub const MESSAGE_PATH: &str = "/message";

pub fn session_ttl() -> f64 {
    std::env::var("UNIFI_FRONTEND_MCP_SESSION_TTL").ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3600.0)
}

pub fn session_sweep() -> f64 {
    std::env::var("UNIFI_FRONTEND_MCP_SESSION_SWEEP").ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60.0)
}

pub const SSE_PING: f64 = 15.0;

pub const SERVER_INSTRUCTIONS: &str = "\
Tools drive the UniFi controller behind an OPNsense firewall through the \
os-unifi-frontend plugin. Call unifi_registry first: it lists every resource type \
with its columns and editable fields, which is what the other tools \
expect in `resource`. Read-only resources reject add/set/delete. \
unifi_list pages results; use unifi_get with the `_id` from a row.";

/// secrets.token_urlsafe(24): 24 random bytes, base64url, no padding.
pub fn token_urlsafe_24() -> String {
    use std::io::Read;
    let mut bytes = [0u8; 24];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .expect("cannot read /dev/urandom");
    base64url(&bytes)
}

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64url(data: &[u8]) -> String {
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64URL[(triple >> 18) as usize & 0x3f] as char);
        out.push(B64URL[(triple >> 12) as usize & 0x3f] as char);
        if chunk.len() > 1 {
            out.push(B64URL[(triple >> 6) as usize & 0x3f] as char);
        }
        if chunk.len() > 2 {
            out.push(B64URL[triple as usize & 0x3f] as char);
        }
    }
    out
}

/// hmac.compare_digest equivalent: constant-time equality for equal-length
/// ASCII secrets.
pub fn token_matches(provided: &str, expected: &str) -> bool {
    if provided.is_empty() || expected.is_empty() {
        return false;
    }
    let (a, b) = (provided.as_bytes(), expected.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Browsers send Origin; desktop MCP clients do not. Reject mismatches.
pub fn origin_ok(origin_header: Option<&str>, host_header: Option<&str>) -> bool {
    let Some(origin) = origin_header.filter(|o| !o.is_empty()) else {
        return true;
    };
    let Some(host) = host_header.filter(|h| !h.is_empty()) else {
        return false;
    };
    origin_netloc(origin).as_deref() == Some(host)
}

/// urlsplit(...).netloc: scheme://[userinfo@]host[:port][/path...]
fn origin_netloc(origin: &str) -> Option<String> {
    let rest = origin.split_once("://")?.1;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_unique_and_urlsafe() {
        let a = token_urlsafe_24();
        let b = token_urlsafe_24();
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }

    #[test]
    fn token_comparison() {
        assert!(token_matches("abc", "abc"));
        assert!(!token_matches("abc", "abd"));
        assert!(!token_matches("abc", "abcd"));
        assert!(!token_matches("", "abc"));
        assert!(!token_matches("abc", ""));
    }

    #[test]
    fn origin_rules() {
        assert!(origin_ok(None, Some("h:1")));
        assert!(origin_ok(Some("https://h:1"), Some("h:1")));
        assert!(!origin_ok(Some("https://evil:1"), Some("h:1")));
        assert!(!origin_ok(Some("https://h:1"), None));
    }
}
