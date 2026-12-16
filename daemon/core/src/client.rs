//! Port of the Python `UnifiClient`: session/api-key authentication with a
//! persistent session cache, the resource CRUD surface, device/client
//! commands and the `raw` escape hatch. Behavior, paths and error strings
//! match `unifi_api.py` exactly — the PHP layer and the tests depend on
//! them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::files::{read_json_file, write_private};
use crate::guard::LoginGuard;
use crate::httpc::{Request, Response};
use crate::registry::{self, Resource};
use crate::{
    credential_fingerprint, enabled_flag, is_mac, now, percent_decode, percent_encode, truthy,
    AUTH_PATHS, DEFAULT_LOGIN_MAX_ATTEMPTS, RAW_PREFIXES,
    SESSION_TTL, UnifiError,
};

pub const LOGIN_BAN_TOKENS: [&str; 6] =
    ["too many", "temporar", "locked", "banned", "try again", "ulogind"];

fn login_ban(message: &str) -> bool {
    let lower = message.to_lowercase();
    LOGIN_BAN_TOKENS.iter().any(|token| lower.contains(token))
}

pub const LED_COMMANDS: [(&str, &str); 3] =
    [("led-on", "on"), ("led-off", "off"), ("led-default", "default")];

pub const DEVICE_COMMANDS: [&str; 13] = [
    "restart",
    "locate-on",
    "locate-off",
    "upgrade",
    "adopt",
    "force-adopt",
    "speedtest",
    "speak",
    "forget",
    "force-provision",
    "led-on",
    "led-off",
    "led-default",
];

pub const CLIENT_COMMANDS: [&str; 6] = [
    "block-sta",
    "unblock-sta",
    "kick-sta",
    "forget-sta",
    "authorize-guest",
    "unauthorize-guest",
];

pub const MANAGERS: [&str; 6] =
    ["stamgr", "devmgr", "evtmgr", "hotspot", "sitemgr", "backup"];

pub struct UnifiClient {
    pub base_url: String,
    pub site: String,
    pub enabled: bool,
    pub api_key: String,
    pub username: String,
    pub password: String,
    pub controller_type: String,
    pub verify_tls: bool,
    pub login_max_attempts: i64,
    pub force_login: bool,
    pub timeout: Duration,
    pub state_dir: PathBuf,
    pub mode: Option<String>,
    pub api_root: Option<String>,
    pub cookies: BTreeMap<String, String>,
    state: Option<Value>,
}

