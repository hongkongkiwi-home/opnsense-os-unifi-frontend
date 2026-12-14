//! The MCP tool table: descriptors for tools/list plus the dispatcher
//! behind tools/call. The generic tools mirror the CLI commands one to one;
//! the registry carries every column and field an agent needs to build
//! payloads. Each call creates a short-lived client so threads never share
//! connection state.

use serde_json::{json, Map, Value};
use unifi_frontend_core::{
    registry_json, UnifiClient, UnifiError, CLIENT_COMMANDS, DEFAULT_STATE_DIR, DEVICE_COMMANDS,
};

pub const READ_ONLY_TOOLS: [&str; 5] =
    ["unifi_registry", "unifi_describe", "unifi_health", "unifi_list", "unifi_get"];
pub const DESTRUCTIVE_TOOLS: [&str; 1] = ["unifi_delete"];

pub const SITE_RE_TOKEN: &str = "^[A-Za-z0-9_-]{1,64}$";

pub fn site_name_valid(site: &str) -> bool {
    !site.is_empty()
        && site.len() <= 64
        && site.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub enum ToolError {
    /// JSON-RPC protocol error (invalid params and friends).
    Rpc(i32, String),
    /// The tool exists but the call is refused (read-only mode and friends):
    /// reported in-band as an isError result.
    Refused(String),
    /// Controller errors are also in-band via the dispatcher.
    Unifi(UnifiError),
}

impl From<UnifiError> for ToolError {
    fn from(error: UnifiError) -> Self {
        ToolError::Unifi(error)
    }
}

fn schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
    })
}

fn resource_arg() -> Value {
    json!({"type": "string", "description": "Resource name from unifi_registry"})
}
fn site_arg() -> Value {
    json!({"type": "string", "description": "Optional site short name; defaults to the plugin setting"})
}
fn identifier_arg() -> Value {
    json!({"type": "string", "description": "Object `_id` or name, as returned by unifi_list/unifi_get"})
}
fn payload_arg() -> Value {
    json!({"type": "object", "description": "Fields to write; check unifi_registry for the editable field names"})
}

/// Serialisable registry with `api_key_ready` per entry.
pub fn registry_with_mode() -> Value {
    let mut registry = registry_json();
    if let Some(map) = registry.as_object_mut() {
        let paths: Vec<Option<&str>> = map.iter()
            .map(|(name, _)| unifi_frontend_core::RESOURCES
                .get(name.as_str())
                .and_then(|resource| resource.api_key_path))
            .collect();
        for ((_, entry), ready) in map.iter_mut().zip(paths) {
            if let Some(object) = entry.as_object_mut() {
                object.insert("api_key_ready".into(), json!(ready.is_some()));
            }
        }
    }
    registry
}

type Handler = Box<dyn Fn(&crate::McpServer, &Map<String, Value>) -> Result<Value, ToolError> + Send + Sync>;

