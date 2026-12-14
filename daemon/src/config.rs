//! proxy.json: the configd template renders it; both the Python helper
//! history and the plugin settings feed the same keys.

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct ProxyConfig {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default = "default_listen")]
    pub listen: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub upstream: String,
    #[serde(default)]
    pub verify_upstream: bool,
    #[serde(default)]
    pub cert: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub allow_plain: bool,
    #[serde(default)]
    pub allow_cidrs: Vec<String>,
}

fn default_enabled() -> bool {
    true
}

fn default_listen() -> String {
    "0.0.0.0".to_string()
}

fn default_port() -> u16 {
    8200
}

impl ProxyConfig {
    pub fn load(path: &str) -> Result<ProxyConfig, String> {
        let raw = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read {}: {}", path, error))?;
        serde_json::from_str(&raw)
            .map_err(|error| format!("{} is not valid JSON: {}", path, error))
    }
}