impl UnifiClient {
    /// Build a client from the rendered plugin configuration object.
    pub fn from_config(config: &Value, state_dir: &Path, timeout: u64) -> Result<Self, UnifiError> {
        let Some(map) = config.as_object() else {
            return Err(UnifiError::new("configuration must be a JSON object"));
        };
        let get = |key: &str| map.get(key);
        let string_or = |key: &str, default: &str| -> String {
            match get(key) {
                Some(Value::String(s)) => {
                    let trimmed = s.trim().to_string();
                    if trimmed.is_empty() { default.to_string() } else { trimmed }
                }
                _ => default.to_string(),
            }
        };
        let base_url = crate::normalize_origin(&string_or("url", ""))?;
        let site = {
            let site = string_or("site", "default");
            if site.is_empty() { "default".to_string() } else { site }
        };
        let enabled = enabled_flag(get("enabled").or(Some(&Value::Bool(true))));
        let api_key = string_or("api_key", "");
        let username = string_or("username", "");
        let password = match get("password") {
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        // Model option keys use underscores, the helper understands both forms.
        let controller_type = string_or("controller_type", "auto").replace('_', "-");
        let verify_tls = truthy(get("verify_tls").or(Some(&Value::Bool(true))));
        let login_max_attempts = match get("login_max_attempts") {
            Some(Value::Number(n)) => n.as_i64().unwrap_or(DEFAULT_LOGIN_MAX_ATTEMPTS),
            Some(Value::String(s)) => s.trim().parse().unwrap_or(DEFAULT_LOGIN_MAX_ATTEMPTS),
            _ => DEFAULT_LOGIN_MAX_ATTEMPTS,
        }
        .clamp(1, 10);
        let force_login = truthy(get("force_login"));
        Ok(UnifiClient {
            base_url,
            site,
            enabled,
            api_key,
            username,
            password,
            controller_type,
            verify_tls,
            login_max_attempts,
            force_login,
            timeout: Duration::from_secs(timeout.max(1)),
            state_dir: state_dir.to_path_buf(),
            mode: None,
            api_root: None,
            cookies: BTreeMap::new(),
            state: None,
        })
    }

    // -- transport ---------------------------------------------------------

    fn send(&self, url: &str, method: &str, headers: &[(String, String)], payload: Option<&Value>) -> Result<Response, UnifiError> {
        let mut request = Request::new(method, url)
            .timeout(self.timeout)
            .verify_tls(self.verify_tls);
        for (name, value) in headers {
            request = request.header(name, value.clone());
        }
        if let Some(payload) = payload {
            request = request.body(payload.to_string().into_bytes());
        }
        let result = request.send();
        result.map_err(|error| match error.status {
            Some(_) => error,
            None => match error.message.contains("TLS") {
                true => UnifiError::new(format!("TLS error talking to {}: {}", self.base_url, error.message)),
                false => match error.message.contains("closed the connection") {
                    true => error,
                    false => UnifiError::new(format!("cannot reach {}: {}", self.base_url, error.message)),
                },
            },
        })
    }

    /// Pull the controller's own error text out of a JSON error response.
    fn error_from(&self, response: &Response, fallback: &str) -> UnifiError {
        let mut message = fallback.to_string();
        if let Ok(data) = response.json() {
            if let Some(map) = data.as_object() {
                let meta_msg = map.get("meta").and_then(|m| m.get("msg")).and_then(Value::as_str);
                if let Some(msg) = meta_msg.filter(|m| !m.is_empty()) {
                    message = msg.to_string();
                } else if let Some(msg) = map.get("message").and_then(Value::as_str).filter(|m| !m.is_empty()) {
                    message = msg.to_string();
                } else if let Some(error) = map.get("error") {
                    message = match error {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                }
            }
        }
        let status = response.status;
        if status == 401 || status == 403 {
            UnifiError::with_status(
                format!("{} (HTTP {}, check the API key and the account permissions)", message, status),
                status,
            )
        } else {
            UnifiError::with_status(format!("{} (HTTP {})", message, status), status)
        }
    }

    // -- session state -----------------------------------------------------

    fn state_path(&self) -> PathBuf {
        self.state_dir.join(format!("session-{}.json", crate::sha256_hex16(&self.base_url)))
    }

    fn state(&mut self) -> &mut Value {
        if self.state.is_none() {
            self.state = Some(json!({}));
        }
        self.state.as_mut().unwrap()
    }

    fn load_state(&mut self) {
        if self.state.is_some() {
            return;
        }
        self.state = Some(json!({}));
        let loaded = match read_json_file(&self.state_path()) {
            Ok(value) => value,
            Err(_) => return,
        };
        if loaded.get("base_url").and_then(Value::as_str) != Some(self.base_url.as_str()) {
            return;
        }
        let created = loaded.get("created").and_then(Value::as_f64).unwrap_or(0.0);
        if now() - created > SESSION_TTL {
            return;
        }
        if let Some(cookies) = loaded.get("cookies").and_then(Value::as_object) {
            self.cookies = cookies.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect();
        }
        self.api_root = loaded.get("api_root").and_then(Value::as_str).map(String::from);
        self.state = Some(loaded);
    }

    fn save_state(&mut self) {
        let empty = Value::Object(Map::new());
        let state = self.state.as_ref().unwrap_or(&empty);
        if state.as_object().map(|m| m.is_empty()).unwrap_or(true) {
            return;
        }
        let mut state = state.clone();
        if let Some(map) = state.as_object_mut() {
            map.insert("base_url".into(), json!(self.base_url));
            map.insert("cookies".into(), json!(self.cookies));
            map.insert("api_root".into(), json!(self.api_root));
            map.insert("created".into(), json!(now()));
        }
        // A read-only /var/db must not break read-only operations.
        let _ = write_private(&self.state_path(), &state.to_string());
    }

    fn forget_state(&mut self) {
        self.state = Some(json!({}));
        self.cookies.clear();
        self.api_root = None;
        let _ = std::fs::remove_file(self.state_path());
    }

    fn cookie_header(&self) -> Option<String> {
        if self.cookies.is_empty() {
            return None;
        }
        Some(self.cookies.iter()
            .map(|(key, value)| format!("{}={}", key, value))
            .collect::<Vec<_>>()
            .join("; "))
    }

    fn absorb_cookies(&mut self, response: &Response) {
        for header in &response.set_cookies {
            let piece = header.split(';').next().unwrap_or("").trim().to_string();
            let Some((key, value)) = piece.split_once('=') else { continue };
            let key = key.trim().to_string();
            let value = value.trim().to_string();
            if key.is_empty() {
                continue;
            }
            if value.is_empty() || value == "deleted" {
                self.cookies.remove(&key);
            } else {
                self.cookies.insert(key, value);
            }
        }
    }

    // -- authentication ----------------------------------------------------

    fn integration_candidates(&self) -> Vec<String> {
        match self.controller_type.as_str() {
            "classic" => vec![format!("{}/api", self.base_url)],
            "unifi-os" => vec![format!("{}/proxy/network/integration/v1", self.base_url)],
            _ => vec![
                format!("{}/proxy/network/integration/v1", self.base_url),
                format!("{}/integration/v1", self.base_url),
                format!("{}/api", self.base_url),
            ],
        }
    }

    fn try_api_key(&mut self) -> Result<Option<String>, UnifiError> {
        if self.api_key.is_empty() {
            return Ok(None);
        }
        let mut rejected: Option<UnifiError> = None;
        for candidate in self.integration_candidates() {
            let root = candidate.trim_end_matches('/').to_string();
            let url = format!("{}/sites?limit=1", root);
            let response = match self.send(
                &url,
                "GET",
                &[("X-API-KEY".into(), self.api_key.clone()), ("Accept".into(), "application/json".into())],
                None,
            ) {
                Ok(response) => response,
                Err(_) => continue,
            };
            if response.status == 200 {
                // A 200 alone is not proof of a working key: proxies and the
                // controller's SPA answer unknown paths with HTML or an empty
                // body. The integration API always returns {"data": [...]}.
                if Self::data_array(&response) {
                    self.mode = Some("api-key".to_string());
                    self.api_root = Some(root.clone());
                    return Ok(Some(root));
                }
                rejected = Some(UnifiError::with_status(
                    "the controller answered the API key probe without \
                     integration data (check the key)",
                    response.status,
                ));
                continue;
            }
            if response.status == 401 || response.status == 403 {
                // The key is wrong for this candidate base. Fall back to a
                // session when credentials exist, otherwise report the key.
                rejected = Some(self.error_from(&response, "API key rejected by the controller"));
                break;
            }
        }
        if let Some(rejected) = rejected {
            if self.username.is_empty() || self.password.is_empty() {
                return Err(rejected);
            }
        }
        Ok(None)
    }

    fn login_guard(&self) -> LoginGuard {
        LoginGuard::new(
            &self.state_dir,
            &self.base_url,
            &credential_fingerprint(&self.base_url, &self.username, &self.password),
            self.login_max_attempts,
        )
    }

    /// The controller's own login error text, if any.
    fn login_message(response: &Response) -> String {
        let Ok(data) = response.json() else { return String::new() };
        let Some(map) = data.as_object() else { return String::new() };
        if let Some(msg) = map.get("meta").and_then(|m| m.get("msg")).and_then(Value::as_str).filter(|m| !m.is_empty()) {
            return msg.to_string();
        }
        map.get("message").and_then(Value::as_str)
            .or_else(|| map.get("error").and_then(Value::as_str))
            .unwrap_or_default()
            .to_string()
    }

    /// A 200 only counts as a login when the controller hands out a session:
    /// a cookie, a CSRF token, or an explicit JSON body. The SPA serves its
    /// HTML page with a 200 for paths it does not know, which must not count.
    fn login_confirmed(response: &Response) -> bool {
        // `set-cookie` lives in `set_cookies`, not `headers`. A login is
        // confirmed by the session artifact it hands out, never by a bare
        // 200: the SPA answers unknown paths with HTML and a 200.
        response.status == 200
            && (!response.set_cookies.is_empty()
                || response.header("x-csrf-token").is_some())
    }

    /// True for a JSON body shaped like a list answer: an object carrying a
    /// `data` array. Used wherever a bare 200 is not trustworthy.
    fn data_array(response: &Response) -> bool {
        response
            .json()
            .ok()
            .and_then(|value| value.get("data").and_then(Value::as_array).map(|_| ()))
            .is_some()
    }

    /// The auth filter's 401 for "this is not a login endpoint", as opposed
    /// to a rejected password (`api.err.Invalid` / `api.err.InvalidLogin`).
    fn login_route_missing(message: &str) -> bool {
        message.to_ascii_lowercase().contains("loginrequired")
    }

    fn try_login(&mut self) -> Result<Option<String>, UnifiError> {
        if self.username.is_empty() || self.password.is_empty() {
            return Ok(None);
        }
        let mut guard = self.login_guard();
        // Raises when this credential set is tripped or cooling down. The
        // point is to make zero controller contact then: UniFi OS bans the
        // account for a while after repeated failures, and retrying through
        // the ban only extends it.
        guard.check(self.force_login)?;
        let mut attempts: Vec<(&str, String)> = Vec::new();
        if self.controller_type == "auto" || self.controller_type == "unifi-os" {
            attempts.push(("/api/auth/login", format!("{}/proxy/network/api", self.base_url)));
        }
        if self.controller_type == "auto" || self.controller_type == "classic" {
            attempts.push(("/api/login", format!("{}/api", self.base_url)));
        }

        let mut last_error: Option<UnifiError> = None;
        for (login_path, api_root) in attempts {
            let body = json!({"username": self.username, "password": self.password});
            let response = match self.send(
                &format!("{}{}", self.base_url, login_path),
                "POST",
                &[],
                Some(&body),
            ) {
                Ok(response) => response,
                // Transport trouble says nothing about the credentials.
                Err(error) => {
                    last_error = Some(error);
                    continue;
                }
            };
            if Self::login_confirmed(&response) {
                guard.record_success();
                self.absorb_cookies(&response);
                if let Some(token) = response.header("x-csrf-token") {
                    self.state()["csrf"] = json!(token);
                }
                self.mode = Some("session".to_string());
                let root = api_root.trim_end_matches('/').to_string();
                self.api_root = Some(root.clone());
                // Guarantee the cache is written even when the controller does
                // not hand out a CSRF token (state would otherwise stay empty).
                self.state()["api_root"] = json!(root);
                self.save_state();
                return Ok(self.api_root.clone());
            }
            if response.status == 200 {
                // A bare 200 is not a login: this controller's SPA answers
                // unknown API paths with its HTML page. Try the next layout.
                last_error = Some(UnifiError::new(
                    "the controller answered the login request without a session",
                ));
                continue;
            }
            let message = Self::login_message(&response);
            if response.status == 429 || login_ban(&message) {
                // The controller itself is refusing logins for this account.
                let cooldown = response.header("retry-after")
                    .and_then(|value| value.trim().parse::<i64>().ok())
                    .map(|seconds| (seconds.clamp(10, 600)) as f64);
                guard.record_ban(cooldown);
                return Err(UnifiError::with_status(
                    format!(
                        "the controller is temporarily refusing logins for this \
                         account (HTTP {}, {}); the plugin pauses login attempts \
                         and tries again later",
                        response.status,
                        if message.is_empty() { "too many attempts".to_string() } else { message },
                    ),
                    429,
                ));
            }
            if response.status == 400 || response.status == 401 || response.status == 403 {
                if Self::login_route_missing(&message) {
                    // The auth filter answers paths that are not login
                    // endpoints with 401 LoginRequired. That says nothing
                    // about the credentials, so try the next layout.
                    last_error = Some(self.error_from(&response, "login failed"));
                    continue;
                }
                // The credentials were rejected. Stop here even in auto mode:
                // the second login path would reject them too, and every
                // attempt counts toward the controller's ban. 404/405 below
                // is the real controller-type detection case.
                guard.record_credentials_failure();
                let error = self.error_from(&response, "login failed");
                // The controller's own text is terse ("api.err.Invalid"),
                // and it is what a cloud/SSO account produces here, so say
                // what a working credential actually is.
                return Err(UnifiError::with_status(
                    format!(
                        "{}; use a local UniFi admin account — cloud/SSO \
                         accounts cannot sign in through the API",
                        error.message
                    ),
                    error.status.unwrap_or(response.status),
                ));
            }
            // Endpoint absent or controller error: try the next candidate.
            last_error = Some(self.error_from(&response, "login failed"));
        }
        match last_error {
            Some(error) => Err(error),
            None => Ok(None),
        }
    }

    /// Resolve an authentication mode and API root, reusing the session.
    pub fn connect(&mut self) -> Result<(), UnifiError> {
        if !self.enabled {
            return Err(UnifiError::new(
                "the UniFi integration is disabled in the plugin settings; \
                 enable it under Services, UniFi Frontend, Settings",
            ));
        }
        if self.api_root.is_some() && self.mode.is_some() {
            return Ok(());
        }
        self.load_state();
        if self.api_root.is_some() {
            self.mode = Some("session".to_string());
            // Probe with the cheapest read to detect a stale session.
            let url = format!("{}/self/sites", self.api_root.clone().unwrap());
            let probe = self.send(&url, "GET", &self.session_headers(), None);
            if let Ok(probe) = probe {
                // A dead session can still answer 200 with the SPA's HTML.
                if probe.status == 200 && Self::data_array(&probe) {
                    return Ok(());
                }
            }
            self.forget_state();
        }
        if self.try_api_key()?.is_some() {
            return Ok(());
        }
        if self.try_login()?.is_some() {
            return Ok(());
        }
        Err(UnifiError::new(
            "no usable authentication: set an API key, or a local account with \
             write access, in the plugin settings",
        ))
    }

    fn session_headers(&self) -> Vec<(String, String)> {
        let mut headers = Vec::new();
        if let Some(cookie) = self.cookie_header() {
            headers.push(("Cookie".to_string(), cookie));
        }
        let csrf = self.state.as_ref()
            .and_then(|state| state.get("csrf"))
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty());
        if let Some(token) = csrf {
            headers.push(("X-CSRF-Token".to_string(), token.to_string()));
        }
        headers
    }

    fn authorized(&mut self, method: &str, url: &str, payload: Option<&Value>) -> Result<Response, UnifiError> {
        self.connect()?;
        let mut headers: Vec<(String, String)> = Vec::new();
        match self.mode.as_deref() {
            Some("api-key") => headers.push(("X-API-KEY".to_string(), self.api_key.clone())),
            _ => headers.extend(self.session_headers()),
        }
        let response = self.send(url, method, &headers, payload)?;
        if self.mode.as_deref() == Some("session") {
            self.absorb_cookies(&response);
            if let Some(token) = response.header("x-csrf-token") {
                let changed = self.state.as_ref()
                    .and_then(|state| state.get("csrf"))
                    .and_then(Value::as_str) != Some(token);
                if changed {
                    self.state()["csrf"] = json!(token);
                    self.save_state();
                }
            }
        }
        Ok(response)
    }

    // -- API surface -------------------------------------------------------

    pub fn api_url(&mut self, path: &str) -> Result<String, UnifiError> {
        self.connect()?;
        let path = path.trim_start_matches('/');
        let api_root = self.api_root.clone().ok_or_else(|| UnifiError::new("no API root resolved"))?;
        if let Some(rest) = path.strip_prefix("v2/") {
            if self.mode.as_deref() == Some("api-key") {
                return Err(UnifiError::new(
                    "this object is only served by the classic API: add a \
                     local account in the plugin settings",
                ));
            }
            // The v2 root mirrors the classic root (…/api -> …/v2/api),
            // covering both /proxy/network/api and a bare /api.
            let v2_root = match api_root.rsplit_once("/api") {
                Some((prefix, _)) => format!("{}/v2/api", prefix),
                None => format!("{}/v2/api", api_root),
            };
            return Ok(format!("{}/{}", v2_root, rest.replace("{site}", &self.site)));
        }
        // Literal substitution: raw() accepts user paths, and a format-style
        // substitution would choke on any other brace pair in them.
        Ok(format!("{}/{}", api_root, path.replace("{site}", &self.site)))
    }

    /// Any non-2xx answer is a failure. A redirect is not success either:
    /// reporting "applied" after a 301 to another scheme or host hides a
    /// wrong controller URL.
    fn check_status(&self, response: &Response, fallback: &str) -> Result<(), UnifiError> {
        if response.status < 300 {
            return Ok(());
        }
        if (300..400).contains(&response.status) {
            let location = response.header("location").unwrap_or("(no Location header)");
            return Err(UnifiError::with_status(
                format!(
                    "the controller redirected the request (HTTP {}) to {}; \
                     use that scheme and host in the controller URL",
                    response.status, location
                ),
                response.status,
            ));
        }
        Err(self.error_from(response, fallback))
    }

    fn once(&mut self, method: &str, path: &str, payload: Option<&Value>) -> Result<Value, UnifiError> {
        let url = self.api_url(path)?;
        let response = self.authorized(method, &url, payload)?;
        self.check_status(&response, "request failed")?;
        response.json()
    }

    pub fn get(&mut self, path: &str) -> Result<Value, UnifiError> {
        self.retry("GET", path, None)
    }

    pub fn call(&mut self, method: &str, path: &str, payload: Option<&Value>) -> Result<Value, UnifiError> {
        self.retry(method, path, payload)
    }

    /// One attempt, then one retry with a fresh session: the cached session
    /// can die between the connect() probe and this call (the controller may
    /// have restarted, or the CSRF token rotated).
    fn retry(&mut self, method: &str, path: &str, payload: Option<&Value>) -> Result<Value, UnifiError> {
        match self.once(method, path, payload) {
            Ok(value) => Ok(value),
            Err(error) => {
                if self.mode.as_deref() != Some("session") {
                    return Err(error);
                }
                if !matches!(error.status, Some(401) | Some(403)) {
                    return Err(error);
                }
                self.forget_state();
                self.once(method, path, payload)
            }
        }
    }

    /// Call an arbitrary API root-relative path. Accepts `s/default/stat/event`
    /// as well as the controller-absolute `api/s/default/stat/event`; URLs and
    /// traversal are rejected.
    pub fn raw(&mut self, method: &str, path: &str, payload: Option<&Value>) -> Result<Value, UnifiError> {
        let path = path.trim();
        if path.is_empty() {
            return Err(UnifiError::new("raw needs a path"));
        }
        if path.chars().any(char::is_control) {
            return Err(UnifiError::new("raw path may not contain control characters"));
        }
        if path.contains("://") || path.starts_with("//") {
            return Err(UnifiError::new("raw takes a controller-relative path, not a URL"));
        }
        let path = path.trim_start_matches('/');
        let mut path = path.to_string();
        for prefix in RAW_PREFIXES {
            if let Some(rest) = path.strip_prefix(prefix) {
                path = rest.to_string();
                break;
            }
        }
        let bare = path.split('?').next().unwrap_or("").trim_end_matches('/').to_string();
        // Check the decoded form: the controller decodes %2e%2e and friends,
        // so the guard has to look at the same string it will serve.
        for segment in bare.split('/') {
            let decoded = percent_decode(segment);
            if decoded == ".." || decoded == "." {
                return Err(UnifiError::new("raw path may not traverse directories"));
            }
        }
        let decoded = percent_decode(&bare);
        if AUTH_PATHS.contains(&bare.as_str()) || AUTH_PATHS.contains(&decoded.as_str()) {
            return Err(UnifiError::new("authentication endpoints are not reachable through raw"));
        }
        let url = self.api_url(&path)?;
        let response = self.authorized(method, &url, payload)?;
        self.check_status(&response, "request failed")?;
        response.json()
    }

    pub fn describe(&mut self) -> Result<Value, UnifiError> {
        self.connect()?;
        let mut info = json!({
            "url": self.base_url,
            "site": self.site,
            "mode": self.mode,
            "api_root": self.api_root,
            "verify_tls": self.verify_tls,
            "controller_type": self.controller_type,
            "has_api_key": !self.api_key.is_empty(),
            "has_account": !self.username.is_empty() && !self.password.is_empty(),
            "login_guard": self.login_guard().status(),
            "sites": [],
        });
        let list_path = if self.mode.as_deref() == Some("api-key") { "sites?limit=50" } else { "self/sites" };
        match self.get(list_path) {
            Ok(mut data) => {
                if !data.is_object() {
                    data = json!({"data": data});
                }
                if let Some(entries) = data.get("data").and_then(Value::as_array) {
                    let names: Vec<Value> = entries.iter()
                        .filter_map(|entry| entry.get("name").cloned())
                        .collect();
                    info["sites"] = Value::Array(names);
                }
            }
            Err(error) => {
                info["site_error"] = json!(error.message);
            }
        }
        Ok(info)
    }

    // -- resources ---------------------------------------------------------

    pub fn resource(&self, name: &str) -> Result<&'static Resource, UnifiError> {
        registry::resource(name)
    }

