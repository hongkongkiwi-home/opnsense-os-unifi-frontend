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
    /// Port from unifi.https.port (defaults to 8443).
    pub ui_port: Option<u16>,
    /// Where the local controller UI listens, e.g. https://127.0.0.1:8445.
    pub url: Option<String>,
}

/// Detect a locally installed UniFi controller and the port its UI uses.
pub fn detect_local_controller() -> LocalController {
    let present = root()
        .join("usr/local/etc/rc.d/unifi")
        .is_file();
    let props = root().join("usr/local/share/java/unifi/data/system.properties");
    let ui_port = read_ui_port(&props);
    let url = ui_port.map(|port| format!("https://127.0.0.1:{}", port));
    LocalController {
        present,
        service: "unifi".to_string(),
        ui_port,
        url,
    }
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
        let addr = libc::sockaddr_in {
            sin_family: libc::AF_INET as libc::sa_family_t,
            sin_port: port.to_be(),
            sin_addr: libc::in_addr { s_addr: 0 }, // INADDR_ANY
            sin_zero: [0; 8],
            sin_len: std::mem::size_of::<libc::sockaddr_in>() as u8,
        };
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
/// or blocked port usually shows up here as a bind failure.
pub fn unifi_bind_errors(limit: usize) -> Vec<String> {
    let log = root().join("var/db/unifi/logs/server.log");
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
                line.truncate(200);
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
}
