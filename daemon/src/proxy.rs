//! The reverse proxy itself: one client connection carries one request
//! (Connection: close on both hops) unless it is a WebSocket upgrade, which
//! is tunneled raw in both directions.

use crate::cidr::{client_allowed, IpNet};
use crate::config::ProxyConfig;
use crate::daemonize::epoch;
use crate::http::{
    build_head, header_get, normalize_target, parse_head, parse_status_line, read_chunked,
    read_head, split_request_line, HeadError, Headers, DROP_RESPONSE_HEADERS, HEALTH_PATH,
    HOP_BY_HOP,
};
use crate::rewrite::{sanitize_set_cookie, strip_frame_ancestors};
use crate::tls;
use crate::upstream::Upstream;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::http::{stream_chunked, MAX_BODY};

/// Any side of a connection, TLS or plain.
pub trait StreamIo: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> StreamIo for T {}
pub type Stream = Box<dyn StreamIo>;
type Client = BufReader<Stream>;

/// Seconds a WebSocket tunnel may stay silent before both sides are torn
/// down. The console's live updates keep real tunnels busy, while dead
/// half-open ones would otherwise hold sockets until the daemon restarts.
const TUNNEL_IDLE_SECS: u64 = 30 * 60;

/// A failure that ends a client connection: either quietly (peer hung up)
/// or with a plain JSON error response.
enum Fail {
    Silent,
    Http(u16, String),
}

pub struct ProxyServer {
    upstream: Upstream,
    acceptor: Option<TlsAcceptor>,
    connector: Option<TlsConnector>,
    cidrs: Vec<IpNet>,
}

impl ProxyServer {
    pub fn new(config: &ProxyConfig) -> Result<ProxyServer, String> {
        if config.port == 0 {
            return Err("port must be between 1 and 65535".to_string());
        }
        let upstream = Upstream::parse(config.upstream.trim())?;
        let acceptor = if !config.cert.is_empty() && !config.key.is_empty() {
            Some(tls::server_acceptor(&config.cert, &config.key)?)
        } else if config.allow_plain {
            None
        } else {
            return Err("proxy needs a certificate and key; set cert and key in the plugin settings or enable allow_plain for a lab".to_string());
        };
        let connector = if upstream.scheme == "https" {
            Some(tls::client_connector(config.verify_upstream)?)
        } else {
            None
        };
        let entries = &config.allow_cidrs;
        let cidrs: Vec<IpNet> = entries
            .iter()
            .filter_map(|entry| IpNet::parse(entry))
            .collect();
        if !entries.is_empty() && cidrs.is_empty() {
            // The allowlist is the only access control here: a typo must
            // not silently disable it (fail closed).
            return Err(
                "allow_cidrs entries are all invalid; fix them in the plugin settings".to_string(),
            );
        }
        Ok(ProxyServer {
            upstream,
            acceptor,
            connector,
            cidrs,
        })
    }

