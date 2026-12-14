//! The reverse proxy itself: one client connection carries one request
//! (Connection: close on both hops) unless it is a WebSocket upgrade, which
//! is tunneled raw in both directions.

use crate::cidr::{client_allowed, IpNet};
use crate::config::ProxyConfig;
use crate::daemonize::epoch;
use crate::http::{
    build_head, header_get, normalize_target, parse_head, parse_status_line, read_chunked,
    read_head, split_request_line, HeadError, Headers, DROP_RESPONSE_HEADERS, HOP_BY_HOP,
    HEALTH_PATH,
};
use crate::rewrite::{sanitize_set_cookie, strip_frame_ancestors};
use crate::tls;
use crate::upstream::Upstream;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};

/// Any side of a connection, TLS or plain.
pub trait StreamIo: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> StreamIo for T {}
pub type Stream = Box<dyn StreamIo>;
type Client = BufReader<Stream>;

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
        let cidrs = config
            .allow_cidrs
            .iter()
            .filter_map(|entry| IpNet::parse(entry))
            .collect();
        Ok(ProxyServer {
            upstream,
            acceptor,
            connector,
            cidrs,
        })
    }

    /// Accept loop; each connection is handled on its own task.
    pub async fn run(self: Arc<Self>, listen: String, port: u16) -> Result<(), String> {
        let listener = tokio::net::TcpListener::bind((listen.as_str(), port))
            .await
            .map_err(|error| format!("cannot listen on {}:{}: {}", listen, port, error))?;
        eprintln!(
            "unifi-proxy: listening on {}:{} -> {}",
            listen, port, self.upstream.origin
        );
        loop {
            let (stream, peer) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(_) => continue,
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
        let mut client = match &self.acceptor {
            Some(acceptor) => match acceptor.accept(stream).await {
                Ok(tls_stream) => BufReader::new(Box::new(tls_stream) as Stream),
                Err(error) => {
                    eprintln!("unifi-proxy: TLS handshake failed: {}", error);
                    return;
                }
            },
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
        let raw = read_head(client).await.map_err(|error| match error {
            HeadError::TooLarge => Fail::Http(431, "request head too large".to_string()),
            HeadError::Closed | HeadError::Io(_) => Fail::Silent,
        })?;
        let (start, headers) =
            parse_head(&raw).map_err(|message| Fail::Http(400, message))?;
        let (method, raw_target, version) =
            split_request_line(&start).map_err(|message| Fail::Http(400, message))?;

        if raw_target.split('?').next().unwrap_or("") == HEALTH_PATH {
            return self.answer_health(client).await;
        }

        let target = normalize_target(&raw_target);
        let request_body = read_request_body(client, &headers).await?;

        // Rebuild the request head for the controller.
        let wants_upgrade = header_get(&headers, "upgrade")
            .map(|value| value.eq_ignore_ascii_case(b"websocket"))
            .unwrap_or(false);
        let mut upstream_headers: Headers = Vec::new();
        for (name, value) in &headers {
            let lowered = name.to_ascii_lowercase();
            if lowered == b"host" || lowered == b"connection" || lowered == b"keep-alive" {
                continue;
            }
            let keep_for_upgrade = wants_upgrade
                && (lowered == b"upgrade" || lowered == b"connection");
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

        let response_raw = read_head(&mut upstream).await.map_err(|error| match error {
            HeadError::TooLarge => {
                Fail::Http(502, "controller response head too large".to_string())
            }
            HeadError::Closed | HeadError::Io(_) => {
                Fail::Http(502, "controller closed the connection".to_string())
            }
        })?;
        let (status_line, response_headers) =
            parse_head(&response_raw).map_err(|message| Fail::Http(502, message))?;
        let status = parse_status_line(&status_line)
            .map_err(|message| Fail::Http(502, message))?;

        let out = rewrite_response(&response_headers, &self.upstream.origin, status);
        client
            .write_all(build_head(&status_line, &out).as_slice())
            .await
            .map_err(|_| Fail::Silent)?;
        client.flush().await.map_err(|_| Fail::Silent)?;

        if status == 101 {
            // Raw tunnel from here on; BufReader hands back any bytes that
            // arrived together with the 101 head.
            let _ = tokio::io::copy_bidirectional(client, &mut upstream).await;
            return Ok(());
        }
        forward_body(client, &mut upstream, &response_headers, status).await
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
            let stream = connector
                .connect(name, tcp)
                .await
                .map_err(|error| {
                    Fail::Http(502, format!("controller TLS failed: {}", error))
                })?;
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
            if lowered == b"content-security-policy" {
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
    if status != 101 {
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

async fn read_request_body(reader: &mut Client, headers: &Headers) -> Result<Vec<u8>, Fail> {
    let encoding = header_get(headers, "transfer-encoding").unwrap_or(b"");
    if encoding.to_ascii_lowercase().starts_with(b"chunked") {
        return read_chunked(reader)
            .await
            .map_err(|message| Fail::Http(502, message));
    }
    if let Some(length) = header_get(headers, "content-length") {
        let parsed: usize = std::str::from_utf8(length)
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .ok_or_else(|| {
                Fail::Http(502, format!("bad content-length {:?}", String::from_utf8_lossy(length)))
            })?;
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
    let encoding = header_get(headers, "transfer-encoding").unwrap_or(b"");
    if encoding.to_ascii_lowercase().starts_with(b"chunked") {
        let data = read_chunked(upstream)
            .await
            .map_err(|message| Fail::Http(502, message))?;
        client
            .write_all(&data)
            .await
            .map_err(|_| Fail::Silent)?;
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
