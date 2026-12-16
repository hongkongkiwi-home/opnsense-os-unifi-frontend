//! Blocking HTTP/1.1 client for the controller API: std TCP plus rustls,
//! one connection per request (the Python helper used http.client the same
//! way). Handles Content-Length, chunked and close-delimited bodies, caps
//! reads at MAX_BODY and keeps every Set-Cookie header for the session
//! store.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{ServerCertVerified, HandshakeSignatureValid};
// default_provider is deprecated upstream but is the same ring provider the
// proxy daemon uses; keep one provider across the workspace.
#[allow(deprecated)]
use rustls::crypto::ring::default_provider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, StreamOwned};

use serde_json::Value;

use crate::{parse_url, MAX_BODY, USER_AGENT, UnifiError};

/// Response headers beyond this are rejected: a peer must not grow our
/// buffer without bound by never sending the blank line.
const MAX_HEADER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub set_cookies: Vec<String>,
}

impl Response {
    /// Case-insensitive header lookup, last value wins like the Python dict.
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers.iter().rev()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.as_str())
    }

    /// Parse the body as JSON; an empty body is `{}` like the Python helper.
    /// serde_json rejects bare NaN/Infinity the same way the Python helper's
    /// parse_constant hook did.
    pub fn json(&self) -> Result<Value, UnifiError> {
        if self.body.is_empty() {
            return Ok(Value::Object(Default::default()));
        }
        serde_json::from_slice(&self.body).map_err(|error| {
            UnifiError::with_status(
                format!("controller returned invalid JSON: {}", error),
                self.status,
            )
        })
    }
}

pub struct Request<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    pub verify_tls: bool,
}

impl<'a> Request<'a> {
    pub fn new(method: &'a str, url: &'a str) -> Self {
        Request {
            method,
            url,
            headers: Vec::new(),
            body: None,
            timeout: Duration::from_secs(20),
            verify_tls: true,
        }
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }

    pub fn body(mut self, body: Vec<u8>) -> Self {
        self.body = Some(body);
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn verify_tls(mut self, verify: bool) -> Self {
        self.verify_tls = verify;
        self
    }

    pub fn send(self) -> Result<Response, UnifiError> {
        let parsed = parse_url(self.url).ok_or_else(|| {
            UnifiError::new(format!("refusing to request {:?}", self.url))
        })?;
        let host = parsed.host.clone();
        let addrs: Vec<std::net::SocketAddr> = (host.as_str(), parsed.port)
            .to_socket_addrs()
            .map_err(|error| UnifiError::new(format!("cannot reach {}: {}", host, error)))?
            .collect();

        fn connect_one(addrs: &[std::net::SocketAddr], timeout: Duration) -> Result<TcpStream, UnifiError> {
            let mut last = UnifiError::new("cannot reach controller");
            for address in addrs {
                match TcpStream::connect_timeout(address, timeout) {
                    Ok(stream) => return Ok(stream),
                    Err(error) => {
                        last = UnifiError::new(format!("cannot reach controller: {}", error));
                    }
                }
            }
            Err(last)
        }

        let tcp = connect_one(&addrs, self.timeout)?;
        tcp.set_read_timeout(Some(self.timeout)).map_err(|error| UnifiError::new(format!("cannot reach controller: {}", error)))?;
        tcp.set_write_timeout(Some(self.timeout)).map_err(|error| UnifiError::new(format!("cannot reach controller: {}", error)))?;

        // Write the request, then read the response, over plain TCP or TLS.
        let outcome = match parsed.scheme.as_str() {
            "https" => {
                let config = tls_config(self.verify_tls)?;
                let server_name = ServerName::try_from(host.clone())
                    .map_err(|error| UnifiError::new(format!("TLS error talking to {}: {:?}", host, error)))?;
                let connection = ClientConnection::new(Arc::new(config), server_name)
                    .map_err(|error| UnifiError::new(format!("TLS error talking to {}: {:?}", host, error)))?;
                let mut stream = StreamOwned::new(connection, tcp);
                exchange(&mut stream, &parsed, &self).map_err(|error| map_transport(error))
            }
            _ => {
                let mut stream = tcp;
                exchange(&mut stream, &parsed, &self).map_err(|error| map_transport(error))
            }
        };
        outcome
    }
}

fn map_transport(error: std::io::Error) -> UnifiError {
    // RemoteDisconnected and friends: the controller dropped the connection
    // mid-exchange; that is transport, not a crash.
    UnifiError::new(format!("controller closed the connection ({})", error))
}

fn exchange<S: Read + Write>(
    stream: &mut S,
    parsed: &crate::ParsedUrl,
    request: &Request<'_>,
) -> Result<Response, std::io::Error> {
    let host = &parsed.host;
    let mut raw = Vec::new();
    let target = match &parsed.query {
        Some(query) => format!("{}?{}", parsed.path, query),
        None => parsed.path.clone(),
    };
    // Never write control characters into the request line or a header: a
    // CR/LF there smuggles a second request (the raw path and configured
    // URLs are the only ways one could get here).
    if request.method.chars().any(|c| c.is_ascii_control() || c.is_whitespace())
        || target.chars().any(char::is_control)
        || request.headers.iter().any(|(name, value)| {
            name.chars().any(char::is_control) || value.chars().any(char::is_control)
        })
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "request contains control characters",
        ));
    }
    let default_port = if parsed.scheme == "https" { 443 } else { 80 };
    let host_header = if parsed.port == default_port {
        host.clone()
    } else {
        format!("{}:{}", host, parsed.port)
    };
    raw.extend_from_slice(format!("{} {} HTTP/1.1\r\n", request.method, target).as_bytes());
    raw.extend_from_slice(format!("Host: {}\r\n", host_header).as_bytes());
    raw.extend_from_slice(format!("User-Agent: {}\r\n", USER_AGENT).as_bytes());
    raw.extend_from_slice(b"Accept: application/json\r\n");
    raw.extend_from_slice(b"Connection: close\r\n");
    if request.body.is_some() {
        raw.extend_from_slice(b"Content-Type: application/json\r\n");
    }
    for (name, value) in &request.headers {
        raw.extend_from_slice(format!("{}: {}\r\n", name, value).as_bytes());
    }
    if let Some(body) = &request.body {
        raw.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    }
    raw.extend_from_slice(b"\r\n");
    if let Some(body) = &request.body {
        raw.extend_from_slice(body);
    }
    stream.write_all(&raw)?;
    stream.flush()?;
    read_response(stream)
}

