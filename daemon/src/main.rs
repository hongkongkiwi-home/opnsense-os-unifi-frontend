//! unifi-proxy: TLS front door for the UniFi controller UI, used by the
//! OPNsense os-unifi-frontend plugin's embedded Console tab.
//!
//! Commands: `serve` (foreground), `start`/`stop`/`status` (pidfile). All
//! lifecycle commands print one JSON document and use the same exit codes
//! as the Python proxy they replace, so configd and the PHP layer see no
//! difference.

mod cidr;
mod config;
mod daemonize;
mod http;
mod proxy;
mod rewrite;
mod tls;
mod upstream;

use config::ProxyConfig;
use daemonize::{read_pid, process_alive};
use serde_json::json;
use std::time::Duration;
use tokio::signal::unix::{signal, SignalKind};

struct Cli {
    command: Option<String>,
    config: String,
    pidfile: String,
    logfile: String,
    listen: Option<String>,
    port: Option<u16>,
}

fn usage() {
    eprintln!(
        "usage: unifi-proxy [serve|start|stop|status] [--config PATH] \
         [--pidfile PATH] [--logfile PATH] [--listen ADDR] [--port N]"
    );
}

fn parse_cli(args: Vec<String>) -> Result<Cli, String> {
    let mut cli = Cli {
        command: None,
        config: daemonize::DEFAULT_CONFIG.to_string(),
        pidfile: daemonize::DEFAULT_PIDFILE.to_string(),
        logfile: daemonize::DEFAULT_LOG.to_string(),
        listen: None,
        port: None,
    };
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let mut take_value = |flag: &str| -> Result<String, String> {
            iter.next().ok_or_else(|| format!("{} needs a value", flag))
        };
        if let Some(rest) = arg.strip_prefix("--config=") {
            cli.config = rest.to_string();
        } else if let Some(rest) = arg.strip_prefix("--pidfile=") {
            cli.pidfile = rest.to_string();
        } else if let Some(rest) = arg.strip_prefix("--logfile=") {
            cli.logfile = rest.to_string();
        } else if let Some(rest) = arg.strip_prefix("--listen=") {
            cli.listen = Some(rest.to_string());
        } else if let Some(rest) = arg.strip_prefix("--port=") {
            cli.port = Some(rest.parse().map_err(|_| "bad --port value")?);
        } else {
            match arg.as_str() {
                "serve" | "start" | "stop" | "status" => {
                    if cli.command.is_some() {
                        return Err(format!("duplicate command {}", arg));
                    }
                    cli.command = Some(arg);
                }
                "--config" => cli.config = take_value("--config")?,
                "--pidfile" => cli.pidfile = take_value("--pidfile")?,
                "--logfile" => cli.logfile = take_value("--logfile")?,
                "--listen" => cli.listen = Some(take_value("--listen")?),
                "--port" => {
                    let value = take_value("--port")?;
                    cli.port = Some(value.parse().map_err(|_| "bad --port value")?);
                }
                other => return Err(format!("unexpected argument {:?}", other)),
            }
        }
    }
    Ok(cli)
}

fn envelope_ok(mut fields: serde_json::Map<String, serde_json::Value>) {
    let mut document = serde_json::Map::new();
    document.insert("ok".to_string(), json!(true));
    document.append(&mut fields);
    println!("{}", serde_json::Value::Object(document));
}

fn envelope_error(message: &str) {
    println!("{}", json!({ "ok": false, "error": message }));
}

/// Run the accept loop until SIGTERM or SIGINT.
fn run_serve(config: &ProxyConfig) -> i32 {
    let server = match proxy::ProxyServer::new(config) {
        Ok(server) => std::sync::Arc::new(server),
        Err(message) => {
            eprintln!("unifi-proxy: {}", message);
            return 1;
        }
    };
    let listen = config.listen.clone();
    let port = config.port;
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("unifi-proxy: cannot start the runtime: {}", error);
            return 1;
        }
    };
    runtime.block_on(async move {
        let (mut sigterm, mut sigint) = match (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
        ) {
            (Ok(sigterm), Ok(sigint)) => (sigterm, sigint),
            _ => {
                eprintln!("unifi-proxy: cannot install signal handlers");
                return;
            }
        };
        tokio::select! {
            result = server.run(listen, port) => {
                if let Err(message) = result {
                    eprintln!("unifi-proxy: {}", message);
                }
            }
            _ = sigterm.recv() => {}
            _ = sigint.recv() => {}
        }
    });
    0
}

