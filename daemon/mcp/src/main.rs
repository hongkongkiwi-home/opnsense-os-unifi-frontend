//! `unifi-frontend-mcp` binary: argument plumbing over the lifecycle
//! commands, mirroring the Python argparse surface (`serve|start|stop|status`
//! with `--config`, `--pidfile`, `--logfile`, `--listen`, `--port` accepted
//! before or after the subcommand).

use std::path::PathBuf;

use unifi_frontend_mcp::config::{load_config, McpConfig, DEFAULT_CONFIG, DEFAULT_LOG, DEFAULT_PIDFILE};
use unifi_frontend_mcp::lifecycle;

const USAGE: &str = "usage: unifi-frontend-mcp [--config FILE] [--pidfile FILE] [--logfile FILE] \
[--listen ADDR] [--port N] {serve|start|stop|status}";

struct Args {
    config: PathBuf,
    pidfile: PathBuf,
    logfile: PathBuf,
    listen: Option<String>,
    port: Option<u16>,
    command: Option<String>,
}

fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut args = Args {
        config: PathBuf::from(DEFAULT_CONFIG),
        pidfile: PathBuf::from(DEFAULT_PIDFILE),
        logfile: PathBuf::from(DEFAULT_LOG),
        listen: None,
        port: None,
        command: None,
    };
    let mut index = 0;
    while index < argv.len() {
        let token = argv[index].as_str();
        let take = || -> Result<String, String> {
            argv.get(index + 1)
                .cloned()
                .ok_or_else(|| format!("argument {}: expected one argument", token))
        };
        match token {
            "--config" => args.config = PathBuf::from(take()?),
            "--pidfile" => args.pidfile = PathBuf::from(take()?),
            "--logfile" => args.logfile = PathBuf::from(take()?),
            "--listen" => args.listen = Some(take()?),
            "--port" => {
                let raw = take()?;
                args.port = Some(raw.parse::<u16>().map_err(|_| format!("argument --port: invalid int value '{}'", raw))?);
            }
            other if other.starts_with("--") => return Err(format!("unrecognized argument: {}", other)),
            other => {
                if args.command.is_some() {
                    return Err(format!("unexpected argument: {}", other));
                }
                args.command = Some(other.to_string());
            }
        }
        index += 1 + if matches!(token, "--config" | "--pidfile" | "--logfile" | "--listen" | "--port") { 1 } else { 0 };
    }
    Ok(args)
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&argv) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("unifi-frontend-mcp: {}", message);
            eprintln!("{}", USAGE);
            std::process::exit(2);
        }
    };
    let command = args.command.clone().unwrap_or_default();
    if !matches!(command.as_str(), "serve" | "start" | "stop" | "status") {
        eprintln!("{}", USAGE);
        std::process::exit(2);
    }
    match command.as_str() {
        "stop" => std::process::exit(lifecycle::command_stop(&args.pidfile)),
        "status" => std::process::exit(lifecycle::command_status(&args.config, &args.pidfile)),
        _ => {}
    }
    // serve/start both need the configuration.
    let mut config_value = match load_config(&args.config) {
        Ok(value) => value,
        Err(error) => {
            println!("{}", serde_json::json!({"ok": false, "error": error.0}));
            std::process::exit(1);
        }
    };
    if let Some(listen) = &args.listen {
        config_value["listen"] = serde_json::json!(listen);
    }
    if let Some(port) = args.port {
        config_value["port"] = serde_json::json!(port);
    }
    let config = match McpConfig::from_value(&config_value) {
        Ok(config) => config,
        Err(error) => {
            println!("{}", serde_json::json!({"ok": false, "error": error.0}));
            std::process::exit(1);
        }
    };
    if command == "serve" {
        std::process::exit(lifecycle::command_serve(config, None));
    }
    std::process::exit(lifecycle::command_start(&args.config, &args.pidfile, &args.logfile));
}