    /// Bind the listen socket up front, before daemonizing, so `start` can
    /// report real readiness (and real failures) to configd.
    pub fn bind(&self, listen: &str, port: u16) -> Result<std::net::TcpListener, String> {
        let listener = std::net::TcpListener::bind((listen, port))
            .map_err(|error| format!("cannot listen on {}:{}: {}", listen, port, error))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("cannot make the listener non-blocking: {}", error))?;
        Ok(listener)
    }

    /// Accept loop; each connection is handled on its own task.
    pub async fn run(self: Arc<Self>, listener: tokio::net::TcpListener) -> Result<(), String> {
        eprintln!(
            "unifi-proxy: listening on {} -> {}",
            listener
                .local_addr()
                .map(|addr| addr.to_string())
                .unwrap_or_else(|_| "unknown".to_string()),
            self.upstream.origin
        );
        loop {
            let (stream, peer) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(_) => {
                    // Descriptor exhaustion would otherwise spin a core.
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    continue;
                }
            };
            let server = Arc::clone(&self);
            let peer_ip = peer.ip().to_string();
            tokio::spawn(async move {
                if !client_allowed(&peer_ip, &server.cidrs) {
                    eprintln!("unifi-proxy: rejected {} (not in allow_cidrs)", peer_ip);
                    return;
                }
                server.handle(stream).await;
            });
        }
    }

    async fn handle(&self, stream: TcpStream) {
        // A client that opens TLS and stalls must not pin a task forever.
        let mut client = match &self.acceptor {
            Some(acceptor) => {
                let accepted = match tokio::time::timeout(
                    std::time::Duration::from_secs(15),
                    acceptor.accept(stream),
                )
                .await
                {
                    Ok(Ok(tls_stream)) => tls_stream,
                    Ok(Err(error)) => {
                        eprintln!("unifi-proxy: TLS handshake failed: {}", error);
                        return;
                    }
                    Err(_) => {
                        eprintln!("unifi-proxy: TLS handshake timed out");
                        return;
                    }
                };
                BufReader::new(Box::new(accepted) as Stream)
            }
            None => BufReader::new(Box::new(stream) as Stream),
        };
        match self.serve(&mut client).await {
            Ok(()) | Err(Fail::Silent) => {}
            Err(Fail::Http(status, message)) => {
                eprintln!("unifi-proxy: {}", message);
                write_plain_error(&mut client, status, &message).await;
            }
        }
    }

    async fn serve(&self, client: &mut Client) -> Result<(), Fail> {
        let raw = match tokio::time::timeout(std::time::Duration::from_secs(30), read_head(client))
            .await
        {
            Ok(Ok(raw)) => raw,
            Ok(Err(HeadError::TooLarge)) => {
                return Err(Fail::Http(431, "request head too large".to_string()));
            }
            Ok(Err(_)) => return Err(Fail::Silent),
            Err(_) => return Err(Fail::Silent), // head read timed out
        };
        let (start, headers) = parse_head(&raw).map_err(|message| Fail::Http(400, message))?;
        let (method, raw_target, version) =
            split_request_line(&start).map_err(|message| Fail::Http(400, message))?;

        if raw_target.split('?').next().unwrap_or("") == HEALTH_PATH {
            return self.answer_health(client).await;
        }

        let target = normalize_target(&raw_target);
        // Framing validation before a body byte is read. Transfer-Encoding
        // plus Content-Length is ambiguous (request smuggling), and only a
        // single chunked TE is understood. Token matching is case-insensitive
        // because `Chunked` is legal.
        let has_te = headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case(b"transfer-encoding"));
        let has_cl = headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case(b"content-length"));
        let te_chunked = crate::http::header_has_token(&headers, b"transfer-encoding", "chunked");
        if has_te && !te_chunked {
            return Err(Fail::Http(400, "unsupported Transfer-Encoding".to_string()));
        }
        if has_te && has_cl {
            return Err(Fail::Http(
                400,
                "Transfer-Encoding and Content-Length together".to_string(),
            ));
        }
        let expects_continue =
            crate::http::header_has_token(&headers, b"expect", "100-continue");
        if expects_continue {
            client
                .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
                .await
                .map_err(|_| Fail::Silent)?;
            client.flush().await.map_err(|_| Fail::Silent)?;
        }
        let request_body = read_request_body(client, &headers).await?;

        // Rebuild the request head for the controller.
        let wants_upgrade = header_get(&headers, "upgrade")
            .map(|value| value.eq_ignore_ascii_case(b"websocket"))
            .unwrap_or(false);
        if !te_chunked {
            let lengths: Vec<&[u8]> = headers
                .iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case(b"content-length"))
                .map(|(_, value)| value.as_slice())
                .collect();
            let first = lengths.first().copied().unwrap_or(b"");
            if lengths.iter().any(|value| *value != first) {
                return Err(Fail::Http(
                    400,
                    "conflicting Content-Length headers".to_string(),
                ));
            }
        }
        let mut upstream_headers: Headers = Vec::new();
        for (name, value) in &headers {
            let lowered = name.to_ascii_lowercase();
            if lowered == b"host" || lowered == b"connection" || lowered == b"keep-alive" {
                continue;
            }
            // With chunked transfer-encoding the Content-Length header must
            // not be forwarded (RFC 7230 framing conflict).
            if te_chunked && lowered == b"content-length" {
                continue;
            }
            if lowered == b"expect" {
                continue; // already answered locally
            }
            let keep_for_upgrade =
                wants_upgrade && (lowered == b"upgrade" || lowered == b"connection");
            if !keep_for_upgrade && HOP_BY_HOP.contains(&lowered.as_slice()) {
                continue;
            }
            let mut value = value.clone();
            if lowered == b"origin" {
                value = self.upstream.origin.clone().into_bytes();
            } else if lowered == b"referer" {
                value = rewrite_referer(&value, &self.upstream.origin);
            }
            upstream_headers.push((name.clone(), value));
        }
        // Content-Length survives: the body is forwarded byte-identical, so
        // the controller still learns its size (the Python proxy dropped it,
        // which broke every POST with a body).
        upstream_headers.insert(
            0,
            (b"Host".to_vec(), self.upstream.host_header().into_bytes()),
        );
        upstream_headers.push((
            b"Connection".to_vec(),
            if wants_upgrade {
                b"Upgrade".to_vec()
            } else {
                b"close".to_vec()
            },
        ));
        let upstream_target = format!("{}{}", self.upstream.path, target);
        let mut upstream = self.connect_upstream().await?;
        upstream
            .write_all(
                build_head(
                    &format!("{} {} {}", method, upstream_target, version),
                    &upstream_headers,
                )
                .as_slice(),
            )
            .await
            .map_err(controller_closed)?;
        if !request_body.is_empty() {
            upstream
                .write_all(&request_body)
                .await
                .map_err(controller_closed)?;
        }
        upstream.flush().await.map_err(controller_closed)?;

        let (status_line, response_headers, status) =
            self.read_upstream_head(&mut upstream).await?;

        let out = rewrite_response(&response_headers, &self.upstream.origin, status);
        client
            .write_all(build_head(&status_line, &out).as_slice())
            .await
            .map_err(|_| Fail::Silent)?;
        client.flush().await.map_err(|_| Fail::Silent)?;

        if status == 101 {
            // Raw tunnel from here on; BufReader hands back any bytes that
            // arrived together with the 101 head. Each direction carries an
            // idle timeout: the UniFi console keeps its WebSocket open for
            // live updates, and a half-open tunnel (laptop asleep, browser
            // gone) would otherwise hold both sockets until the daemon
            // restarts. A WebSocket never reuses the socket afterwards, so
            // the first side to finish drops the whole tunnel.
            let idle = std::time::Duration::from_secs(TUNNEL_IDLE_SECS);
            let (mut client_read, mut client_write) = tokio::io::split(&mut *client);
            let (mut upstream_read, mut upstream_write) = tokio::io::split(&mut upstream);
            tokio::select! {
                _ = tunnel_direction(&mut client_read, &mut upstream_write, idle) => {}
                _ = tunnel_direction(&mut upstream_read, &mut client_write, idle) => {}
            }
            return Ok(());
        }
        if method == "HEAD" {
            // The body length lives in the headers only.
            return Ok(());
        }
        forward_body(client, &mut upstream, &response_headers, status).await
    }

    /// Read the upstream response head, waiting out interim 1xx responses
    /// (e.g. a controller emitting 100 Continue) until the real one lands.
    async fn read_upstream_head(
        &self,
        upstream: &mut Client,
    ) -> Result<(String, Headers, u16), Fail> {
        let deadline = std::time::Duration::from_secs(60);
        loop {
            let response_raw = match tokio::time::timeout(deadline, read_head(upstream)).await {
                Ok(Ok(raw)) => raw,
                Ok(Err(HeadError::TooLarge)) => {
                    return Err(Fail::Http(
                        502,
                        "controller response head too large".to_string(),
                    ));
                }
                Ok(Err(_)) => {
                    return Err(Fail::Http(
                        502,
                        "controller closed the connection".to_string(),
                    ));
                }
                Err(_) => {
                    return Err(Fail::Http(504, "controller response timed out".to_string()));
                }
            };
            let (status_line, response_headers) =
                parse_head(&response_raw).map_err(|message| Fail::Http(502, message))?;
            let status =
                parse_status_line(&status_line).map_err(|message| Fail::Http(502, message))?;
            if status < 200 && status != 101 {
                // Interim response (100 Continue and friends); the real one
                // follows. 101 is final — it switches protocols.
                continue;
            }
            return Ok((status_line, response_headers, status));
        }
    }

    async fn answer_health(&self, client: &mut Client) -> Result<(), Fail> {
        let body = serde_json::to_vec(&serde_json::json!({
            "ok": true,
            "upstream": self.upstream.origin,
            "pid": std::process::id(),
            "time": epoch(),
        }))
        .unwrap_or_default();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
             Cache-Control: no-store\r\nContent-Length: {}\r\n\
             Connection: close\r\nX-Frame-Options: DENY\r\n\r\n",
            body.len()
        );
        client
            .write_all(head.as_bytes())
            .await
            .map_err(|_| Fail::Silent)?;
        client.write_all(&body).await.map_err(|_| Fail::Silent)?;
        Ok(())
    }

    async fn connect_upstream(&self) -> Result<Client, Fail> {
        // A hung controller must not hold client connections open forever.
        let tcp = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            TcpStream::connect((self.upstream.host.as_str(), self.upstream.port)),
        )
        .await
        .map_err(|_| Fail::Http(502, "controller connection timed out".to_string()))?
        .map_err(|error| Fail::Http(502, format!("controller unreachable: {}", error)))?;
        if let Some(connector) = &self.connector {
            let name = tls::server_name(&self.upstream.host)
                .map_err(|message| Fail::Http(502, message))?;
            // Same reasoning as the TCP connect above: a stalled TLS
            // handshake must not hold the client connection forever.
            let stream = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                connector.connect(name, tcp),
            )
            .await
            .map_err(|_| Fail::Http(502, "controller TLS handshake timed out".to_string()))?
            .map_err(|error| Fail::Http(502, format!("controller TLS failed: {}", error)))?;
            Ok(BufReader::new(Box::new(stream) as Stream))
        } else {
            Ok(BufReader::new(Box::new(tcp) as Stream))
        }
    }
}

