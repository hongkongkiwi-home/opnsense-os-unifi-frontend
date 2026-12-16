//! Byte-preserving HTTP/1.1 head handling. Headers the proxy does not
//! rewrite must reach the controller exactly as the browser sent them.

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite};

/// Largest request or response head, matching the Python proxy.
pub const MAX_HEAD: usize = 64 * 1024;

/// Largest body the proxy will buffer or relay (attacker-controlled
/// Content-Length and chunk sizes must not drive allocation).
pub const MAX_BODY: usize = 64 * 1024 * 1024;

pub const HEALTH_PATH: &str = "/__unifi_frontend_proxy/health";

/// Response headers that stop a browser from framing the controller.
pub const DROP_RESPONSE_HEADERS: &[&[u8]] = &[
    b"x-frame-options",
    b"content-security-policy-report-only",
    b"content-security-policy",
    b"permissions-policy",
    // Cross-origin isolation headers: COEP require-corp and CORP same-origin
    // make the browser refuse to load the framed page from the firewall's
    // origin, which blanks the Console tab just like X-Frame-Options does.
    b"cross-origin-embedder-policy",
    b"cross-origin-embedder-policy-report-only",
    b"cross-origin-resource-policy",
    // The controller's HSTS policy would pin HTTPS onto the firewall's
    // hostname: browsers apply HSTS per host across all ports, so it would
    // also force the WebGUI (or anything else on that host) to HTTPS even
    // where the admin deliberately serves plain HTTP. The proxy already
    // terminates TLS, so the console itself loses nothing.
    b"strict-transport-security",
];

pub const HOP_BY_HOP: &[&[u8]] = &[
    b"connection",
    b"keep-alive",
    b"proxy-authenticate",
    b"proxy-authorization",
    b"te",
    b"trailer",
    b"upgrade",
];

pub type Headers = Vec<(Vec<u8>, Vec<u8>)>;

/// Split a head into (start line, headers). Header bytes are preserved.
pub fn parse_head(raw: &[u8]) -> Result<(String, Headers), String> {
    let text = String::from_utf8_lossy(raw);
    let mut lines = text.split("\r\n").filter(|line| !line.is_empty());
    let start = match lines.next() {
        Some(start) => start.to_string(),
        None => return Err("empty head".to_string()),
    };
    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| format!("malformed header line: {:?}", line))?;
        if name.contains('\n')
            || name.contains('\r')
            || value.contains('\n')
            || value.contains('\r')
        {
            // Bare CR/LF inside a header is an injection attempt; reject
            // instead of forwarding a forged header downstream.
            return Err(format!("malformed header line: {:?}", line));
        }
        headers.push((
            name.trim().as_bytes().to_vec(),
            value.trim().as_bytes().to_vec(),
        ));
    }
    Ok((start, headers))
}

/// Rebuild a head with CRLF framing.
pub fn build_head(start: &str, headers: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(256 + start.len());
    out.extend_from_slice(start.as_bytes());
    out.extend_from_slice(b"\r\n");
    for (name, value) in headers {
        out.extend_from_slice(name);
        out.extend_from_slice(b": ");
        out.extend_from_slice(value);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out
}

pub fn header_get<'a>(headers: &'a Headers, name: &str) -> Option<&'a [u8]> {
    let wanted = name.as_bytes();
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(wanted))
        .map(|(_, value)| value.as_slice())
}