    /// Endpoint for the active mode. The integration API (api-key mode) only
    /// serves a few of the classic paths, so each resource maps its own
    /// `api_key_path`. Without one, the caller gets an honest error instead
    /// of a request to a URL the controller cannot answer.
    fn resource_path(&mut self, name: &str) -> Result<String, UnifiError> {
        let resource = self.resource(name)?;
        self.connect()?;
        if self.mode.as_deref() == Some("api-key") {
            let Some(mapped) = resource.api_key_path else {
                let covered_names: Vec<String> = registry::RESOURCES.iter()
                    .filter(|(_, r)| r.api_key_path.is_some())
                    .map(|(name, _)| name.to_string())
                    .collect();
                return Err(UnifiError::new(format!(
                    "{} is only served by the classic API: add a local \
                     account in the plugin settings (the integration API \
                     covers {} reads only)",
                    name,
                    covered_names.join(", "),
                )));
            };
            return Ok(mapped.to_string());
        }
        Ok(resource.path.to_string())
    }

    pub fn resource_list(&mut self, name: &str) -> Result<Vec<Value>, UnifiError> {
        let resource = self.resource(name)?.clone();
        let mut path = self.resource_path(name)?;
        if let Some(hours) = resource.timespan_hours {
            let end = now() as i64;
            let start = end - hours * 3600;
            path.push_str(&format!("?start={}&end={}", start, end));
        }
        let data = if resource.list_method == Some("POST") {
            let payload = resource.list_payload.clone().unwrap_or_else(|| json!({}));
            self.call("POST", &path, Some(&payload))?
        } else {
            self.get(&path)?
        };
        let mut data = data;
        if !data.is_object() {
            data = json!({"data": data});
        }
        let entries: Vec<Value> = match data.get("data") {
            Some(Value::Array(entries)) => entries.clone(),
            Some(Value::Object(entry)) => vec![Value::Object(entry.clone())],
            _ => Vec::new(),
        };
        if let Some(key) = resource.settings_key {
            return Ok(entries.into_iter()
                .filter(|entry| entry.get("key").and_then(Value::as_str) == Some(key))
                .collect());
        }
        Ok(entries)
    }

