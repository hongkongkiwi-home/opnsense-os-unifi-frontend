//! Shared MCP server state: sessions, the tool table, and the JSON-RPC
//! dispatcher. Port of the Python McpServer/McpSession classes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::config::McpConfig;
use crate::tools::{registry_with_mode, ToolTable, ToolError};
use crate::{origin_ok, session_ttl, LATEST_PROTOCOL, PROTOCOL_VERSIONS, SERVER_INSTRUCTIONS,
            SERVER_NAME, SERVER_VERSION, token_urlsafe_24};

/// JSON-RPC error response object.
pub fn rpc_error(code: i32, message: String, msg_id: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": msg_id,
        "error": {"code": code, "message": message},
    })
}

fn rpc_result(result: Value, msg_id: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": msg_id,
        "result": result,
    })
}

/// Items queued for a legacy SSE stream. The close sentinel pops the
/// handler out of its wait so it can return.
#[derive(Debug)]
pub enum QueueItem {
    Response(Value),
    Ping,
    Close,
}

pub struct Session {
    pub id: String,
    pub legacy: bool,
    pub protocol: String,
    pub created: Instant,
    inner: Mutex<SessionInner>,
    signal: Condvar,
}

struct SessionInner {
    last_seen: Instant,
    queue: Vec<QueueItem>,
}

impl Session {
    pub fn new(legacy: bool) -> Arc<Session> {
        Arc::new(Session {
            id: token_urlsafe_24(),
            legacy,
            protocol: LATEST_PROTOCOL.to_string(),
            created: Instant::now(),
            inner: Mutex::new(SessionInner { last_seen: Instant::now(), queue: Vec::new() }),
            signal: Condvar::new(),
        })
    }

    pub fn touch(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.last_seen = Instant::now();
    }

    pub fn last_seen(&self) -> Instant {
        self.inner.lock().unwrap().last_seen
    }

    pub fn push(&self, item: QueueItem) {
        let mut inner = self.inner.lock().unwrap();
        inner.queue.push(item);
        self.signal.notify_all();
    }

    /// Pop one item, waiting up to `timeout`; an empty wait yields a ping
    /// and keeps the sweeper from expiring an idle stream.
    pub fn take(&self, timeout: Duration) -> QueueItem {
        let mut inner = self.inner.lock().unwrap();
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(item) = inner.queue.pop() {
                return item;
            }
            let now = Instant::now();
            if now >= deadline {
                inner.last_seen = Instant::now();
                return QueueItem::Ping;
            }
            let (guard, _) = self.signal.wait_timeout(inner, deadline - now).unwrap();
            inner = guard;
        }
    }
}

pub struct McpServer {
    pub config: McpConfig,
    pub tools: ToolTable,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    pub stopping: AtomicBool,
}

impl McpServer {
    pub fn new(config: McpConfig) -> Arc<McpServer> {
        Arc::new(McpServer {
            config,
            tools: ToolTable::new(),
            sessions: Mutex::new(HashMap::new()),
            stopping: AtomicBool::new(false),
        })
    }

    // -- session store -------------------------------------------------------

    pub fn session_create(self: &Arc<Self>, legacy: bool) -> Arc<Session> {
        let session = Session::new(legacy);
        self.sessions.lock().unwrap().insert(session.id.clone(), session.clone());
        session
    }

    pub fn session_get(&self, session_id: &str) -> Option<Arc<Session>> {
        let session = self.sessions.lock().unwrap().get(session_id).cloned();
        if let Some(session) = &session {
            session.touch();
        }
        session
    }

    pub fn session_drop(&self, session_id: &str) -> bool {
        let session = self.sessions.lock().unwrap().remove(session_id);
        if let Some(session) = session {
            session.push(QueueItem::Close);
            true
        } else {
            false
        }
    }

