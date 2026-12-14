//! Port of `unifi_api.py`: the UniFi Network client used by the OPNsense
//! os-unifi-frontend plugin. One implementation, shared by the `api` CLI
//! binary and the `mcp` server binary.

pub mod client;
pub mod files;
pub mod guard;
pub mod httpc;
pub mod local;
pub mod registry;

pub use client::UnifiClient;
pub use files::read_json_file;
pub use guard::LoginGuard;
pub use registry::{known_names, registry_json, resource, Resource, RESOURCES};
pub use client::{CLIENT_COMMANDS, DEVICE_COMMANDS};

use serde_json::Value;
use sha2::{Digest, Sha256};

pub const DEFAULT_CONFIG: &str = "/usr/local/etc/unifi-frontend/config.json";
pub const DEFAULT_STATE_DIR: &str = "/var/db/unifi-frontend";
pub const SESSION_TTL: f64 = 900.0;
pub const MAX_BODY: usize = 32 * 1024 * 1024;
pub const USER_AGENT: &str = "opnsense-os-unifi-frontend/1.0";

/// Controller roots that `raw` may address, stripped before the path is
/// joined onto the resolved API root.
pub const RAW_PREFIXES: [&str; 5] = [
    "proxy/network/v2/api/",
    "proxy/network/api/",
    "proxy/network/integration/",
    "api/",
    "integration/",
];

pub const AUTH_PATHS: [&str; 4] = ["login", "logout", "auth/login", "auth/logout"];

pub const DEFAULT_LOGIN_MAX_ATTEMPTS: i64 = 3;

/// Transport failures and controller error responses.
#[derive(Debug, Clone)]
pub struct UnifiError {
    pub message: String,
    pub status: Option<u16>,
}

impl UnifiError {
    pub fn new(message: impl Into<String>) -> Self {
        UnifiError { message: message.into(), status: None }
    }
    pub fn with_status(message: impl Into<String>, status: u16) -> Self {
        UnifiError { message: message.into(), status: Some(status) }
    }
}

impl std::fmt::Display for UnifiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UnifiError {}

/// Identify a credential set without storing the secret itself.
pub fn credential_fingerprint(base_url: &str, username: &str, password: &str) -> String {
    let mut digest = Sha256::new();
    for piece in [base_url, username, password] {
        digest.update(piece.as_bytes());
        digest.update([0u8]);
    }
    format!("{:x}", digest.finalize())
}

pub fn sha256_hex16(data: &str) -> String {
    let digest = Sha256::digest(data.as_bytes());
    hex(&digest)[..16].to_string()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Epoch seconds with sub-second precision, like Python `time.time()`.
pub fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// True only for the falsy JSON shapes Python's `bool()` rejects (None,
/// false, 0, empty string); strings like "0" stay truthy, matching the
/// Python helper exactly.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// The `enabled` gate: `str(value).lower()` must not name a false token.
pub fn enabled_flag(value: Option<&Value>) -> bool {
    let token = match value {
        None => "true".to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::String(s)) => s.to_lowercase(),
        Some(other) => other.to_string(),
    };
    !matches!(token.as_str(), "0" | "false" | "no" | "none" | "")
}

/// `^[A-Fa-f0-9]{2}(:[A-Fa-f0-9]{2}){5}$`
pub fn is_mac(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 17 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let ok = if index % 3 == 2 {
            *byte == b':'
        } else {
            byte.is_ascii_digit() || matches!(byte, b'a'..=b'f' | b'A'..=b'F')
        };
        if !ok {
            return false;
        }
    }
    true
}

/// urllib.parse.quote(identifier, safe=''): unreserved bytes pass, the rest
/// becomes uppercase %XX.
pub fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{:02X}", byte)),
        }
    }
    out
}