    pub fn resource_get(&mut self, name: &str, identifier: &str) -> Result<Value, UnifiError> {
        let resource = self.resource(name)?.clone();
        let path = self.resource_path(name)?;
        if resource.singleton {
            let mut data = self.get(&path)?;
            if !data.is_object() {
                data = json!({"data": data});
            }
            if let Some(entries) = data.get("data").and_then(Value::as_array) {
                for entry in entries {
                    let id = entry.get("_id").and_then(Value::as_str);
                    let entry_name = entry.get("name").and_then(Value::as_str);
                    if id == Some(identifier) || entry_name == Some(identifier) {
                        return Ok(entry.clone());
                    }
                }
                return Err(UnifiError::with_status(
                    format!("no {} entry with id {}", name, identifier),
                    404,
                ));
            }
            return Ok(data.get("data").cloned().unwrap_or_else(|| json!({})));
        }
        let mut data = self.get(&format!("{}/{}", path, percent_encode(identifier)))?;
        if !data.is_object() {
            data = json!({"data": data});
        }
        match data.get("data") {
            Some(Value::Array(entries)) if !entries.is_empty() => Ok(entries[0].clone()),
            Some(value) => Ok(value.clone()),
            None => Ok(json!({})),
        }
    }

    pub fn resource_add(&mut self, name: &str, payload: &Value) -> Result<Value, UnifiError> {
        let resource = self.resource(name)?;
        if resource.readonly {
            return Err(UnifiError::new(format!("{} is read-only", name)));
        }
        if !payload.is_object() {
            return Err(UnifiError::new("payload must be a JSON object"));
        }
        let path = self.resource_path(name)?;
        self.call("POST", &path, Some(payload))
    }

