//! Lifecycle commands for the MCP daemon: `serve` (foreground),
//! `start`/`stop`/`status` via the pidfile — exactly what configd and the
//! rc.d script call. The start path binds before forking so bind failures
//! reach the caller as a clean error instead of a false "started".

use std::io::Write;
use std::net::{TcpListener, ToSocketAddrs};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::config::{McpConfig, DEFAULT_LOG, DEFAULT_PIDFILE};
use crate::rpc::McpServer;
use crate::server::serve;

pub struct McpError(pub String);

pub fn read_pid(path: &Path) -> Option<i32> {
    let raw = std::fs::read_to_string(path).ok()?;
    raw.trim().parse().ok()
}

pub fn process_alive(pid: i32) -> bool {
    // SAFETY: kill with signal 0 only probes liveness.
    let result = unsafe { libc::kill(pid, 0) };
    if result == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn bind(config: &McpConfig) -> Result<TcpListener, String> {
    let address = format!("{}:{}", config.listen, config.port);
    let addrs: Vec<_> = address.to_socket_addrs()
        .map_err(|error| format!("cannot listen on {}:{}: {}", config.listen, config.port, error))?
        .collect();
    let mut last = format!("cannot listen on {}:{}: bad address", config.listen, config.port);
    for addr in addrs {
        match TcpListener::bind(addr) {
            Ok(listener) => {
                // A dual-stack listener accepts IPv4-mapped connections too,
                // matching `::` listeners elsewhere in OPNsense.
                if addr.is_ipv6() {
                    enable_v6_dualstack(&listener);
                }
                return Ok(listener);
            }
            Err(error) => last = format!("cannot listen on {}:{}: {}", config.listen, config.port, error),
        }
    }
    Err(last)
}

fn enable_v6_dualstack(listener: &TcpListener) {
    // SAFETY: setsockopt on a live socket fd with a plain int flag.
    unsafe {
        let value: libc::c_int = 0; // IPV6_V6ONLY = 0
        libc::setsockopt(
            listener.as_raw_fd(),
            libc::IPPROTO_IPV6,
            libc::IPV6_V6ONLY,
            &value as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
    }
}

fn emit(value: Value) {
    println!("{}", value);
}

enum ForkOutcome {
    /// The parent process: carries the daemon's report line.
    Parent(String),
    /// The daemon child, holding the bound listener.
    Child(TcpListener),
}

/// Double fork with a report pipe; the original caller receives
/// `ok:<pid>` once the daemon is about to serve, or `err:<message>` on any
/// startup failure. Only the daemon child returns as Child.
fn daemonize(listener: TcpListener, pidfile: &Path, logfile: &Path) -> Result<ForkOutcome, String> {
    let mut pipe_fds = [0 as libc::c_int; 2];
    // SAFETY: plain pipe(2).
    if unsafe { libc::pipe(pipe_fds.as_mut_ptr()) } != 0 {
        return Err(format!("cannot create report pipe: {}", std::io::Error::last_os_error()));
    }
    let (read_fd, write_fd) = (pipe_fds[0], pipe_fds[1]);
    // SAFETY: fork(2); the parent branch touches no locks before reading.
    let first = unsafe { libc::fork() };
    if first < 0 {
        return Err(format!("cannot fork: {}", std::io::Error::last_os_error()));
    }
    if first > 0 {
        // Parent: read one report with a 15s deadline, reap the intermediate.
        unsafe { libc::close(write_fd); }
        let mut reported = vec![0u8; 512];
        let mut received = String::new();
        // SAFETY: poll on the report pipe only.
        unsafe {
            let mut poll_fd = libc::pollfd { fd: read_fd, events: libc::POLLIN, revents: 0 };
            let ready = libc::poll(&mut poll_fd, 1, 15_000);
            if ready > 0 && (poll_fd.revents & libc::POLLIN) != 0 {
                let count = libc::read(read_fd, reported.as_mut_ptr() as *mut libc::c_void, reported.len());
                if count > 0 {
                    received = String::from_utf8_lossy(&reported[..count as usize]).into_owned();
                }
            }
            libc::close(read_fd);
            libc::waitpid(first, std::ptr::null_mut(), 0);
        }
        return Ok(ForkOutcome::Parent(received.trim().to_string()));
    }
    unsafe { libc::close(read_fd); }
    // SAFETY: setsid(2).
    unsafe { libc::setsid(); }
    // SAFETY: fork(2).
    let second = unsafe { libc::fork() };
    if second < 0 {
        report(write_fd, &format!("err:cannot fork: {}", std::io::Error::last_os_error()));
        unsafe { libc::_exit(1); }
    }
    if second > 0 {
        // The grandchild reports for itself after validation; keep the
        // write end alive across this fork.
        unsafe { libc::_exit(0); }
    }
    // Grandchild: the daemon.
    let root = std::ffi::CString::new("/").unwrap();
    // SAFETY: chdir(2) with a NUL-terminated literal.
    unsafe { libc::chdir(root.as_ptr()); }
    unsafe { libc::umask(0o022); }
    if let Err(message) = redirect_stdio(logfile) {
        report(write_fd, &format!("err:{}", message));
        unsafe { libc::_exit(1); }
    }
    if write_pidfile(pidfile).is_err() {
        report(write_fd, "err:cannot write pidfile");
        unsafe { libc::_exit(1); }
    }
    report(write_fd, &format!("ok:{}", std::process::id()));
    unsafe { libc::close(write_fd); }
    // Only the daemon child returns as Child; the listener value moves
    // back out owned — fork duplicated the process image, so the fd is
    // valid here, and the parent's copies close with its branches.
    Ok(ForkOutcome::Child(listener))
}

fn report(write_fd: i32, line: &str) {
    // SAFETY: write to the report pipe; failures are ignored.
    unsafe {
        libc::write(write_fd, line.as_ptr() as *const libc::c_void, line.len());
    }
}

fn redirect_stdio(logfile: &Path) -> Result<(), String> {
    let display = logfile.display().to_string();
    let stdin = std::ffi::CString::new("/dev/null").unwrap();
    let log = std::ffi::CString::new(display.clone()).map_err(|_| "bad log path".to_string())?;
    // SAFETY: open/dup2 with NUL-terminated paths; each failure is checked.
    unsafe {
        let devnull = libc::open(stdin.as_ptr(), libc::O_RDONLY);
        if devnull < 0 {
            return Err(format!("cannot open /dev/null: {}", std::io::Error::last_os_error()));
        }
        let target = libc::open(
            log.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND,
            0o640,
        );
        if target < 0 {
            return Err(format!("cannot open {}: {}", display, std::io::Error::last_os_error()));
        }
        libc::dup2(devnull, 0);
        libc::dup2(target, 1);
        libc::dup2(target, 2);
        if devnull > 2 { libc::close(devnull); }
        if target > 2 { libc::close(target); }
    }
    Ok(())
}

fn write_pidfile(pidfile: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(pidfile)?;
    file.write_all(std::process::id().to_string().as_bytes())?;
    file.flush()
}

fn install_signal_handlers(server: Arc<McpServer>) {
    // SAFETY: the handlers only write to a self-pipe / reopen fds; the
    // shutdown path runs on the monitor thread below.
    unsafe {
        libc::signal(libc::SIGHUP, reopen_handler as *const () as usize);
        libc::signal(libc::SIGTERM, shutdown_handler as *const () as usize);
        libc::signal(libc::SIGINT, shutdown_handler as *const () as usize);
    }
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_millis(200));
            if SHUTDOWN_FLAG.load(Ordering::SeqCst) {
                server.close_streams();
                std::process::exit(0);
            }
            if REOPEN_FLAG.swap(false, Ordering::SeqCst) {
                reopen_log();
            }
        }
    });
}