/// urllib.parse.unquote with replacement decoding for invalid UTF-8.
pub fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hi = (bytes[index + 1] as char).to_digit(16);
            let lo = (bytes[index + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedUrl {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub query: Option<String>,
}

/// Minimal urlparse for absolute http(s) URLs.
pub fn parse_url(url: &str) -> Option<ParsedUrl> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let netloc_raw = &rest[..end];
    let remainder = &rest[end..];
    // Drop userinfo.
    let netloc = match netloc_raw.rfind('@') {
        Some(at) => &netloc_raw[at + 1..],
        None => netloc_raw,
    };
    let (host, port) = if let Some(rest6) = netloc.strip_prefix('[') {
        let close = rest6.find(']')?;
        let host = &rest6[..close];
        let port = rest6[close + 1..].strip_prefix(':').and_then(|p| p.parse().ok());
        (host.to_string(), port)
    } else {
        match netloc.rsplit_once(':') {
            Some((host, port)) => (host.to_string(), port.parse().ok()),
            None => (netloc.to_string(), None),
        }
    };
    if host.is_empty() {
        return None;
    }
    let default_port = if scheme == "https" { 443 } else { 80 };
    let (path, query) = match remainder.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (remainder, None),
    };
    let path = match path.split_once('#') {
        Some((path, _)) => path,
        None => path,
    };
    Some(ParsedUrl {
        scheme,
        host: host.to_ascii_lowercase(),
        port: port.unwrap_or(default_port),
        path: if path.is_empty() { "/".to_string() } else { path.to_string() },
        query: query.map(|q| q.to_string()),
    })
}

/// Strip trailing slashes, require absolute http(s) with a hostname.
pub fn normalize_origin(url: &str) -> Result<String, UnifiError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(UnifiError::new("controller URL is not configured"));
    }
    let url = trimmed.trim_end_matches('/');
    match parse_url(url) {
        Some(parsed) if !parsed.host.is_empty() => Ok(url.to_string()),
        _ => Err(UnifiError::new("controller URL must be an absolute http(s) URL")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_is_stable_and_secret_free() {
        let a = credential_fingerprint("https://c", "admin", "pw");
        let b = credential_fingerprint("https://c", "admin", "pw");
        let c = credential_fingerprint("https://c", "admin", "pw2");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 64);
    }

    #[test]
    fn mac_shapes() {
        assert!(is_mac("aa:bb:cc:dd:ee:01"));
        assert!(is_mac("AA:BB:CC:DD:EE:01"));
        assert!(!is_mac("d1"));
        assert!(!is_mac("aa:bb:cc:dd:ee"));
        assert!(!is_mac("aa-bb-cc-dd-ee-01"));
    }

    #[test]
    fn url_parse() {
        let parsed = parse_url("https://Controller.lan:8443/proxy/network/api").unwrap();
        assert_eq!(parsed.host, "controller.lan");
        assert_eq!(parsed.port, 8443);
        assert_eq!(parsed.path, "/proxy/network/api");
        let bare = parse_url("http://10.0.0.1").unwrap();
        assert_eq!(bare.port, 80);
        assert_eq!(bare.path, "/");
    }

    #[test]
    fn normalize_origin_rules() {
        assert!(normalize_origin("").is_err());
        assert!(normalize_origin("ftp://x").is_err());
        assert_eq!(normalize_origin("https://c.lan/").unwrap(), "https://c.lan");
    }

    #[test]
    fn percent_roundtrip() {
        assert_eq!(percent_encode("a:b/c"), "a%3Ab%2Fc");
        assert_eq!(percent_decode("a%3Ab%2Fc"), "a:b/c");
        assert_eq!(percent_decode("a%2zb"), "a%2zb");
    }

    #[test]
    fn enabled_gate_matches_python_truth_table() {
        assert!(enabled_flag(Some(&Value::Bool(true))));
        assert!(!enabled_flag(Some(&Value::Bool(false))));
        assert!(!enabled_flag(Some(&Value::String("0".into()))));
        assert!(!enabled_flag(Some(&Value::String("false".into()))));
        // Python bool('0') is truthy but the enabled flag uses the token list.
        assert!(truthy(Some(&Value::String("0".into()))));
        assert!(!truthy(Some(&Value::String("".into()))));
    }
}
