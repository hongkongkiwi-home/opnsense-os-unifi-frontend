//! Local UniFi controller detection and diagnostics.
//!
//! A controller installed on this firewall (e.g. by the os-unifi plugins)
//! shows up as an rc.d script plus a data directory. Its system.properties
//! tells us which HTTPS port the UI actually listens on — the default 8443
//! is frequently taken by other services on a firewall, and the UniFi port
//! gets moved (unifi.https.port). Nothing here contacts the controller.

use std::net::TcpStream;

#[cfg(test)]
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::Duration;

/// Base directory for every probe below. Tests point this at a fixture tree
/// via UNIFI_FRONTEND_LOCAL_ROOT; on the box it stays "/".
fn root() -> PathBuf {
    PathBuf::from(
        std::env::var("UNIFI_FRONTEND_LOCAL_ROOT").unwrap_or_else(|_| "/".to_string()),
    )
}

/// What we can learn about a controller installed on this machine.
#[derive(Debug, serde::Serialize)]
pub struct LocalController {
    /// rc.d service name, present only when a local install was detected.
    pub present: bool,
    pub service: String,
    /// True/false when the service has an `_enable` setting; None when unset.
    pub boot_enabled: Option<bool>,
    /// Port from unifi.https.port (defaults to 8443).
    pub ui_port: Option<u16>,
    /// Where the local controller UI listens, e.g. https://127.0.0.1:8445.
    pub url: Option<String>,
}

/// rc.d names the community packages use, most likely first: the plain
/// `unifi9` port, older versioned ports, and the name the maxit GUI expects.
const SERVICE_CANDIDATES: &[&str] = &["unifi", "unifi9", "unifi8"];

/// Where the ports install the controller when the rc.d script does not say.
const DEFAULT_INSTALL_DIR: &str = "usr/local/share/java/unifi";

/// Detect a locally installed UniFi controller and the port its UI uses.
pub fn detect_local_controller() -> LocalController {
    detect_in(&root())
}

fn detect_in(base: &std::path::Path) -> LocalController {
    let service = detect_service_in(base);
    let install = service
        .as_deref()
        .map(|name| install_dir_in(base, name))
        .unwrap_or_else(|| base.join(DEFAULT_INSTALL_DIR));
    let ui_port = read_ui_port(&install.join("data/system.properties"));
    let url = ui_port.map(|port| format!("https://127.0.0.1:{}", port));
    LocalController {
        present: service.is_some(),
        service: service.clone().unwrap_or_else(|| "unifi".to_string()),
        boot_enabled: service.as_deref().and_then(|name| boot_enabled_in(base, name)),
        ui_port,
        url,
    }
}

fn detect_service_in(base: &std::path::Path) -> Option<String> {
    SERVICE_CANDIDATES
        .iter()
        .find(|name| base.join("usr/local/etc/rc.d").join(name).is_file())
        .map(|name| (*name).to_string())
}

/// The install dir from the rc.d script's `unifi_chdir`, because packages
/// move it. Accepts both `unifi_chdir=...` and the rc.subr
/// `: ${unifi_chdir=...}` default form.
fn install_dir_in(base: &std::path::Path, service: &str) -> PathBuf {
    let script = base.join(format!("usr/local/etc/rc.d/{}", service));
    if let Ok(body) = std::fs::read_to_string(&script) {
        if let Some(dir) = parse_chdir(&body) {
            return base.join(dir.trim_start_matches('/'));
        }
    }
    base.join(DEFAULT_INSTALL_DIR)
}