static SHUTDOWN_FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static REOPEN_FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static LOG_PATH: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

extern "C" fn shutdown_handler(_signal: libc::c_int) {
    SHUTDOWN_FLAG.store(true, Ordering::SeqCst);
}

extern "C" fn reopen_handler(_signal: libc::c_int) {
    REOPEN_FLAG.store(true, Ordering::SeqCst);
}

/// Reopen stdout/stderr onto the log file: newsyslog rotates
/// /var/log/unifi_frontend_mcp.log and signals the pidfile; without this
/// the daemon keeps writing into the rotated-away inode.
fn reopen_log() {
    let path = LOG_PATH.lock().unwrap().clone();
    let Some(path) = path else { return };
    let Ok(cpath) = std::ffi::CString::new(path) else { return };
    // SAFETY: open + dup2 on fd 1/2.
    unsafe {
        let fd = libc::open(cpath.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND, 0o640);
        if fd < 0 {
            return;
        }
        libc::dup2(fd, 1);
        libc::dup2(fd, 2);
        if fd > 2 {
            libc::close(fd);
        }
    }
}

/// Foreground serve: bind (unless a prepared listener is handed over by
/// `start`), log the listening line, run until stopped.
pub fn command_serve(config: McpConfig, listener: Option<TcpListener>) -> i32 {
    if !config.enabled {
        eprintln!("unifi_frontend_mcp: MCP server disabled in configuration");
        return 1;
    }
    let listener = match listener {
        Some(listener) => listener,
        None => match bind(&config) {
            Ok(listener) => listener,
            Err(error) => {
                eprintln!("unifi_frontend_mcp: {}", error);
                return 1;
            }
        },
    };
    *LOG_PATH.lock().unwrap() = Some(
        std::env::var("UNIFI_FRONTEND_MCP_LOG").unwrap_or_else(|_| DEFAULT_LOG.to_string()),
    );
    let listening_line = format!(
        "unifi_frontend_mcp: listening on {}:{} (read_only={})",
        config.listen, config.port, config.read_only
    );
    let server = McpServer::new(config);
    eprintln!("{}", listening_line);
    install_signal_handlers(server.clone());
    serve(listener, server)
}