    pub fn resource_set(&mut self, name: &str, identifier: &str, payload: &Value) -> Result<Value, UnifiError> {
        let resource = self.resource(name)?.clone();
        if resource.readonly {
            return Err(UnifiError::new(format!("{} is read-only", name)));
        }
        if !payload.is_object() {
            return Err(UnifiError::new("payload must be a JSON object"));
        }
        if let Some(key) = resource.settings_key {
            // Settings sections: fetch the section, merge the edited fields
            // over it, PUT the whole object. A partial save must never wipe
            // fields the plugin does not model.
            let section = self.settings_section(key)?;
            let mut body = match &section {
                Value::Object(map) => map.clone(),
                _ => Map::new(),
            };
            if let Some(fields) = payload.as_object() {
                for (key, value) in fields {
                    body.insert(key.clone(), value.clone());
                }
            }
            let section_id = section.get("_id").and_then(Value::as_str).unwrap_or(identifier);
            body.insert("_id".into(), json!(section_id));
            let set_path = resource.set_path.unwrap_or_default();
            return self.call("PUT", &set_path, Some(&Value::Object(body)));
        }
        let mut path = match &resource.set_path {
            Some(set_path) => set_path.to_string(),
            None => format!("{}/{{identifier}}", self.resource_path(name)?),
        };
        if path.contains("{identifier}") {
            path = path.replace("{identifier}", &percent_encode(identifier));
        }
        let mut body = match payload {
            Value::Object(map) => map.clone(),
            _ => Map::new(),
        };
        // Both the singleton setter and the REST setter key on _id.
        body.insert("_id".into(), json!(identifier));
        self.call("PUT", &path, Some(&Value::Object(body)))
    }