    pub fn start_sweeper(self: &Arc<Self>) -> std::thread::JoinHandle<()> {
        let server = self.clone();
        std::thread::spawn(move || {
            let sweep = crate::session_sweep();
            loop {
                std::thread::sleep(Duration::from_secs_f64(sweep));
                if server.stopping.load(Ordering::SeqCst) {
                    return;
                }
                let cutoff = Instant::now() - Duration::from_secs_f64(session_ttl());
                let stale: Vec<String> = server.sessions.lock().unwrap()
                    .iter()
                    .filter(|(_, session)| session.last_seen() < cutoff)
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in stale {
                    server.session_drop(&id);
                }
            }
        })
    }

    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let sessions: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().cloned().collect();
        self.sessions.lock().unwrap().clear();
        for session in sessions {
            session.push(QueueItem::Close);
        }
    }

    /// Wake every SSE stream and end it: used on SIGTERM before exit.
    pub fn close_streams(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let sessions: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().cloned().collect();
        for session in sessions {
            session.push(QueueItem::Close);
        }
    }

    // -- JSON-RPC ------------------------------------------------------------

    /// Process one JSON-RPC message; returns a response value or None.
    pub fn handle_message(&self, session: &Session, message: &Value) -> Option<Value> {
        let Some(map) = message.as_object() else {
            return Some(rpc_error(-32600, "request must be a JSON-RPC object".into(), Value::Null));
        };
        let Some(method) = map.get("method").and_then(Value::as_str) else {
            return Some(rpc_error(-32600, "missing JSON-RPC method".into(), Value::Null));
        };
        let msg_id = map.get("id").cloned().unwrap_or(Value::Null);
        session.touch();
        // Spec: a message without a valid id is a notification and must
        // never be answered, whatever its method claims to be.
        let id_valid = !msg_id.is_null() && !msg_id.is_boolean()
            && (msg_id.is_string() || msg_id.is_number());
        if !id_valid {
            return None;
        }
        if method == "notifications/initialized" || method == "initialized" {
            return None;
        }
        if method.starts_with("notifications/") {
            return None;
        }
        let params = map.get("params").cloned().unwrap_or(Value::Null);
        let Some(params) = params.as_object().map(|p| p.clone()) else {
            if params.is_null() {
                return self.dispatch(session, method, &Map::new(), msg_id);
            }
            return Some(rpc_error(-32602, "params must be an object".into(), msg_id));
        };
        self.dispatch(session, method, &params, msg_id)
    }

    fn dispatch(
        &self,
        session: &Session,
        method: &str,
        params: &Map<String, Value>,
        msg_id: Value,
    ) -> Option<Value> {
        if method == "ping" {
            return Some(rpc_result(json!({}), msg_id));
        }
        if method == "initialize" {
            return Some(self.initialize(params, session, msg_id));
        }
        if method == "tools/list" {
            return Some(rpc_result(json!({"tools": self.tools.descriptors}), msg_id));
        }
        if method == "tools/call" {
            let result = self.tools.call(
                self,
                params.get("arguments"),
                params.get("name"),
            );
            // A tools/call that produced a JSON-RPC error object (unknown
            // tool, invalid params) needs the message id attached; in-band
            // results pass through unchanged.
            let result = if result.get("error").is_some() && result.get("jsonrpc").is_some() {
                let mut result = result;
                result["id"] = msg_id;
                result
            } else {
                rpc_result(result, msg_id)
            };
            return Some(result);
        }
        // Unknown methods are protocol errors; internal failures still
        // answer with -32603 (the tool handlers return values, so this
        // arm only catches dispatcher-level surprises).
        Some(rpc_error(-32601, format!("method not found: {}", method), msg_id))
    }

    /// Dispatch one POST body; returns a response value, a list of
    /// responses, or None when every message was a notification.
    pub fn handle_payload(&self, session: &Session, payload: &Value) -> Option<Value> {
        if let Some(messages) = payload.as_array() {
            let responses: Vec<Value> = messages.iter()
                .filter_map(|message| self.handle_message(session, message))
                .collect();
            if responses.is_empty() {
                return None;
            }
            return Some(Value::Array(responses));
        }
        self.handle_message(session, payload)
    }

    fn initialize(&self, params: &Map<String, Value>, session: &Session, msg_id: Value) -> Value {
        let version = params.get("protocolVersion").and_then(Value::as_str);
        let negotiated = match version {
            Some(version) if PROTOCOL_VERSIONS.contains(&version) => version.to_string(),
            _ => LATEST_PROTOCOL.to_string(),
        };
        // Session.protocol is effectively read-only after negotiation here;
        // the negotiated version rides on the response.
        let _ = &session.protocol;
        rpc_result(json!({
            "protocolVersion": negotiated,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
            "instructions": SERVER_INSTRUCTIONS,
        }), msg_id)
    }

    /// Guards shared by the HTTP layer: source CIDRs, Origin/Host and the
    /// bearer token. Returns the HTTP status the request may proceed with;
    /// anything else means the caller must send the paired JSON error.
    pub fn guard_failure(&self, peer: &str, origin: Option<&str>, host: Option<&str>, authorization: Option<&str>) -> Option<(u16, Value, Vec<(&'static str, String)>)> {
        if !crate::cidr::client_allowed(peer, &self.config.allow_cidrs) {
            return Some((403, json!({"error": "source address not allowed"}), Vec::new()));
        }
        if !origin_ok(origin, host) {
            return Some((403, json!({"error": "Origin does not match Host"}), Vec::new()));
        }
        if self.config.token.is_empty() {
            return Some((503, json!({"error": "no bearer token is configured; set it in the plugin settings"}), Vec::new()));
        }
        let authorized = authorization
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, value)| value.trim())
            .map(|value| crate::token_matches(value, &self.config.token))
            .unwrap_or(false);
        if !authorized {
            return Some((401, json!({"error": "unauthorized"}), vec![("WWW-Authenticate", "Bearer".to_string())]));
        }
        None
    }
}

/// Registry helper re-exported for the HTTP tests.
#[allow(dead_code)]
pub fn registry_call_result() -> Value {
    registry_with_mode()
}

/// Fold a ToolError from the dispatcher level (unused there today, kept for
/// parity with the Python except arms).
#[allow(dead_code)]
pub fn tool_error_message(error: &ToolError) -> Option<String> {
    match error {
        ToolError::Refused(text) | ToolError::Rpc(_, text) => Some(text.clone()),
        ToolError::Unifi(error) => Some(error.message.clone()),
    }
}
