//! MCP daemon configuration file (mcp.json), read once per command.

use std::path::{Path, PathBuf};

use serde_json::Value;
use unifi_frontend_core::truthy;

use crate::McpError;

pub const DEFAULT_CONFIG: &str = "/usr/local/etc/unifi-frontend/mcp.json";
pub const DEFAULT_PIDFILE: &str = "/var/run/unifi_frontend_mcp.pid";
pub const DEFAULT_LOG: &str = "/var/log/unifi_frontend_mcp.log";

pub fn load_config(path: &Path) -> Result<Value, McpError> {
    let display = path.display().to_string();
    let raw = std::fs::read(path)
        .map_err(|error| McpError(format!("cannot read {}: {}", display, error)))?;
    let config: Value = serde_json::from_slice(&raw)
        .map_err(|error| McpError(format!("{} is not valid JSON: {}", display, error)))?;
    if !config.is_object() {
        return Err(McpError(format!("{} must contain a JSON object", display)));
    }
    // The token lives here; the template engine writes with the system
    // umask, so tighten the mode on every run.
    set_permissions(path, 0o600);
    Ok(config)
}

/// Best-effort chmod; on failure the file keeps its mode.
fn set_permissions(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

pub struct McpConfig {
    pub listen: String,
    pub port: u16,
    pub token: String,
    pub read_only: bool,
    pub allow_cidrs: Vec<String>,
    pub controller_config: PathBuf,
    pub enabled: bool,
}

impl McpConfig {
    pub fn from_value(config: &Value) -> Result<Self, McpError> {
        let get = |key: &str| config.get(key);
        let listen = get("listen")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("127.0.0.1")
            .to_string();
        // An explicit 0 binds an ephemeral port (used by the tests); only a
        // missing key falls back to the default.
        let port = match get("port") {
            None | Some(Value::Null) => 8201u16,
            Some(Value::String(s)) if s.is_empty() => 8201u16,
            Some(Value::Number(n)) => n
                .as_u64()
                .filter(|p| *p <= u16::MAX as u64)
                .map(|p| p as u16)
                .ok_or_else(|| McpError(format!("port must be a number, got {}", n)))?,
            Some(Value::String(s)) => s
                .trim()
                .parse::<u16>()
                .map_err(|_| McpError(format!("port must be a number, got {:?}", s)))?,
            Some(other) => {
                return Err(McpError(format!("port must be a number, got {}", other)))
            }
        };
        let token = get("token").and_then(Value::as_str).unwrap_or_default().trim().to_string();
        let read_only = truthy(get("read_only"));
        let allow_cidrs = get("allow_cidrs")
            .and_then(Value::as_array)
            .map(|entries| {
                entries.iter()
                    .filter_map(|entry| entry.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let controller_config = get("controller_config")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(unifi_frontend_core::DEFAULT_CONFIG));
        let enabled = truthy(get("enabled"));
        Ok(McpConfig {
            listen,
            port,
            token,
            read_only,
            allow_cidrs,
            controller_config,
            enabled,
        })
    }
}