pub struct ToolTable {
    pub descriptors: Vec<Value>,
    handlers: Vec<(&'static str, Handler)>,
}

/// One new client per call: config read errors become in-band tool errors,
/// exactly like the Python ToolRefused path.
fn new_client(server: &crate::McpServer, arguments: &Map<String, Value>) -> Result<UnifiClient, ToolError> {
    let mut site: Option<String> = None;
    if let Some(site_value) = arguments.get("site") {
        let candidate = match site_value {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        if !site_name_valid(&candidate) {
            return Err(ToolError::Rpc(-32602, format!("site must match {}", SITE_RE_TOKEN)));
        }
        site = Some(candidate);
    }
    let mut config = unifi_frontend_core::read_json_file(&server.config.controller_config)
        .map_err(|error| ToolError::Refused(error.message))?;
    if let Some(site) = &site {
        config["site"] = json!(site);
    }
    let timeout = config.get("timeout").and_then(Value::as_u64).unwrap_or(20);
    UnifiClient::from_config(&config, std::path::Path::new(DEFAULT_STATE_DIR), timeout)
        .map_err(ToolError::Unifi)
}

fn resource_of(name: &str) -> Result<unifi_frontend_core::Resource, ToolError> {
    unifi_frontend_core::resource(name)
        .map(|resource| resource.clone())
        .map_err(|_| {
            ToolError::Rpc(
                -32602,
                format!("unknown resource '{}' (known: {})", name, unifi_frontend_core::known_names()),
            )
        })
}

fn check_read_only(
    server: &crate::McpServer,
    name: Option<&str>,
    resource: Option<&unifi_frontend_core::Resource>,
) -> Result<(), ToolError> {
    if server.config.read_only {
        return Err(ToolError::Refused(
            "the MCP server runs in read-only mode; clear read_only in the plugin settings to allow writes".into(),
        ));
    }
    if let (Some(name), Some(resource)) = (name, resource) {
        if resource.readonly {
            return Err(ToolError::Refused(format!("resource {} is read-only", name)));
        }
    }
    Ok(())
}

fn require_string(args: &Map<String, Value>, key: &str) -> Result<String, ToolError> {
    args.get(key).and_then(Value::as_str).map(String::from).ok_or_else(|| {
        ToolError::Rpc(-32602, format!("missing required argument '{}'", key))
    })
}

impl ToolTable {
    pub fn new() -> Self {
        let device_actions: Vec<&str> = DEVICE_COMMANDS.to_vec();
        let client_actions: Vec<&str> = CLIENT_COMMANDS.to_vec();
        let descriptors = {
            let mut tools = vec![
                json!({
                    "name": "unifi_registry",
                    "description": "List the UniFi resource types this plugin exposes, with display columns and editable fields. api_key_ready marks the resources readable with an API key alone.",
                    "inputSchema": schema(json!({}), &[]),
                }),
                json!({
                    "name": "unifi_describe",
                    "description": "Show the controller connection: URL, auth mode, sites.",
                    "inputSchema": schema(json!({}), &[]),
                }),
                json!({
                    "name": "unifi_health",
                    "description": "Read UniFi site health (WAN, WLAN, LAN subsystems).",
                    "inputSchema": schema(json!({}), &[]),
                }),
                json!({
                    "name": "unifi_list",
                    "description": "List objects of one resource type. Returns the rows the OPNsense GUI shows, capped by `limit`.",
                    "inputSchema": schema(json!({
                        "resource": resource_arg(),
                        "site": site_arg(),
                        "limit": {"type": "integer", "minimum": 1, "maximum": 1000,
                                  "description": "Maximum rows to return (default 100)"},
                    }), &["resource"]),
                }),
                json!({
                    "name": "unifi_get",
                    "description": "Fetch one object by `_id` or name.",
                    "inputSchema": schema(json!({
                        "resource": resource_arg(),
                        "identifier": identifier_arg(),
                        "site": site_arg(),
                    }), &["resource", "identifier"]),
                }),
                json!({
                    "name": "unifi_add",
                    "description": "Create an object, for example a WLAN or firewall rule.",
                    "inputSchema": schema(json!({
                        "resource": resource_arg(),
                        "payload": payload_arg(),
                        "site": site_arg(),
                    }), &["resource", "payload"]),
                }),
                json!({
                    "name": "unifi_set",
                    "description": "Update fields on an existing object.",
                    "inputSchema": schema(json!({
                        "resource": resource_arg(),
                        "identifier": identifier_arg(),
                        "payload": payload_arg(),
                        "site": site_arg(),
                    }), &["resource", "identifier", "payload"]),
                }),
                json!({
                    "name": "unifi_delete",
                    "description": "Delete an object by `_id` or name.",
                    "inputSchema": schema(json!({
                        "resource": resource_arg(),
                        "identifier": identifier_arg(),
                        "site": site_arg(),
                    }), &["resource", "identifier"]),
                }),
                json!({
                    "name": "unifi_device_command",
                    "description": "Run a device action: restart, locate, upgrade, adopt, force-adopt, speedtest, speak or forget.",
                    "inputSchema": schema(json!({
                        "identifier": {"type": "string", "description": "Device MAC address"},
                        "action": {"type": "string", "enum": device_actions},
                        "site": site_arg(),
                    }), &["identifier", "action"]),
                }),
                json!({
                    "name": "unifi_client_command",
                    "description": "Run a client action: block-sta, unblock-sta, kick-sta, forget-sta or authorize-guest.",
                    "inputSchema": schema(json!({
                        "identifier": {"type": "string", "description": "Client MAC address"},
                        "action": {"type": "string", "enum": client_actions},
                        "minutes": {"type": "integer",
                                    "description": "Guest minutes for authorize-guest (default 480)"},
                        "site": site_arg(),
                    }), &["identifier", "action"]),
                }),
                json!({
                    "name": "unifi_raw",
                    "description": "Call any controller API path, for example `s/default/stat/event`. Paths are API-root relative; authentication endpoints are blocked.",
                    "inputSchema": schema(json!({
                        "method": {"type": "string", "enum": ["GET", "POST", "PUT", "DELETE"],
                                   "description": "HTTP method, default GET"},
                        "path": {"type": "string"},
                        "payload": {"type": "object"},
                    }), &["path"]),
                }),
            ];
            for tool in tools.iter_mut() {
                let name = tool["name"].as_str().unwrap_or_default().to_string();
                let mut annotations = Map::new();
                if READ_ONLY_TOOLS.contains(&name.as_str()) {
                    annotations.insert("readOnlyHint".into(), json!(true));
                }
                if DESTRUCTIVE_TOOLS.contains(&name.as_str()) {
                    annotations.insert("destructiveHint".into(), json!(true));
                }
                if !annotations.is_empty() {
                    tool["annotations"] = Value::Object(annotations);
                }
            }
            tools
        };

        let handlers: Vec<(&'static str, Handler)> = vec![
            ("unifi_registry", Box::new(|_server, _args| {
                Ok(registry_with_mode())
            })),
            ("unifi_describe", Box::new(|server, args| {
                new_client(server, args)?.describe().map_err(ToolError::Unifi)
            })),
            ("unifi_health", Box::new(|server, args| {
                new_client(server, args)?.health().map_err(ToolError::Unifi)
            })),
            ("unifi_list", Box::new(|server, args| {
                let name = require_string(args, "resource")?;
                let _ = resource_of(&name)?;
                let mut client = new_client(server, args)?;
                let rows = client.resource_list(&name).map_err(ToolError::Unifi)?;
                let total = rows.len();
                let limit = match args.get("limit") {
                    Some(Value::Number(n)) => n.as_i64().unwrap_or(100),
                    _ => 100,
                }
                .clamp(1, 1000) as usize;
                Ok(json!({
                    "resource": name,
                    "count": total.min(limit),
                    "total": total,
                    "truncated": total > limit,
                    "items": rows.into_iter().take(limit).collect::<Vec<_>>(),
                }))
            })),
            ("unifi_get", Box::new(|server, args| {
                let name = require_string(args, "resource")?;
                let identifier = require_string(args, "identifier")?;
                // An unknown resource surfaces as an in-band controller
                // error here, exactly like the Python handler.
                new_client(server, args)?
                    .resource_get(&name, &identifier)
                    .map_err(ToolError::Unifi)
            })),
            ("unifi_add", Box::new(|server, args| {
                let name = require_string(args, "resource")?;
                let resource = resource_of(&name)?;
                check_read_only(server, Some(&name), Some(&resource))?;
                new_client(server, args)?
                    .resource_add(&name, args.get("payload").unwrap_or(&Value::Null))
                    .map_err(ToolError::Unifi)
            })),
            ("unifi_set", Box::new(|server, args| {
                let name = require_string(args, "resource")?;
                let identifier = require_string(args, "identifier")?;
                let resource = resource_of(&name)?;
                check_read_only(server, Some(&name), Some(&resource))?;
                new_client(server, args)?
                    .resource_set(&name, &identifier, args.get("payload").unwrap_or(&Value::Null))
                    .map_err(ToolError::Unifi)
            })),
            ("unifi_delete", Box::new(|server, args| {
                let name = require_string(args, "resource")?;
                let identifier = require_string(args, "identifier")?;
                let resource = resource_of(&name)?;
                check_read_only(server, Some(&name), Some(&resource))?;
                new_client(server, args)?
                    .resource_delete(&name, &identifier)
                    .map_err(ToolError::Unifi)
            })),
            ("unifi_device_command", Box::new(|server, args| {
                check_read_only(server, None, None)?;
                let identifier = require_string(args, "identifier")?;
                let action = require_string(args, "action")?;
                new_client(server, args)?
                    .device_command(&identifier, &action)
                    .map_err(ToolError::Unifi)
            })),
            ("unifi_client_command", Box::new(|server, args| {
                check_read_only(server, None, None)?;
                let identifier = require_string(args, "identifier")?;
                let action = require_string(args, "action")?;
                let minutes = args.get("minutes").and_then(Value::as_i64);
                new_client(server, args)?
                    .client_command(&identifier, &action, minutes)
                    .map_err(ToolError::Unifi)
            })),
            ("unifi_raw", Box::new(|server, args| {
                let method = args.get("method")
                    .and_then(Value::as_str)
                    .unwrap_or("GET")
                    .to_uppercase();
                if method != "GET" {
                    check_read_only(server, None, None)?;
                }
                let path = require_string(args, "path")?;
                let payload = args.get("payload");
                let payload = match payload {
                    Some(Value::Object(map)) if !map.is_empty() => Some(payload.unwrap().clone()),
                    Some(Value::Object(map)) if map.is_empty() => None,
                    Some(Value::Null) | None => None,
                    Some(other) => Some(other.clone()),
                };
                new_client(server, args)?
                    .raw(&method, &path, payload.as_ref())
                    .map_err(ToolError::Unifi)
            })),
        ];

        ToolTable { descriptors, handlers }
    }

    /// tools/call: validate the arguments against the schema, run the
    /// handler, and fold every error into the shape the Python server used.
    pub fn call(&self, server: &crate::McpServer, arguments: Option<&Value>, name: Option<&Value>) -> Value {
        let Some(tool_name) = name.and_then(Value::as_str) else {
            return self.error_result(ToolError::Rpc(-32602, format!("unknown tool '{}'", name.map(|n| n.to_string()).unwrap_or_else(|| "None".into()))));
        };
        let Some((_, handler)) = self.handlers.iter().find(|(candidate, _)| *candidate == tool_name) else {
            return self.error_result(ToolError::Rpc(-32602, format!("unknown tool '{}'", tool_name)));
        };
        let empty = Map::new();
        let args = arguments.and_then(Value::as_object).unwrap_or(&empty);
        if let Err(error) = self.validate(args, tool_name) {
            return self.error_result(error);
        }
        match handler(server, args) {
            Ok(result) => json!({
                "content": [{"type": "text", "text": result.to_string()}],
                "structuredContent": result,
            }),
            Err(error) => self.error_result(error),
        }
    }

    fn error_result(&self, error: ToolError) -> Value {
        let text = match error {
            ToolError::Rpc(code, message) => return crate::rpc::rpc_error(code, message, Value::Null),
            ToolError::Refused(message) => message,
            ToolError::Unifi(error) => error.message,
        };
        json!({
            "content": [{"type": "text", "text": text}],
            "isError": true,
        })
    }

    /// Port of the Python `_validate`: required keys, JSON types and enums.
    fn validate(&self, args: &Map<String, Value>, tool_name: &str) -> Result<(), ToolError> {
        let Some(descriptor) = self.descriptors.iter().find(|tool| tool["name"] == json!(tool_name)) else {
            return Ok(());
        };
        let schema = &descriptor["inputSchema"];
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for key in required {
                let key = key.as_str().unwrap_or_default();
                if !args.contains_key(key) {
                    return Err(ToolError::Rpc(-32602, format!("missing required argument '{}'", key)));
                }
            }
        }
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            for (key, spec) in properties {
                let Some(value) = args.get(key).filter(|value| !value.is_null()) else {
                    continue;
                };
                let expected = spec.get("type").and_then(Value::as_str);
                let matches_type = match expected {
                    Some("string") => value.is_string(),
                    Some("integer") => value.is_i64() || value.is_u64(),
                    Some("object") => value.is_object(),
                    Some("boolean") => value.is_boolean(),
                    _ => true,
                };
                if !matches_type {
                    return Err(ToolError::Rpc(
                        -32602,
                        format!("argument '{}' must be a {}", key, expected.unwrap_or_default()),
                    ));
                }
                if let Some(enum_values) = spec.get("enum").and_then(Value::as_array) {
                    if !enum_values.contains(value) {
                        let joined = enum_values.iter()
                            .map(|entry| match entry {
                                Value::String(s) => s.clone(),
                                other => other.to_string(),
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        return Err(ToolError::Rpc(
                            -32602,
                            format!("argument '{}' must be one of: {}", key, joined),
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}