fn controller_closed(error: std::io::Error) -> Fail {
    eprintln!("unifi-proxy: upstream io error: {}", error);
    Fail::Http(502, "controller closed the connection".to_string())
}

/// Drop framing restrictions, rebind cookies, shorten same-origin redirects.
fn rewrite_response(headers: &Headers, origin: &str, status: u16) -> Headers {
    let mut out: Headers = Vec::new();
    for (name, value) in headers {
        let lowered = name.to_ascii_lowercase();
        if DROP_RESPONSE_HEADERS.contains(&lowered.as_slice()) {
            if lowered == b"content-security-policy"
                || lowered == b"content-security-policy-report-only"
            {
                if let Some(stripped) = strip_frame_ancestors(value) {
                    out.push((name.clone(), stripped));
                }
            }
            continue;
        }
        if lowered == b"set-cookie" {
            out.push((name.clone(), sanitize_set_cookie(value)));
            continue;
        }
        if lowered == b"location" && value.starts_with(origin.as_bytes()) {
            let rest = &value[origin.len()..];
            out.push((
                name.clone(),
                if rest.is_empty() {
                    b"/".to_vec()
                } else {
                    rest.to_vec()
                },
            ));
            continue;
        }
        if lowered == b"connection" || lowered == b"keep-alive" {
            continue;
        }
        out.push((name.clone(), value.clone()));
    }
    if status == 101 {
        // RFC 6455: the 101 response must carry Connection: Upgrade or
        // browser clients reject the handshake.
        out.push((b"Connection".to_vec(), b"Upgrade".to_vec()));
    } else {
        out.push((b"Connection".to_vec(), b"close".to_vec()));
    }
    out
}

