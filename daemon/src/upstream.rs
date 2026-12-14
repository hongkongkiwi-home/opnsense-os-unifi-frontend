//! The controller the proxy forwards to. Only absolute http(s) URLs are
//! accepted; the path prefix is prepended to every proxied target.

#[derive(Debug, Clone)]
pub struct Upstream {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub origin: String,
    pub path: String,
}

impl Upstream {
    pub fn parse(url: &str) -> Result<Upstream, String> {
        let (scheme, rest) = url
            .split_once("://")
            .ok_or_else(|| "upstream must be an absolute http(s) URL".to_string())?;
        if scheme != "http" && scheme != "https" {
            return Err("upstream must be an absolute http(s) URL".to_string());
        }
        if rest.contains('?') || rest.contains('#') {
            // A query or fragment would be prepended to every proxied
            // target, corrupting each request.
            return Err("upstream URL must not contain a query or fragment".to_string());
        }
        let (authority, path) = match rest.find('/') {
            Some(index) => (
                &rest[..index],
                rest[index..].trim_end_matches('/').to_string(),
            ),
            None => (rest, String::new()),
        };
        if authority.is_empty() || authority.contains('@') {
            return Err("upstream must be a bare http(s) host[:port]".to_string());
        }
        let (host, port) = split_authority(authority, scheme)?;
        let origin = format!("{}://{}", scheme, authority);
        Ok(Upstream {
            scheme: scheme.to_string(),
            host: host.to_string(),
            port,
            origin,
            path,
        })
    }

    /// Host header for the upstream request; a non-default port must appear.
    pub fn host_header(&self) -> String {
        let default_port = if self.scheme == "http" { 80 } else { 443 };
        let host = if self.host.contains(':') {
            // Bare IPv6 address; re-bracket it for the header.
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port != default_port {
            format!("{}:{}", host, self.port)
        } else {
            host
        }
    }
}

/// Split `host[:port]`, honouring `[v6]:port` brackets, applying scheme
/// defaults, and keeping IPv6 hosts bracket-free for `TcpStream::connect`.
fn split_authority(authority: &str, scheme: &str) -> Result<(String, u16), String> {
    let default_port = if scheme == "http" { 80 } else { 443 };
    if let Some(rest) = authority.strip_prefix('[') {
        let close = rest
            .find(']')
            .ok_or_else(|| format!("bad upstream authority: {}", authority))?;
        let host = &rest[..close];
        let port = rest[close + 1..]
            .strip_prefix(':')
            .map(|port| port.parse::<u16>().map_err(|_| "bad port".to_string()))
            .transpose()?;
        return Ok((host.to_string(), port.unwrap_or(default_port)));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) => {
            let port: u16 = port
                .parse()
                .map_err(|_| format!("bad upstream port in {}", authority))?;
            Ok((host.to_string(), port))
        }
        None => Ok((authority.to_string(), default_port)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_host_port_and_path() {
        let upstream = Upstream::parse("https://unifi.lan:8443/proxy/network").unwrap();
        assert_eq!(upstream.origin, "https://unifi.lan:8443");
        assert_eq!(upstream.path, "/proxy/network");
        assert_eq!(upstream.host_header(), "unifi.lan:8443");
    }

    #[test]
    fn default_ports_stay_out_of_the_host_header() {
        let plain = Upstream::parse("https://unifi.lan").unwrap();
        assert_eq!(plain.port, 443);
        assert_eq!(plain.host_header(), "unifi.lan");
        let http = Upstream::parse("http://unifi.lan").unwrap();
        assert_eq!(http.port, 80);
    }

    #[test]
    fn non_default_port_is_appended() {
        let upstream = Upstream::parse("https://10.0.0.1:8443").unwrap();
        assert_eq!(upstream.host_header(), "10.0.0.1:8443");
    }

    #[test]
    fn ipv6_brackets_are_handled() {
        let upstream = Upstream::parse("https://[2001:db8::1]:8443").unwrap();
        assert_eq!(upstream.host, "2001:db8::1");
        assert_eq!(upstream.host_header(), "[2001:db8::1]:8443");
    }

    #[test]
    fn bare_hosts_are_rejected() {
        assert!(Upstream::parse("unifi.lan:8443").is_err());
        assert!(Upstream::parse("ftp://unifi.lan").is_err());
    }
}