fn tls_config(verify: bool) -> Result<ClientConfig, UnifiError> {
    #[allow(deprecated)]
    fn provider() -> Arc<rustls::crypto::CryptoProvider> {
        Arc::new(default_provider())
    }
    let provider = provider();
    const PROTOCOL_VERSIONS: &[&rustls::SupportedProtocolVersion] =
        &[&rustls::version::TLS12, &rustls::version::TLS13];
    if verify {
        let mut roots = RootCertStore::empty();
        for cert in rustls_native_certs::load_native_certs().certs {
            let _ = roots.add(cert);
        }
        Ok(ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(PROTOCOL_VERSIONS)
            .map_err(|error| UnifiError::new(format!("TLS setup failed: {}", error)))?
            .with_root_certificates(roots)
            .with_no_client_auth())
    } else {
        Ok(ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(PROTOCOL_VERSIONS)
            .map_err(|error| UnifiError::new(format!("TLS setup failed: {}", error)))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAny {
                algorithms: Arc::new(provider.signature_verification_algorithms),
            }))
            .with_no_client_auth())
    }
}

/// Accept any certificate: the plugin's verify_tls=0 mode for controllers
/// with self-signed certificates.
#[derive(Debug)]
struct AcceptAny {
    algorithms: Arc<rustls::crypto::WebPkiSupportedAlgorithms>,
}

impl rustls::client::danger::ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _certificate: &CertificateDer<'_>,
        _signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _certificate: &CertificateDer<'_>,
        _signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

fn read_response(stream: &mut dyn Read) -> Result<Response, std::io::Error> {
    // Read until the end of the header block, then the body per framing.
    let mut buffer: Vec<u8> = Vec::with_capacity(8 * 1024);
    let mut chunk = [0u8; 8 * 1024];
    let header_end = loop {
        if let Some(position) = find_header_end(&buffer) {
            break position;
        }
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "connection closed before response headers",
            ));
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > MAX_HEADER_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "response headers too large",
            ));
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("malformed status line: {:?}", status_line),
            )
        })?;
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut set_cookies: Vec<String> = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim().to_string();
            if name == "set-cookie" {
                set_cookies.push(value);
            } else {
                headers.push((name, value));
            }
        }
    }
    let mut body = buffer[header_end..].to_vec();

    let content_length = headers
        .iter()
        .rev()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.trim().parse::<usize>().ok());
    let chunked = headers
        .iter()
        .rev()
        .find(|(name, _)| name == "transfer-encoding")
        .map(|(_, value)| value.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false);

    if chunked {
        body = read_chunked(stream, body)?;
    } else if let Some(length) = content_length {
        // Cap like Python's raw.read(MAX_BODY): truncate oversized bodies;
        // the JSON parse then fails with an honest error.
        let want = length.min(MAX_BODY);
        while body.len() < want {
            let read = stream.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
        }
        body.truncate(want);
    } else {
        // Close-delimited: read to EOF.
        loop {
            let read = stream.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
            if body.len() >= MAX_BODY {
                body.truncate(MAX_BODY);
                break;
            }
        }
    }

    Ok(Response { status, headers, body, set_cookies })
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