/// Rewrite Referer onto the controller origin, keeping path and query.
fn rewrite_referer(value: &[u8], origin: &str) -> Vec<u8> {
    let text = String::from_utf8_lossy(value);
    let rest = match text.find("://") {
        Some(index) => {
            let after = &text[index + 3..];
            match after.find('/') {
                Some(slash) => &after[slash..],
                None => "/",
            }
        }
        None => "/",
    };
    let mut out = origin.as_bytes().to_vec();
    out.extend_from_slice(rest.as_bytes());
    out
}

/// Copy one tunnel direction, giving up when `idle` passes with nothing to
/// read. Returns true on idle timeout, false on EOF or error.
async fn tunnel_direction(
    mut read: impl AsyncRead + Unpin,
    mut write: impl AsyncWrite + Unpin,
    idle: std::time::Duration,
) -> bool {
    let mut buf = [0u8; 16384];
    loop {
        match tokio::time::timeout(idle, read.read(&mut buf)).await {
            Ok(Ok(0)) | Ok(Err(_)) => return false,
            Err(_) => return true,
            Ok(Ok(n)) => {
                if write.write_all(&buf[..n]).await.is_err() {
                    return false;
                }
            }
        }
    }
}

async fn read_request_body(reader: &mut Client, headers: &Headers) -> Result<Vec<u8>, Fail> {
    if crate::http::header_has_token(headers, b"transfer-encoding", "chunked") {
        return read_chunked(reader)
            .await
            // The client sent the malformed body; the gateway did not fail.
            .map_err(|message| Fail::Http(400, message));
    }
    if let Some(length) = header_get(headers, "content-length") {
        let parsed: usize = std::str::from_utf8(length)
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .ok_or_else(|| {
                Fail::Http(
                    502,
                    format!("bad content-length {:?}", String::from_utf8_lossy(length)),
                )
            })?;
        if parsed > MAX_BODY {
            return Err(Fail::Http(413, "request body too large".to_string()));
        }
        let mut body = vec![0u8; parsed];
        reader
            .read_exact(&mut body)
            .await
            .map_err(|_| Fail::Silent)?;
        return Ok(body);
    }
    Ok(Vec::new())
}