pub fn parse_chdir(body: &str) -> Option<String> {
    for raw in body.lines() {
        let line = raw.trim();
        let line = line.strip_prefix(": ").unwrap_or(line);
        let rest = match line
            .strip_prefix("${unifi_chdir=")
            .or_else(|| line.strip_prefix("${unifi_chdir:="))
            .or_else(|| line.strip_prefix("unifi_chdir="))
        {
            Some(rest) => rest,
            None => continue,
        };
        let value = rest
            .trim_end_matches('}')
            .trim()
            .trim_matches('"')
            .trim_matches('\'');
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

/// Whether the service starts at boot. rc.conf.d/<service> is read after
/// /etc/rc.conf, so a value there wins (the maxit GUI renders it).
fn boot_enabled_in(base: &std::path::Path, service: &str) -> Option<bool> {
    let key = format!("{}_enable=", service);
    let paths = [
        base.join("etc/rc.conf"),
        base.join(format!("etc/rc.conf.d/{}", service)),
    ];
    let mut value = None;
    for path in paths {
        let Ok(body) = std::fs::read_to_string(path) else {
            continue;
        };
        for line in body.lines() {
            let line = line.trim();
            let Some(raw) = line.strip_prefix(key.as_str()) else {
                continue;
            };
            let raw = raw.trim().trim_matches('"').trim_matches('\'');
            value = Some(matches!(raw, "YES" | "yes" | "TRUE" | "true" | "1"));
        }
    }
    value
}

/// Parse unifi.https.port out of a system.properties file.
pub fn read_ui_port(path: &std::path::Path) -> Option<u16> {
    let body = std::fs::read_to_string(path).ok()?;
    parse_ui_port(&body)
}

pub fn parse_ui_port(body: &str) -> Option<u16> {
    for line in body.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some(value) = line.strip_prefix("unifi.https.port=") {
            return value.trim().parse::<u16>().ok();
        }
    }
    None
}

/// Host and port of a http(s) URL, without pulling in a URL crate.
pub fn url_host_port(url: &str) -> Option<(String, u16)> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let default_port = if url.starts_with("https://") { 443 } else { 80 };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() => {
            (host.to_string(), port.parse::<u16>().ok()?)
        }
        _ => (authority.to_string(), default_port),
    };
    if host.is_empty() {
        return None;
    }
    Some((host, port))
}

/// True when something on this box already listens on `port` (any interface).
///
/// A raw bind without SO_REUSEADDR: std's bind sets SO_REUSEADDR, and BSD
/// kernels then let a wildcard bind succeed even when a specific-address
/// listener holds the port, which would miss real collisions.
pub fn port_in_use(port: u16) -> bool {
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
        if fd < 0 {
            return false;
        }
        let mut addr: libc::sockaddr_in = std::mem::zeroed();
        addr.sin_family = libc::AF_INET as libc::sa_family_t;
        addr.sin_port = port.to_be();
        addr.sin_addr = libc::in_addr { s_addr: 0 }; // INADDR_ANY
        #[cfg(any(
            target_os = "freebsd",
            target_os = "macos",
            target_os = "ios",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        ))]
        {
            addr.sin_len = std::mem::size_of::<libc::sockaddr_in>() as u8;
        }
        let bound = libc::bind(
            fd,
            &addr as *const libc::sockaddr_in as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
        );
        libc::close(fd);
        bound != 0
    }
}

/// Can this firewall open a TCP connection to `url` right now?
pub fn url_reachable(url: &str, timeout: Duration) -> Option<bool> {
    let (host, port) = url_host_port(url)?;
    use std::net::ToSocketAddrs;
    let mut reachable = false;
    for addr in (host, port).to_socket_addrs().ok()? {
        if TcpStream::connect_timeout(&addr, timeout).is_ok() {
            reachable = true;
            break;
        }
    }
    Some(reachable)
}

/// Recent error-ish lines from the local controller's server.log — a moved
/// or blocked port usually shows up here as a bind failure. The log lives
/// under the install dir (`<unifi_chdir>/logs/server.log`), not /var/db.
pub fn unifi_bind_errors(limit: usize) -> Vec<String> {
    unifi_bind_errors_in(&root(), limit)
}

fn unifi_bind_errors_in(base: &std::path::Path, limit: usize) -> Vec<String> {
    let service = detect_service_in(base).unwrap_or_else(|| "unifi".to_string());
    let log = install_dir_in(base, &service).join("logs/server.log");
    filter_bind_errors(&std::fs::read_to_string(log).unwrap_or_default(), limit)
}

