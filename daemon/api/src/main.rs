//! `unifi-frontend-api`: the configd-facing CLI, a drop-in port of
//! `unifi_api.py`. One JSON envelope on stdout per invocation, exit 0 for
//! both outcomes (configd swallows stdout on a nonzero exit), exit 2 for a
//! missing command, so the PHP layer needs no changes.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};
use unifi_frontend_core::{
    local, read_json_file, registry_json, UnifiClient, UnifiError, DEFAULT_CONFIG,
    DEFAULT_STATE_DIR,
};

/// Fixed install paths for the two sibling daemons' configs; tests override
/// them with --proxy-config / --mcp-config.
const DEFAULT_PROXY_CONFIG: &str = "/usr/local/etc/unifi-frontend/proxy.json";
const DEFAULT_MCP_CONFIG: &str = "/usr/local/etc/unifi-frontend/mcp.json";

const USAGE: &str = "usage: unifi-frontend-api [--config FILE] [--state-dir DIR] [--site NAME] \
[--timeout N] [--force-login] [--proxy-config FILE] [--mcp-config FILE] COMMAND ...\n\
commands: describe resources health sites list RESOURCE get RESOURCE ID \
add RESOURCE [--payload JSON|--payload-file FILE] set RESOURCE ID [...] \
delete RESOURCE ID device ID ACTION command MANAGER CMD portoverride ID \
client ID ACTION [MINUTES] raw METHOD PATH [...] detect diagnostics";

struct Args {
    config: PathBuf,
    state_dir: PathBuf,
    site: Option<String>,
    timeout: Option<u64>,
    force_login: bool,
    command: Option<String>,
    positional: Vec<String>,
    payload: Option<String>,
    payload_file: Option<String>,
    proxy_config: Option<PathBuf>,
    mcp_config: Option<PathBuf>,
}

/// Parse the exact flag set argparse accepted; flags may appear anywhere,
/// the first bare token is the subcommand.
fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut args = Args {
        config: PathBuf::from(DEFAULT_CONFIG),
        state_dir: PathBuf::from(DEFAULT_STATE_DIR),
        site: None,
        timeout: None,
        force_login: false,
        command: None,
        positional: Vec::new(),
        payload: None,
        payload_file: None,
        proxy_config: None,
        mcp_config: None,
    };
    let mut index = 0;
    while index < argv.len() {
        let token = argv[index].as_str();
        let take = |count: usize| -> Result<String, String> {
            let value = argv.get(index + 1 + count - 1)
                .ok_or_else(|| format!("argument {}: expected one argument", token))?;
            Ok(value.clone())
        };
        match token {
            "--config" => args.config = PathBuf::from(take(1)?),
            "--state-dir" => args.state_dir = PathBuf::from(take(1)?),
            "--site" => args.site = Some(take(1)?),
            "--timeout" => {
                let raw = take(1)?;
                args.timeout = Some(raw.parse().map_err(|_| format!("argument --timeout: invalid int value '{}'", raw))?);
            }
            "--force-login" => args.force_login = true,
            "--payload" => args.payload = Some(take(1)?),
            "--payload-file" => args.payload_file = Some(take(1)?),
            "--proxy-config" => args.proxy_config = Some(PathBuf::from(take(1)?)),
            "--mcp-config" => args.mcp_config = Some(PathBuf::from(take(1)?)),
            other if other.starts_with("--") => return Err(format!("unrecognized argument: {}", other)),
            other => {
                if args.command.is_none() {
                    args.command = Some(other.to_string());
                } else {
                    args.positional.push(other.to_string());
                }
            }
        }
        index += 1 + if matches!(token, "--config" | "--state-dir" | "--site" | "--timeout" | "--payload" | "--payload-file" | "--proxy-config" | "--mcp-config") { 1 } else { 0 };
    }
    Ok(args)
}