/// Daemonized start via the pidfile; prints one JSON line.
pub fn command_start(config_path: &Path, pidfile: &Path, logfile: &Path) -> i32 {
    let pid = read_pid(pidfile);
    if let Some(pid) = pid.filter(|pid| process_alive(*pid)) {
        emit(json!({"ok": true, "pid": pid, "already_running": true}));
        return 0;
    }
    let config_value = match crate::config::load_config(config_path) {
        Ok(value) => value,
        Err(error) => {
            emit(json!({"ok": false, "error": error.0}));
            return 1;
        }
    };
    let config = match McpConfig::from_value(&config_value) {
        Ok(config) => config,
        Err(error) => {
            emit(json!({"ok": false, "error": error.0}));
            return 1;
        }
    };
    if !config.enabled {
        emit(json!({"ok": false, "error": "MCP server disabled in configuration"}));
        return 1;
    }
    // Bind before forking so bind failures reach the caller as a clean
    // error instead of a false "started".
    let listener = match bind(&config) {
        Ok(listener) => listener,
        Err(error) => {
            emit(json!({"ok": false, "error": error}));
            return 1;
        }
    };
    if config.token.is_empty() {
        emit(json!({"ok": false, "error": "no bearer token configured; rotate one in the plugin settings before starting"}));
        return 1;
    }
    *LOG_PATH.lock().unwrap() = Some(logfile.display().to_string());
    match daemonize(listener, pidfile, logfile) {
        Ok(ForkOutcome::Parent(report)) => {
            if let Some(pid) = report.strip_prefix("ok:").and_then(|pid| pid.parse::<i32>().ok()) {
                emit(json!({"ok": true, "pid": pid}));
                return 0;
            }
            if let Some(message) = report.strip_prefix("err:") {
                emit(json!({"ok": false, "error": message}));
                return 1;
            }
            emit(json!({"ok": false, "error": "the daemon did not report a startup result"}));
            1
        }
        Ok(ForkOutcome::Child(listener)) => {
            // Only the daemon child reaches this: serve.
            command_serve_with(config, listener)
        }
        Err(error) => {
            emit(json!({"ok": false, "error": error}));
            1
        }
    }
}

fn command_serve_with(config: McpConfig, listener: TcpListener) -> ! {
    *LOG_PATH.lock().unwrap() = Some(
        std::env::var("UNIFI_FRONTEND_MCP_LOG").unwrap_or_else(|_| DEFAULT_LOG.to_string()),
    );
    let listening_line = format!(
        "unifi_frontend_mcp: listening on {}:{} (read_only={})",
        config.listen, config.port, config.read_only
    );
    let server = McpServer::new(config);
    eprintln!("{}", listening_line);
    install_signal_handlers(server.clone());
    serve(listener, server)
}

pub fn command_stop(pidfile: &Path) -> i32 {
    let Some(pid) = read_pid(pidfile) else {
        emit(json!({"ok": true, "stopped": false, "reason": "no pidfile"}));
        return 0;
    };
    if !process_alive(pid) {
        let _ = std::fs::remove_file(pidfile);
        emit(json!({"ok": true, "stopped": false, "reason": "stale pidfile"}));
        return 0;
    }
    // SAFETY: plain kill(2).
    unsafe { libc::kill(pid, libc::SIGTERM); }
    for _ in 0..50 {
        if !process_alive(pid) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if process_alive(pid) {
        // SAFETY: plain kill(2).
        unsafe { libc::kill(pid, libc::SIGKILL); }
        for _ in 0..10 {
            if !process_alive(pid) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    if process_alive(pid) {
        emit(json!({"ok": false, "stopped": false, "reason": "process did not exit", "pid": pid}));
        return 1;
    }
    let _ = std::fs::remove_file(pidfile);
    emit(json!({"ok": true, "stopped": true, "pid": pid}));
    0
}

pub fn command_status(config_path: &Path, pidfile: &Path) -> i32 {
    let pid = read_pid(pidfile);
    let running = pid.map(process_alive).unwrap_or(false);
    let config = crate::config::load_config(config_path).ok();
    let config = config.as_ref();
    let get = |key: &str| config.and_then(|value| value.get(key)).cloned().unwrap_or(Value::Null);
    let token = get("token").as_str().unwrap_or_default().trim().to_string();
    // Always exit 0: configd treats a non-zero status as a failed action and
    // would drop the JSON the UI needs.
    emit(json!({
        "ok": true,
        "running": running,
        "pid": if running { pid } else { None::<i32> },
        "listen": get("listen"),
        "port": get("port"),
        "read_only": unifi_frontend_core::truthy(config_and(config.cloned(), "read_only").as_ref()),
        "has_token": !token.is_empty(),
        "enabled": unifi_frontend_core::truthy(config_and(config.cloned(), "enabled").as_ref()),
    }));
    0
}

fn config_and(config: Option<Value>, key: &str) -> Option<Value> {
    config.and_then(|value| value.get(key).cloned())
}

pub const PIDFILE_DEFAULT: &str = DEFAULT_PIDFILE;
pub const LOGFILE_DEFAULT: &str = DEFAULT_LOG;