/// Read until the first `\r\n\r\n`, capped at `MAX_HEAD` bytes. Works on a
/// buffered reader so any body bytes that arrived with the head stay in the
/// buffer for the body reader.
pub async fn read_head<R: AsyncBufRead + Unpin>(reader: &mut R) -> Result<Vec<u8>, HeadError> {
    let mut head: Vec<u8> = Vec::with_capacity(1024);
    loop {
        // Decide how much of the buffer belongs to the head, then release
        // the borrow before consuming it.
        let take = {
            let buffered = match reader.fill_buf().await {
                Ok(buffered) => buffered,
                Err(error) => return Err(HeadError::Io(error)),
            };
            if buffered.is_empty() {
                return Err(HeadError::Closed);
            }
            // The terminator may straddle the boundary between what is
            // already in `head` and the new bytes, so search the window.
            let tail_start = head.len().saturating_sub(3);
            let tail_len = head.len() - tail_start;
            let mut window = Vec::with_capacity(tail_len + buffered.len());
            window.extend_from_slice(&head[tail_start..]);
            window.extend_from_slice(buffered);
            match find(&window, b"\r\n\r\n") {
                Some(position) => {
                    head.extend_from_slice(&buffered[..position + 4 - tail_len]);
                    position + 4 - tail_len
                }
                None => {
                    head.extend_from_slice(buffered);
                    buffered.len()
                }
            }
        };
        reader.consume(take);
        if head.len() > MAX_HEAD {
            return Err(HeadError::TooLarge);
        }
        if head.ends_with(b"\r\n\r\n") {
            return Ok(head);
        }
    }
}

/// True when a header carries `token` as one of its comma-separated values,
/// case-insensitively (`Transfer-Encoding: Chunked` is legal).
pub fn header_has_token(headers: &Headers, name: &[u8], token: &str) -> bool {
    headers
        .iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case(name))
        .any(|(_, value)| {
            String::from_utf8_lossy(value)
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(token))
        })
}

/// First offset of `needle` in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.len() > haystack.len() {
        return None;
    }
    (0..=haystack.len() - needle.len())
        .find(|index| &haystack[*index..*index + needle.len()] == needle)
}

pub enum HeadError {
    TooLarge,
    Closed,
    Io(#[allow(dead_code)] std::io::Error),
}

impl From<std::io::Error> for HeadError {
    fn from(error: std::io::Error) -> HeadError {
        HeadError::Io(error)
    }
}

/// Turn a request start line into (method, target, version).
pub fn split_request_line(start: &str) -> Result<(String, String, String), String> {
    let mut parts = start.split(' ').filter(|part| !part.is_empty());
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");
    if method.is_empty() || target.is_empty() || version.is_empty() || parts.next().is_some() {
        return Err(format!("malformed request line: {:?}", start));
    }
    Ok((method.to_string(), target.to_string(), version.to_string()))
}

/// Pull the status code out of a response start line.
pub fn parse_status_line(start: &str) -> Result<u16, String> {
    let mut parts = start.split(' ').filter(|part| !part.is_empty());
    let _version = parts.next().unwrap_or("");
    let status = parts
        .next()
        .and_then(|status| status.parse::<u16>().ok())
        .ok_or_else(|| format!("malformed status line: {:?}", start))?;
    Ok(status)
}

/// Read a chunked body, preserving the original framing bytes, so the bytes
/// can be replayed to the other side unchanged. Incremental and capped:
/// declared chunk sizes never drive allocation.
pub async fn read_chunked<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let line = read_crlf_line(reader).await?;
        out.extend_from_slice(&line);
        let size_field = String::from_utf8_lossy(&line);
        let size_field = size_field.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_field, 16)
            .map_err(|_| format!("bad chunk size {:?}", size_field))?;
        let total = size
            .checked_add(2)
            .ok_or_else(|| "bad chunk size".to_string())?;
        // Saturating: `out.len() + total` wraps for a huge size and would
        // pass the cap, then buffer without a ceiling.
        if total > MAX_BODY.saturating_sub(out.len()) {
            return Err("chunked body too large".to_string());
        }
        if size == 0 {
            loop {
                let trailer = read_crlf_line(reader).await?;
                out.extend_from_slice(&trailer);
                if trailer == b"\r\n" {
                    return Ok(out);
                }
            }
        }
        let mut remaining = total;
        while remaining > 0 {
            let want = remaining.min(chunk.len());
            reader
                .read_exact(&mut chunk[..want])
                .await
                .map_err(|error| format!("short chunked body: {}", error))?;
            out.extend_from_slice(&chunk[..want]);
            remaining -= want;
        }
    }
}

