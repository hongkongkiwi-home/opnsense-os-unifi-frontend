//! `unifi-frontend-api`: the configd-facing CLI, a drop-in port of
//! `unifi_api.py`. One JSON envelope on stdout per invocation, exit 0 for
//! both outcomes (configd swallows stdout on a nonzero exit), exit 2 for a
//! missing command, so the PHP layer needs no changes.

use std::path::PathBuf;

use serde_json::{json, Value};
use unifi_frontend_core::{
    read_json_file, registry_json, UnifiClient, UnifiError, DEFAULT_CONFIG, DEFAULT_STATE_DIR,
};

const USAGE: &str = "usage: unifi-frontend-api [--config FILE] [--state-dir DIR] [--site NAME] \
[--timeout N] [--force-login] COMMAND ...\n\
commands: describe resources health sites list RESOURCE get RESOURCE ID \
add RESOURCE [--payload JSON|--payload-file FILE] set RESOURCE ID [...] \
delete RESOURCE ID device ID ACTION command MANAGER CMD portoverride ID \
client ID ACTION [MINUTES] raw METHOD PATH [...]";

struct Args {
    config: PathBuf,
    state_dir: PathBuf,
    site: Option<String>,
    timeout: u64,
    force_login: bool,
    command: Option<String>,
    positional: Vec<String>,
    payload: Option<String>,
    payload_file: Option<String>,
}

/// Parse the exact flag set argparse accepted; flags may appear anywhere,
/// the first bare token is the subcommand.
fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut args = Args {
        config: PathBuf::from(DEFAULT_CONFIG),
        state_dir: PathBuf::from(DEFAULT_STATE_DIR),
        site: None,
        timeout: 20,
        force_login: false,
        command: None,
        positional: Vec::new(),
        payload: None,
        payload_file: None,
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
                args.timeout = raw.parse().map_err(|_| format!("argument --timeout: invalid int value '{}'", raw))?;
            }
            "--force-login" => args.force_login = true,
            "--payload" => args.payload = Some(take(1)?),
            "--payload-file" => args.payload_file = Some(take(1)?),
            other if other.starts_with("--") => return Err(format!("unrecognized argument: {}", other)),
            other => {
                if args.command.is_none() {
                    args.command = Some(other.to_string());
                } else {
                    args.positional.push(other.to_string());
                }
            }
        }
        index += 1 + if matches!(token, "--config" | "--state-dir" | "--site" | "--timeout" | "--payload" | "--payload-file") { 1 } else { 0 };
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
    // An unexpected panic must still ship the flat error envelope: configd
    // reads stdout, and a crash without one shows up as a bare "Execute
    // error" at the PHP layer. (panic = unwind is required for this.)
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<Value, UnifiError> {
        let mut config = read_json_file(&args.config)?;
        if let Some(site) = &args.site {
            config["site"] = json!(site);
        }
        config["force_login"] = json!(args.force_login);
        let mut client = UnifiClient::from_config(&config, &args.state_dir, args.timeout)?;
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