fn cmd_serve(cli: &Cli) -> i32 {
    let config = match ProxyConfig::load(&cli.config) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("unifi-proxy: {}", message);
            return 1;
        }
    };
    let mut config = config;
    if let Some(listen) = &cli.listen {
        config.listen = listen.clone();
    }
    if let Some(port) = cli.port {
        config.port = port;
    }
    run_serve(&config)
}

fn cmd_start(cli: &Cli) -> i32 {
    if let Some(pid) = read_pid(&cli.pidfile) {
        if process_alive(pid) {
            envelope_ok(json_map(&[
                ("pid", json!(pid)),
                ("already_running", json!(true)),
            ]));
            return 0;
        }
    }
    let config = match ProxyConfig::load(&cli.config) {
        Ok(config) => config,
        Err(message) => {
            envelope_error(&message);
            return 1;
        }
    };
    if !config.enabled {
        envelope_error("proxy disabled in configuration");
        return 1;
    }
    let mut config = config;
    if let Some(listen) = &cli.listen {
        config.listen = listen.clone();
    }
    if let Some(port) = cli.port {
        config.port = port;
    }
    let pid = match daemonize::daemonize(&cli.pidfile, &cli.logfile) {
        Ok(pid) => pid,
        Err(message) => {
            envelope_error(&message);
            return 1;
        }
    };
    if pid > 0 {
        // The original caller (configd) gets the daemon pid immediately.
        envelope_ok(json_map(&[("pid", json!(pid))]));
        return 0;
    }
    run_serve(&config)
}

fn cmd_stop(cli: &Cli) -> i32 {
    let pid = match read_pid(&cli.pidfile) {
        Some(pid) => pid,
        None => {
            envelope_ok(json_map(&[
                ("stopped", json!(false)),
                ("reason", json!("no pidfile")),
            ]));
            return 0;
        }
    };
    if !process_alive(pid) {
        let _ = std::fs::remove_file(&cli.pidfile);
        envelope_ok(json_map(&[
            ("stopped", json!(false)),
            ("reason", json!("stale pidfile")),
        ]));
        return 0;
    }
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    for _ in 0..50 {
        if !process_alive(pid) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_file(&cli.pidfile);
    envelope_ok(json_map(&[
        ("stopped", json!(true)),
        ("pid", json!(pid)),
    ]));
    0
}

fn cmd_status(cli: &Cli) -> i32 {
    let running = read_pid(&cli.pidfile)
        .map(process_alive)
        .unwrap_or(false);
    let pid = read_pid(&cli.pidfile).filter(|pid| running && process_alive(*pid));
    let config = ProxyConfig::load(&cli.config).ok();
    envelope_ok(json_map(&[
        (
            "running",
            json!(running && pid.is_some()),
        ),
        ("pid", json!(pid)),
        (
            "listen",
            json!(config.as_ref().map(|config| config.listen.clone())),
        ),
        ("port", json!(config.as_ref().map(|config| config.port))),
        (
            "upstream",
            json!(config.as_ref().map(|config| config.upstream.clone())),
        ),
        (
            "enabled",
            json!(config.as_ref().map(|config| config.enabled).unwrap_or(true)),
        ),
    ]));
    // Always exit 0: configd treats a non-zero status as a failed action and
    // would drop the JSON the UI needs.
    0
}

fn json_map(entries: &[(&str, serde_json::Value)]) -> serde_json::Map<String, serde_json::Value> {
    let mut map = serde_json::Map::new();
    for (key, value) in entries {
        map.insert(key.to_string(), value.clone());
    }
    map
}

fn main() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match parse_cli(args) {
        Ok(cli) => cli,
        Err(message) => {
            eprintln!("unifi-proxy: {}", message);
            usage();
            std::process::exit(2);
        }
    };
    let code = match cli.command.as_deref() {
        Some("serve") => cmd_serve(&cli),
        Some("start") => cmd_start(&cli),
        Some("stop") => cmd_stop(&cli),
        Some("status") => cmd_status(&cli),
        _ => {
            usage();
            2
        }
    };
    std::process::exit(code);
}