fn find_crlf(buffer: &[u8]) -> Option<usize> {
    buffer.windows(2).position(|w| w == b"\r\n")
}

fn read_chunked(stream: &mut dyn Read, mut buffer: Vec<u8>) -> Result<Vec<u8>, std::io::Error> {
    let mut chunk = [0u8; 8 * 1024];
    let mut consumed = 0usize;
    let mut out: Vec<u8> = Vec::new();
    loop {
        let line_end = loop {
            if let Some(position) = find_crlf(&buffer[consumed.min(buffer.len())..]) {
                break consumed + position;
            }
            let read = stream.read(&mut chunk)?;
            if read == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "connection closed mid-chunk",
                ));
            }
            buffer.extend_from_slice(&chunk[..read]);
            if buffer.len() - consumed > 8 * 1024 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "chunk size line too long",
                ));
            }
        };
        let size_line = String::from_utf8_lossy(&buffer[consumed..line_end]).into_owned();
        let size_text = size_line.split(';').next().unwrap_or("").trim().to_string();
        let size = usize::from_str_radix(&size_text, 16).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "malformed chunked body")
        })?;
        // Reject before any arithmetic: `consumed + size + 2` would wrap for
        // a huge size and the unbounded loop would buffer without a ceiling.
        if size > MAX_BODY {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "chunked body exceeds the size limit",
            ));
        }
        consumed = line_end + 2;
        if size == 0 {
            // Trailer section up to the final CRLF; nothing needed from it.
            break;
        }
        while buffer.len() < consumed + size + 2 {
            let read = stream.read(&mut chunk)?;
            if read == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "connection closed mid-chunk",
                ));
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
        out.extend_from_slice(&buffer[consumed..consumed + size]);
        consumed += size + 2; // chunk data + trailing CRLF
        if out.len() >= MAX_BODY {
            out.truncate(MAX_BODY);
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[test]
    fn rejects_oversized_chunk_sizes_without_panicking() {
        let mut stream = std::io::Cursor::new(b"ffffffffffffffff\r\n".to_vec());
        let error = read_chunked(&mut stream, Vec::new()).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn caps_the_header_block() {
        let mut stream = std::io::Cursor::new(vec![b'A'; MAX_HEADER_BYTES + 1024]);
        let error = read_response(&mut stream).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_control_characters_in_the_request() {
        let parsed = crate::ParsedUrl {
            scheme: "https".into(),
            host: "h".into(),
            port: 443,
            path: "/x\r\nX-Injected: 1".into(),
            query: None,
        };
        let mut stream = std::io::Cursor::new(Vec::new());
        let request = Request::new("GET", "https://h/x");
        let error = exchange(&mut stream, &parsed, &request).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(stream.into_inner().is_empty(), "nothing may be written");
    }

    fn header_lookup_is_case_insensitive() {
        let response = Response {
            status: 200,
            headers: vec![("x-csrf-token".to_string(), "tok".to_string())],
            body: Vec::new(),
            set_cookies: Vec::new(),
        };
        assert_eq!(response.header("X-CSRF-Token"), Some("tok"));
        assert_eq!(response.header("nope"), None);
    }

    #[test]
    fn empty_body_is_an_empty_object() {
        let response = Response { status: 200, headers: vec![], body: Vec::new(), set_cookies: vec![] };
        assert_eq!(response.json().unwrap(), serde_json::json!({}));
    }

    #[test]
    fn chunked_bodies_are_decoded() {
        let wire = b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n".to_vec();
        let mut reader = &wire[..];
        let decoded = read_chunked(&mut reader, Vec::new()).unwrap();
        assert_eq!(decoded, b"Wikipedia");
    }
}