    fn settings_section(&mut self, key: &str) -> Result<Value, UnifiError> {
        let data = self.get("s/{site}/get/setting")?;
        let sections = match &data {
            Value::Object(map) => map.get("data").cloned().unwrap_or(Value::Null),
            other => other.clone(),
        };
        if let Some(entries) = sections.as_array() {
            for section in entries {
                if section.get("key").and_then(Value::as_str) == Some(key) {
                    return Ok(section.clone());
                }
            }
        }
        Err(UnifiError::new(format!("no settings section '{}' on the controller", key)))
    }

    pub fn resource_delete(&mut self, name: &str, identifier: &str) -> Result<Value, UnifiError> {
        let resource = self.resource(name)?;
        if resource.readonly {
            return Err(UnifiError::new(format!("{} is read-only", name)));
        }
        if resource.singleton {
            return Err(UnifiError::new(format!("{} is a singleton object and cannot be deleted", name)));
        }
        let path = self.resource_path(name)?;
        self.call("DELETE", &format!("{}/{}", path, percent_encode(identifier)), None)
    }

    fn require_classic(&mut self, what: &str) -> Result<(), UnifiError> {
        self.connect()?;
        if self.mode.as_deref() == Some("api-key") {
            return Err(UnifiError::new(format!(
                "{} need the classic API: add a local account in the plugin settings",
                what
            )));
        }
        Ok(())
    }