/// Copy the response body to the client, honouring the framing headers.
async fn forward_body(
    client: &mut Client,
    upstream: &mut Client,
    headers: &Headers,
    status: u16,
) -> Result<(), Fail> {
    if status == 204 || status == 304 || (100..200).contains(&status) {
        return Ok(());
    }
    if crate::http::header_has_token(headers, b"transfer-encoding", "chunked") {
        // Stream chunk-by-chunk; the response head is already committed, so
        // a mid-body failure can only close the connection, not 502 into
        // the middle of an open chunked stream.
        let _ = stream_chunked(upstream, client).await;
        return Ok(());
    }
    if let Some(length) = header_get(headers, "content-length") {
        let remaining = std::str::from_utf8(length)
            .ok()
            .and_then(|text| text.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let mut chunk = [0u8; 65536];
        let mut left = remaining;
        while left > 0 {
            let want = left.min(chunk.len());
            let read = match upstream.read(&mut chunk[..want]).await {
                Ok(read) if read > 0 => read,
                _ => return Ok(()),
            };
            client
                .write_all(&chunk[..read])
                .await
                .map_err(|_| Fail::Silent)?;
            left -= read;
        }
        return Ok(());
    }
    let mut chunk = [0u8; 65536];
    loop {
        let read = match upstream.read(&mut chunk).await {
            Ok(read) if read > 0 => read,
            _ => return Ok(()),
        };
        client
            .write_all(&chunk[..read])
            .await
            .map_err(|_| Fail::Silent)?;
    }
}

/// JSON error response shaped like the Python proxy's.
async fn write_plain_error(client: &mut Client, status: u16, message: &str) {
    let body = serde_json::json!({ "error": message }).to_string();
    let head = format!(
        "HTTP/1.1 {} Error\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        status,
        body.len()
    );
    let _ = client.write_all(head.as_bytes()).await;
    let _ = client.write_all(body.as_bytes()).await;
    let _ = client.flush().await;
}

#[cfg(test)]
mod tests {
    use super::tunnel_direction;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn forwards_until_eof() {
        let (mut feed, read_half) = tokio::io::duplex(64);
        let (write_half, mut probe) = tokio::io::duplex(64);
        feed.write_all(b"ping").await.unwrap();
        drop(feed); // half-close so EOF follows the payload
        let timed_out = tunnel_direction(read_half, write_half, Duration::from_secs(5)).await;
        assert!(!timed_out, "EOF is not an idle timeout");
        let mut got = Vec::new();
        probe.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, b"ping");
    }

    #[tokio::test]
    async fn idle_side_times_out() {
        let (_feed, read_half) = tokio::io::duplex(64);
        let (write_half, mut _probe) = tokio::io::duplex(64);
        let timed_out = tunnel_direction(read_half, write_half, Duration::from_millis(50)).await;
        assert!(timed_out, "expected the idle timeout to fire");
    }
}