/// --payload-file wins over --payload, like the Python `_payload`.
fn payload(args: &Args) -> Result<Value, UnifiError> {
    if let Some(path) = &args.payload_file {
        let raw = std::fs::read_to_string(path)
            .map_err(|error| UnifiError::new(format!("cannot read payload file: {}", error)))?;
        return serde_json::from_str(&raw)
            .map_err(|error| UnifiError::new(format!("payload file is not valid JSON: {}", error)));
    }
    if let Some(raw) = &args.payload {
        return serde_json::from_str(raw)
            .map_err(|error| UnifiError::new(format!("payload is not valid JSON: {}", error)));
    }
    Ok(json!({}))
}

fn require(args: &Args, count: usize, usage: &str) -> Result<(), UnifiError> {
    if args.positional.len() < count {
        return Err(UnifiError::new(format!(
            "missing arguments, expected: {}",
            usage
        )));
    }
    Ok(())
}

fn dispatch(client: &mut UnifiClient, args: &Args) -> Result<Value, UnifiError> {
    let command = args.command.as_deref().unwrap_or_default();
    let positional = args.positional.as_slice();
    match command {
        "describe" => client.describe(),
        "resources" => Ok(registry_json()),
        "health" => client.health(),
        "sites" => client.resource_list("sites").map(|rows| Value::Array(rows)),
        "list" => {
            require(args, 1, "list RESOURCE")?;
            client.resource_list(&positional[0]).map(|rows| Value::Array(rows))
        }
        "get" => {
            require(args, 2, "get RESOURCE IDENTIFIER")?;
            client.resource_get(&positional[0], &positional[1])
        }
        "add" => {
            require(args, 1, "add RESOURCE [--payload ...]")?;
            client.resource_add(&positional[0], &payload(args)?)
        }
        "set" => {
            require(args, 2, "set RESOURCE IDENTIFIER [--payload ...]")?;
            client.resource_set(&positional[0], &positional[1], &payload(args)?)
        }
        "delete" => {
            require(args, 2, "delete RESOURCE IDENTIFIER")?;
            client.resource_delete(&positional[0], &positional[1])
        }
        "device" => {
            require(args, 2, "device IDENTIFIER ACTION")?;
            client.device_command(&positional[0], &positional[1])
        }
        "command" => {
            require(args, 2, "command MANAGER CMD [--payload ...]")?;
            let payload = payload(args)?;
            client.manager_command(&positional[0], &positional[1], Some(&payload))
        }
        "portoverride" => {
            require(args, 1, "portoverride IDENTIFIER [--payload ...]")?;
            client.set_port_overrides(&positional[0], &payload(args)?)
        }
        "client" => {
            require(args, 2, "client IDENTIFIER ACTION [MINUTES]")?;
            let minutes = positional.get(2).and_then(|value| value.parse::<i64>().ok());
            client.client_command(&positional[0], &positional[1], minutes)
        }
        "raw" => {
            require(args, 2, "raw METHOD PATH [--payload ...]")?;
            let method = positional[0].to_uppercase();
            let payload = payload(args)?;
            let payload = if payload.as_object().map(|m| m.is_empty()).unwrap_or(true) { None } else { Some(payload) };
            client.raw(&method, &positional[1], payload.as_ref())
        }
        "" => Err(UnifiError::new("no command given")),
        other => Err(UnifiError::new(format!("unknown command '{}'", other))),
    }
}

fn print_envelope(envelope: &Value) {
    println!("{}", envelope);
}

/// Detect a locally installed UniFi controller. Never contacts anything.
fn run_detect() -> Value {
    let found = local::detect_local_controller();
    json!({
        "local": found.present,
        "service": found.service,
        "boot_enabled": found.boot_enabled,
        "ui_port": found.ui_port,
        "url": found.url,
    })
}