    pub fn device_command(&mut self, device_id: &str, action: &str) -> Result<Value, UnifiError> {
        if let Some((_, mode)) = LED_COMMANDS.iter().find(|(name, _)| *name == action) {
            // The status LED override is a field on the device document, so
            // it goes to the REST store like resource_set, keyed on _id.
            self.require_classic("LED control")?;
            let doc_id = self.device_document_id(device_id)?;
            return self.call(
                "PUT",
                &format!("s/{{site}}/rest/device/{}", percent_encode(&doc_id)),
                Some(&json!({"led_override": mode})),
            );
        }
        if !DEVICE_COMMANDS.contains(&action) {
            return Err(UnifiError::new(format!("unknown device action '{}'", action)));
        }
        self.require_classic("device commands")?;
        let mac = self.device_mac(device_id)?;
        self.call("POST", "s/{site}/cmd/devmgr", Some(&json!({"cmd": action, "mac": mac})))
    }

    /// The REST device store keys on the 24-hex _id. MAC-shaped identifiers
    /// resolve through the device list, mirroring `device_mac`.
    fn device_document_id(&mut self, device_id: &str) -> Result<String, UnifiError> {
        if !is_mac(device_id) {
            return Ok(device_id.to_string());
        }
        for device in self.resource_list("devices")? {
            if device.get("mac").and_then(Value::as_str) == Some(device_id) {
                if let Some(id) = device.get("_id").and_then(Value::as_str) {
                    if !id.is_empty() {
                        return Ok(id.to_string());
                    }
                }
                break;
            }
        }
        Err(UnifiError::new(format!("no device found for identifier '{}'", device_id)))
    }

