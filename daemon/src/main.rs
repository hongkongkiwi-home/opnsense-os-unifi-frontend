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
use daemonize::{process_alive, read_pid};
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
fn run_serve(config: &ProxyConfig, logfile: &str) -> i32 {
    let server = match proxy::ProxyServer::new(config) {
        Ok(server) => std::sync::Arc::new(server),
        Err(message) => {
            eprintln!("unifi-proxy: {}", message);
            return 1;
        }
    };
    let listener: std::net::TcpListener = match server.bind(&config.listen, config.port) {
        Ok(listener) => listener,
        Err(message) => {
            eprintln!("unifi-proxy: {}", message);
            return 1;
        }
    };
    run_serve_prepared(server, listener, logfile)
}

/// Drive the accept loop on an already-bound listener; a stop signal gets a
/// short grace window so in-flight writes can flush before exit.
fn run_serve_prepared(
    server: std::sync::Arc<proxy::ProxyServer>,
    listener: std::net::TcpListener,
    logfile: &str,
) -> i32 {
    use tokio::net::TcpListener as AsyncListener;
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("unifi-proxy: cannot start the runtime: {}", error);
            return 1;
        }
    };
    runtime.block_on(async move {
        let (mut sigterm, mut sigint, mut sighup) = match (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
            signal(SignalKind::hangup()),
        ) {
            (Ok(sigterm), Ok(sigint), Ok(sighup)) => (sigterm, sigint, sighup),
            _ => {
                eprintln!("unifi-proxy: cannot install signal handlers");
                std::process::exit(1);
            }
        };
        // SIGHUP (newsyslog rotation) must reopen the log and keep
        // serving; only terminate/interrupt may end the loop.
        loop {
            // select! moves its operands; clone per iteration so SIGHUP can
            // loop (the listener fd is duplicated, not rebound).
            let server = server.clone();
            let listener = listener.try_clone().expect("listener clone");
            tokio::select! {
                result = server.run(AsyncListener::from_std(listener).expect("listener conversion")) => {
                    if let Err(message) = result {
                        eprintln!("unifi-proxy: {}", message);
                        return 1;
                    }
                }
                _ = sigterm.recv() => {
                    // Grace: let active writes and tunnels flush briefly.
                    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                    return 0;
                }
                _ = sigint.recv() => {
                    return 0;
                }
                _ = sighup.recv() => {
                    // newsyslog rotated the logfile: reopen fds 1 and 2 so
                    // the daemon keeps logging into the new file.
                    if let Err(message) = daemonize::reopen_logfile(logfile) {
                        eprintln!("unifi-proxy: {}", message);
                    }
                }
            }
        }
    })
}

fn cmd_serve(cli: &Cli) -> i32 {
    let config = match ProxyConfig::load(&cli.config) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("unifi-proxy: {}", message);
            return 1;
        }
    };
    if !config.enabled {
        // Same gate as `start`: a foreground run must not expose the port
        // when the console proxy is switched off in the plugin settings.
        eprintln!("unifi-proxy: proxy disabled in configuration");
        return 1;
    }
    let mut config = config;
    if let Some(listen) = &cli.listen {
        config.listen = listen.clone();
    }
    if let Some(port) = cli.port {
        config.port = port;
    }
    run_serve(&config, &cli.logfile)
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
    let mut prepared: Option<(std::sync::Arc<proxy::ProxyServer>, std::net::TcpListener)> = None;
    let mut validate = || -> Result<(), String> {
        let server = proxy::ProxyServer::new(&config)?;
        let listener = server.bind(&config.listen, config.port)?;
        prepared = Some((std::sync::Arc::new(server), listener));
        Ok(())
    };
    let pid = match daemonize::daemonize(&cli.pidfile, &cli.logfile, &mut validate) {
        Ok(pid) => pid,
        Err(message) => {
            envelope_error(&message);
            return 1;
        }
    };
    if pid > 0 {
        // The listener is already bound: this success is real.
        envelope_ok(json_map(&[("pid", json!(pid))]));
        return 0;
    }
    let (server, listener) = prepared.take().expect("daemon prepared its server");
    run_serve_prepared(server, listener, &cli.logfile)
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
    if process_alive(pid) {
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
        for _ in 0..10 {
            if !process_alive(pid) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    if process_alive(pid) {
        envelope_error(&format!("process {} did not exit", pid));
        return 1;
    }
    let _ = std::fs::remove_file(&cli.pidfile);
    envelope_ok(json_map(&[("stopped", json!(true)), ("pid", json!(pid))]));
    0
}

fn cmd_status(cli: &Cli) -> i32 {
    let running = read_pid(&cli.pidfile).map(process_alive).unwrap_or(false);
    let pid = read_pid(&cli.pidfile).filter(|pid| running && process_alive(*pid));
    let config = ProxyConfig::load(&cli.config).ok();
    envelope_ok(json_map(&[
        ("running", json!(running && pid.is_some())),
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