pub fn filter_bind_errors(body: &str, limit: usize) -> Vec<String> {
    body.lines()
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains("already in use")
                || lower.contains("bind failed")
                || lower.contains("failed to bind")
                || lower.contains("address family not supported")
        })
        .map(|line| {
            let mut line = line.to_string();
            if line.len() > 200 {
                // Never split a multibyte character: truncate panics on a
                // non-boundary, and this runs outside the CLI panic guard.
                let cut = (0..=200).rev().find(|i| line.is_char_boundary(*i)).unwrap_or(0);
                line.truncate(cut);
            }
            line
        })
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .take(limit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ui_port_and_ignores_noise() {
        let body = "# comment\nis_setup_completed=true\nunifi.https.port=8445\nother.port=x\n";
        assert_eq!(parse_ui_port(body), Some(8445));
        assert_eq!(parse_ui_port("unifi.https.port=8443"), Some(8443));
        assert_eq!(parse_ui_port("unifi.https.port=none"), None);
        assert_eq!(parse_ui_port("# unifi.https.port=9"), None);
        assert_eq!(parse_ui_port(""), None);
    }

    #[test]
    fn reads_ui_port_from_missing_file() {
        assert_eq!(read_ui_port(std::path::Path::new("/nonexistent/x")), None);
    }

    #[test]
    fn splits_url_host_and_port() {
        assert_eq!(
            url_host_port("https://127.0.0.1:8445"),
            Some(("127.0.0.1".into(), 8445))
        );
        assert_eq!(
            url_host_port("https://unifi.example.lan:8443/site"),
            Some(("unifi.example.lan".into(), 8443))
        );
        assert_eq!(
            url_host_port("http://controller.lan"),
            Some(("controller.lan".into(), 80))
        );
        assert_eq!(url_host_port("https://"), None);
    }

    #[test]
    fn port_probe_reports_open_ports() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        assert!(port_in_use(port));
        // Ephemeral ports are unlikely to be taken; pick one we just freed.
        drop(listener);
        assert!(!port_in_use(port));
    }

    #[test]
    fn keeps_only_recent_bind_errors() {
        let body = "INFO ok\nERROR javax.net bind failed: Address already in use\nINFO fine\nWARN x bind failed y\n";
        let errors = filter_bind_errors(body, 10);
        assert_eq!(errors.len(), 2);
        assert!(errors[1].contains("WARN")); // file order: oldest first
        assert_eq!(filter_bind_errors(body, 1).len(), 1);
        assert!(filter_bind_errors("all quiet", 5).is_empty());
    }

    /// Unique throwaway tree, so tests never share state or the process env.
    fn fixture(name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "unifi-local-{}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst),
            name
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("fixture dir");
        dir
    }

    fn write(base: &std::path::Path, rel: &str, body: &str) {
        let path = base.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("parents");
        std::fs::write(path, body).expect("fixture file");
    }

    #[test]
    fn picks_the_first_installed_service_script() {
        let dir = fixture("service");
        write(&dir, "usr/local/etc/rc.d/unifi9", "#!/bin/sh\n");
        let found = detect_in(&dir);
        assert!(found.present);
        assert_eq!(found.service, "unifi9");

        let both = fixture("service-order");
        write(&both, "usr/local/etc/rc.d/unifi", "#!/bin/sh\n");
        write(&both, "usr/local/etc/rc.d/unifi9", "#!/bin/sh\n");
        assert_eq!(detect_in(&both).service, "unifi");
        assert!(!detect_in(&fixture("empty")).present);
    }

    #[test]
    fn install_dir_follows_unifi_chdir() {
        let dir = fixture("chdir");
        write(&dir, "usr/local/etc/rc.d/unifi",
              ": ${unifi_chdir=/opt/unifi}\nunifi_enable=\"YES\"\n");
        write(&dir, "opt/unifi/data/system.properties", "unifi.https.port=8445\n");
        let found = detect_in(&dir);
        assert_eq!(found.ui_port, Some(8445));
        assert_eq!(found.url.as_deref(), Some("https://127.0.0.1:8445"));
        assert_eq!(parse_chdir("unifi_chdir=\"/opt/x\"\n"), Some("/opt/x".to_string()));
        assert_eq!(parse_chdir("#!/bin/sh\n"), None);
    }

    #[test]
    fn boot_enable_comes_from_rc_conf_then_rc_conf_d() {
        let dir = fixture("boot");
        write(&dir, "usr/local/etc/rc.d/unifi", "#!/bin/sh\n");
        write(&dir, "etc/rc.conf", "unifi_enable=\"YES\"\n");
        assert_eq!(detect_in(&dir).boot_enabled, Some(true));
        write(&dir, "etc/rc.conf.d/unifi", "unifi_enable=\"NO\"\n");
        assert_eq!(detect_in(&dir).boot_enabled, Some(false));
        write(&dir, "etc/rc.conf.d/unifi", "unifi_enable=\"YES\"\n");
        assert_eq!(detect_in(&dir).boot_enabled, Some(true));
        assert_eq!(detect_in(&fixture("boot-unset")).boot_enabled, None);
    }

    #[test]
    fn bind_errors_come_from_the_install_dir() {
        let dir = fixture("bindlog");
        write(&dir, "usr/local/etc/rc.d/unifi", "#!/bin/sh\n");
        write(&dir, "usr/local/share/java/unifi/logs/server.log",
              "INFO ok\nERROR javax.net bind failed: Address already in use\n");
        let errors = unifi_bind_errors_in(&dir, 5);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("Address already in use"));
        // The old /var/db path is not where the port writes its log.
        write(&dir, "var/db/unifi/logs/server.log", "ERROR bind failed\n");
        assert_eq!(unifi_bind_errors_in(&dir, 5).len(), 1);
    }
}