    /// POST cmd/<manager> with {cmd, **payload}. Unlocks alert archiving,
    /// voucher create/revoke/extend, site add/rename and PoE power-cycle
    /// without bespoke configd plumbing per command.
    pub fn manager_command(&mut self, manager: &str, cmd: &str, payload: Option<&Value>) -> Result<Value, UnifiError> {
        if !MANAGERS.contains(&manager) {
            return Err(UnifiError::new(format!("unknown command manager '{}'", manager)));
        }
        self.require_classic("manager commands")?;
        let mut body = match payload {
            Some(Value::Object(map)) => map.clone(),
            _ => Map::new(),
        };
        body.insert("cmd".into(), json!(cmd));
        self.call("POST", &format!("s/{{site}}/cmd/{}", manager), Some(&Value::Object(body)))
    }

    /// Replace the device's port_overrides array. Whole-array replacement is
    /// the controller's own semantics; the caller must send every port it
    /// wants kept. Validated minimally here (port_idx).
    pub fn set_port_overrides(&mut self, device_id: &str, overrides: &Value) -> Result<Value, UnifiError> {
        self.require_classic("port overrides")?;
        let Value::Array(entries) = overrides else {
            return Err(UnifiError::new("port overrides must be a JSON array"));
        };
        for entry in entries {
            if !entry.is_object() || entry.get("port_idx").is_none() {
                return Err(UnifiError::new("every port override needs a port_idx"));
            }
        }
        let mut doc_id: Option<String> = None;
        for device in self.resource_list("devices")? {
            let id = device.get("_id").and_then(Value::as_str);
            let mac = device.get("mac").and_then(Value::as_str);
            if id == Some(device_id) || mac == Some(device_id) {
                doc_id = id.map(String::from);
                break;
            }
        }
        let Some(doc_id) = doc_id else {
            return Err(UnifiError::new(format!("no device found for identifier '{}'", device_id)));
        };
        self.call(
            "PUT",
            &format!("s/{{site}}/rest/device/{}", percent_encode(&doc_id)),
            Some(&json!({"port_overrides": overrides})),
        )
    }

    /// cmd/devmgr keys on the device MAC. Row identifiers from the UI are
    /// usually _id values, so resolve those through the device list;
    /// MAC-shaped identifiers pass through untouched.
    fn device_mac(&mut self, device_id: &str) -> Result<String, UnifiError> {
        if is_mac(device_id) {
            return Ok(device_id.to_string());
        }
        for device in self.resource_list("devices")? {
            if device.get("_id").and_then(Value::as_str) == Some(device_id) {
                if let Some(mac) = device.get("mac").and_then(Value::as_str) {
                    if !mac.is_empty() {
                        return Ok(mac.to_string());
                    }
                }
                break;
            }
        }
        Err(UnifiError::new(format!("no device found for identifier '{}'", device_id)))
    }

    pub fn client_command(&mut self, mac: &str, action: &str, minutes: Option<i64>) -> Result<Value, UnifiError> {
        if !CLIENT_COMMANDS.contains(&action) {
            return Err(UnifiError::new(format!("unknown client action '{}'", action)));
        }
        self.require_classic("client commands")?;
        let mut payload = json!({"cmd": action, "mac": mac});
        if action == "authorize-guest" {
            payload["minutes"] = json!(minutes.unwrap_or(480));
        }
        self.call("POST", "s/{site}/cmd/stamgr", Some(&payload))
    }

    pub fn health(&mut self) -> Result<Value, UnifiError> {
        self.require_classic("site health")?;
        let data = self.get("s/{site}/stat/health")?;
        Ok(data.get("data").cloned().unwrap_or_else(|| json!([])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client_with_url(url: &str) -> UnifiClient {
        let config = json!({"url": url, "site": "default"});
        UnifiClient::from_config(&config, Path::new("/tmp"), 20).unwrap()
    }

    #[test]
    fn config_defaults_match_python() {
        let client = client_with_url("https://c.lan");
        assert_eq!(client.site, "default");
        assert!(client.enabled);
        assert!(client.verify_tls);
        assert_eq!(client.controller_type, "auto");
        assert_eq!(client.login_max_attempts, 3);
        assert!(!client.force_login);
    }

    #[test]
    fn controller_type_underscores_become_dashes() {
        let config = json!({"url": "https://c", "controller_type": "unifi_os"});
        let client = UnifiClient::from_config(&config, Path::new("/tmp"), 20).unwrap();
        assert_eq!(client.controller_type, "unifi-os");
    }

    #[test]
    fn candidates_follow_controller_type() {
        let client = client_with_url("https://c");
        assert_eq!(client.integration_candidates(),
                   vec!["https://c/proxy/network/integration/v1", "https://c/integration/v1", "https://c/api"]);
        let classic = UnifiClient::from_config(
            &json!({"url": "https://c", "controller_type": "classic"}),
            Path::new("/tmp"), 20).unwrap();
        assert_eq!(classic.integration_candidates(), vec!["https://c/api"]);
    }

    #[test]
    fn non_object_config_is_rejected() {
        let error = UnifiClient::from_config(&json!([1]), Path::new("/tmp"), 20)
            .err()
            .expect("non-object config must be rejected");
        assert_eq!(error.message, "configuration must be a JSON object");
    }
}