/// Relay a chunked body piece by piece as it arrives (no full buffering),
/// preserving the original framing bytes.
pub async fn stream_chunked<R, W>(reader: &mut R, writer: &mut W) -> Result<(), String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    use tokio::io::AsyncWriteExt;
    let mut chunk = [0u8; 8192];
    loop {
        let line = read_crlf_line(reader).await?;
        writer
            .write_all(&line)
            .await
            .map_err(|_| "client closed".to_string())?;
        let size_field = String::from_utf8_lossy(&line);
        let size_field = size_field.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_field, 16)
            .map_err(|_| format!("bad chunk size {:?}", size_field))?;
        if size == 0 {
            loop {
                let trailer = read_crlf_line(reader).await?;
                writer
                    .write_all(&trailer)
                    .await
                    .map_err(|_| "client closed".to_string())?;
                if trailer == b"\r\n" {
                    return Ok(());
                }
            }
        }
        let mut remaining = size
            .checked_add(2)
            .ok_or_else(|| "bad chunk size".to_string())?;
        while remaining > 0 {
            let want = remaining.min(chunk.len());
            reader
                .read_exact(&mut chunk[..want])
                .await
                .map_err(|error| format!("short chunked body: {}", error))?;
            writer
                .write_all(&chunk[..want])
                .await
                .map_err(|_| "client closed".to_string())?;
            remaining -= want;
        }
    }
}

/// One CRLF-terminated line, capped like a head (a runaway chunk header is
/// the same failure mode as a runaway request head).
async fn read_crlf_line<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Vec<u8>, String> {
    let mut line = Vec::with_capacity(32);
    let mut byte = [0u8; 1];
    loop {
        if line.len() > MAX_HEAD {
            return Err("chunk line too large".to_string());
        }
        let read = reader
            .read(&mut byte)
            .await
            .map_err(|error| format!("chunk read failed: {}", error))?;
        if read == 0 {
            return Err("unexpected end of chunked body".to_string());
        }
        line.push(byte[0]);
        if byte[0] == b'\n' {
            return Ok(line);
        }
    }
}

/// Absolute-form request targets (proxies) become origin-form.
pub fn normalize_target(target: &str) -> String {
    if target.starts_with("http://") || target.starts_with("https://") {
        let after_scheme = match target.find("://") {
            Some(index) => &target[index + 3..],
            None => return target.to_string(),
        };
        match after_scheme.find('/') {
            Some(index) => after_scheme[index..].to_string(),
            None => "/".to_string(),
        }
    } else {
        target.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_rebuilds_a_head() {
        let raw = b"GET /x HTTP/1.1\r\nHost: a\r\n\r\n";
        let (start, headers) = parse_head(raw).unwrap();
        assert_eq!(start, "GET /x HTTP/1.1");
        assert_eq!(headers.len(), 1);
        assert_eq!(build_head(&start, &headers), raw.to_vec());
    }

    #[test]
    fn header_lookup_is_case_insensitive() {
        let (_, headers) = parse_head(b"GET / HTTP/1.1\r\nContent-Length: 5\r\n\r\n").unwrap();
        assert_eq!(header_get(&headers, "content-length"), Some("5".as_bytes()));
        assert_eq!(header_get(&headers, "accept"), None);
    }

    #[test]
    fn malformed_headers_are_rejected() {
        assert!(parse_head(b"GET / HTTP/1.1\r\nnocolon\r\n\r\n").is_err());
        assert!(parse_head(b"\r\n\r\n").is_err());
    }

    #[test]
    fn request_lines_and_status_lines() {
        assert_eq!(
            split_request_line("GET /a HTTP/1.1").unwrap(),
            ("GET".to_string(), "/a".to_string(), "HTTP/1.1".to_string())
        );
        assert!(split_request_line("GET").is_err());
        assert!(split_request_line("GET /a HTTP/1.1 extra").is_err());
        assert_eq!(
            parse_status_line("HTTP/1.1 101 Switching Protocols").unwrap(),
            101
        );
        assert!(parse_status_line("HTTP/1.1 word").is_err());
    }

    #[test]
    fn absolute_targets_become_origin_form() {
        assert_eq!(
            normalize_target("https://fw.example.com:8443/proxy/network/x?y=1"),
            "/proxy/network/x?y=1"
        );
        assert_eq!(normalize_target("https://fw.example.com"), "/");
        assert_eq!(normalize_target("/plain?x"), "/plain?x");
    }
}