/// Port checks, local-controller info and recent UniFi bind errors — the
/// feed for the settings page warning banners. Reads configs only.
fn run_diagnostics(args: &Args) -> Result<Value, UnifiError> {
    let config = read_json_file(&args.config)?;
    let url = config.get("url").and_then(Value::as_str).unwrap_or("");
    let timeout = Duration::from_secs(2);
    let (controller_port, controller_reachable) = if url.is_empty() {
        (None, None)
    } else {
        match local::url_host_port(url) {
            Some((_, port)) => (Some(port), local::url_reachable(url, timeout)),
            None => (None, None),
        }
    };
    let proxy_port = read_port_config(
        args.proxy_config
            .clone()
            .unwrap_or_else(|| PathBuf::from(DEFAULT_PROXY_CONFIG)),
    );
    let mcp_port = read_port_config(
        args.mcp_config
            .clone()
            .unwrap_or_else(|| PathBuf::from(DEFAULT_MCP_CONFIG)),
    );
    Ok(json!({
        "controller_url": url,
        "controller_port": controller_port,
        "controller_reachable": controller_reachable,
        "proxy_port": proxy_port,
        "proxy_port_in_use": proxy_port.map(local::port_in_use),
        "mcp_port": mcp_port,
        "mcp_port_in_use": mcp_port.map(local::port_in_use),
        "local_controller": local::detect_local_controller(),
        "bind_errors": local::unifi_bind_errors(5),
    }))
}

fn read_port_config(path: PathBuf) -> Option<u16> {
    let config = read_json_file(&path).ok()?;
    config.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok())
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&argv) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("unifi-frontend-api: {}", message);
            eprintln!("{}", USAGE);
            std::process::exit(2);
        }
    };
    if args.command.is_none() {
        eprintln!("{}", USAGE);
        std::process::exit(2);
    }
    // Local-only commands: no controller contact, so they work even when
    // nothing is configured yet (and must not touch the login guard).
    // These two still run under the panic guard: a malformed log line or a
    // truncated multibyte string must ship an envelope, not abort without
    // stdout (configd would show a bare "Execute error").
    match args.command.as_deref() {
        Some("detect") => {
            let data = std::panic::catch_unwind(run_detect).unwrap_or_else(|_| {
                json!({"local": false, "service": "", "boot_enabled": null,
                       "ui_port": null, "url": null})
            });
            print_envelope(&json!({"ok": true, "data": data}));
            return;
        }
        Some("diagnostics") => {
            let envelope = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_diagnostics(&args)
            })) {
                Ok(Ok(data)) => json!({"ok": true, "data": data}),
                Ok(Err(error)) => {
                    json!({"ok": false, "error": error.message, "status": error.status})
                }
                Err(_) => json!({"ok": false, "error": "internal error, see the daemon log"}),
            };
            print_envelope(&envelope);
            return;
        }
        _ => {}
    }
    // An unexpected panic must still ship the flat error envelope: configd
    // reads stdout, and a crash without one shows up as a bare "Execute
    // error" at the PHP layer. (panic = unwind is required for this.)
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<Value, UnifiError> {
        let mut config = read_json_file(&args.config)?;
        if let Some(site) = &args.site {
            config["site"] = json!(site);
        }
        config["force_login"] = json!(args.force_login);
        // The settings timeout applies when the flag is absent (configd
        // actions do not pass --timeout).
        let timeout = args.timeout
            .or_else(|| config.get("timeout").and_then(Value::as_u64))
            .unwrap_or(20);
        let mut client = UnifiClient::from_config(&config, &args.state_dir, timeout)?;
        dispatch(&mut client, &args)
    }))
    .unwrap_or_else(|panic| {
        let detail = panic
            .downcast_ref::<&str>()
            .map(|message| (*message).to_string())
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_string());
        eprintln!("unifi-frontend-api: internal error: {}", detail);
        Err(UnifiError::new("internal error, see the daemon log"))
    });
    match outcome {
        Ok(result) => {
            print_envelope(&json!({"ok": true, "data": result}));
        }
        Err(error) => {
            // Exit zero even on errors: configd script_output actions swallow
            // stdout on a nonzero exit, which would turn every actionable
            // error envelope into a bare "Execute error" at the PHP layer.
            print_envelope(&json!({
                "ok": false,
                "error": error.message,
                "status": error.status,
            }));
        }
    }
}
