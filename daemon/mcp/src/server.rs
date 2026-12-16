//! Threaded HTTP/1.1 server for the MCP transports: Streamable HTTP at
//! /mcp, the legacy SSE transport at /sse, and the unauthenticated health
//! endpoint. Mirrors the Python BaseHTTPRequestHandler behaviour the tests
//! pin: keep-alive with Content-Length, connection close on SSE and on
//! body-framing errors, and JSON everywhere.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::rpc::{McpServer, QueueItem};
use crate::{HEALTH_PATH, MAX_BODY, MESSAGE_PATH, SSE_PATH, STREAMABLE_PATH};

/// Serve `listener` until the process exits. Spawned by the lifecycle
/// commands; the sweeper runs alongside the accept loop.
pub fn serve(listener: TcpListener, server: Arc<McpServer>) -> ! {
    server.start_sweeper();
    for stream in listener.incoming() {
        if server.stopping.load(Ordering::SeqCst) {
            break;
        }
        match stream {
            Ok(stream) => {
                // A stalled peer must not pin this thread forever: the body
                // and header reads happen before authentication.
                let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                let server = server.clone();
                // Builder::spawn reports failure instead of panicking the
                // accept loop when the OS refuses a new thread.
                let spawned = std::thread::Builder::new().spawn(move || {
                    // A panic in one connection must not take the accept
                    // loop (and every other client) down with it.
                    let served = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        handle_connection(stream, server)
                    }));
                    if served.is_err() {
                        eprintln!("unifi-frontend-mcp: connection handler panicked");
                    }
                });
                if let Err(error) = spawned {
                    eprintln!("unifi-frontend-mcp: cannot spawn handler: {}", error);
                }
            }
            Err(_) => {
                // Descriptor exhaustion would otherwise spin a core.
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        }
    }
    std::process::exit(0)
}

/// Longest request line or header line accepted; anything longer closes the
/// connection instead of growing a String without bound.
const MAX_LINE: usize = 8 * 1024;
/// Total header block cap.
const MAX_HEADER_BYTES: usize = 64 * 1024;

fn read_line_capped(reader: &mut BufReader<TcpStream>) -> std::io::Result<Option<String>> {
    let mut line = String::new();
    let read = reader.by_ref().take(MAX_LINE as u64).read_line(&mut line)?;
    if read == 0 {
        return Ok(None);
    }
    if !line.ends_with('\n') && line.len() >= MAX_LINE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "request line too long",
        ));
    }
    Ok(Some(line))
}

struct IncomingRequest {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    keep_alive: bool,
}

enum ReadOutcome {
    Request(IncomingRequest),
    /// The client closed the connection or sent garbage; no response needed
    /// (or the failure is answered and the connection dropped by the caller).
    Closed,
    TooLarge,
}

fn read_request(reader: &mut BufReader<TcpStream>) -> std::io::Result<ReadOutcome> {
    let Some(line) = read_line_capped(reader)? else {
        return Ok(ReadOutcome::Closed);
    };
    let line = line.trim_end().to_string();
    if line.is_empty() {
        return Ok(ReadOutcome::Closed);
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_uppercase();
    let target = parts.next().unwrap_or_default().to_string();
    let version = parts.next().unwrap_or("HTTP/1.1").to_string();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut header_bytes = 0usize;
    loop {
        let Some(header) = read_line_capped(reader)? else {
            return Ok(ReadOutcome::Closed);
        };
        header_bytes += header.len();
        if header_bytes > MAX_HEADER_BYTES {
            return Ok(ReadOutcome::TooLarge);
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let header = |name: &str| headers.iter().rev().find(|(key, _)| key == name).map(|(_, v)| v.clone());
    let keep_alive = match header("connection").as_deref() {
        Some(value) if value.eq_ignore_ascii_case("close") => false,
        _ => version != "HTTP/1.0",
    };

    let mut body = Vec::new();
    if let Some(length) = header("content-length") {
        let Ok(length) = length.trim().parse::<usize>() else {
            return Ok(ReadOutcome::TooLarge);
        };
        if length > MAX_BODY {
            return Ok(ReadOutcome::TooLarge);
        }
        body.resize(length, 0);
        reader.read_exact(&mut body)?;
    }
    Ok(ReadOutcome::Request(IncomingRequest { method, target, headers, body, keep_alive }))
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        503 => "Service Unavailable",
        _ => "OK",
    }
}

fn write_response(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8], extra_headers: &[(&str, String)], close: bool) -> std::io::Result<()> {
    let mut out = format!("HTTP/1.1 {} {}\r\n", status, reason(status));
    if !body.is_empty() || !content_type.is_empty() {
        out.push_str(&format!("Content-Type: {}\r\n", content_type));
    }
    out.push_str(&format!("Content-Length: {}\r\n", body.len()));
    out.push_str("Cache-Control: no-store\r\n");
    out.push_str("X-Content-Type-Options: nosniff\r\n");
    for (name, value) in extra_headers {
        out.push_str(&format!("{}: {}\r\n", name, value));
    }
    if close {
        out.push_str("Connection: close\r\n");
    }
    out.push_str("\r\n");
    stream.write_all(out.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()
}

fn write_json(stream: &mut TcpStream, status: u16, payload: &Value, extra_headers: &[(&str, String)], close: bool) -> std::io::Result<()> {
    write_response(stream, status, "application/json", payload.to_string().as_bytes(), extra_headers, close)
}

fn handle_connection(stream: TcpStream, server: Arc<McpServer>) {
    let peer = stream.peer_addr().map(|address| address.ip().to_string()).unwrap_or_default();
    let mut write_half = match stream.try_clone() {
        Ok(clone) => clone,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    loop {
        let request = match read_request(&mut reader) {
            Ok(ReadOutcome::Request(request)) => request,
            Ok(ReadOutcome::Closed) => return,
            Ok(ReadOutcome::TooLarge) => {
                // The body stays unread on the socket; closing the
                // connection is the only way to keep the next request from
                // parsing garbage.
                let error = crate::rpc_error(-32600, "request body too large".into(), Value::Null);
                let _ = write_json(&mut write_half, 400, &error, &[], true);
                return;
            }
            Err(_) => return,
        };
        let keep_alive = request.keep_alive;
        let outcome = route(&request, &peer, &server, &mut write_half);
        if outcome.is_err() || !keep_alive {
            return;
        }
    }
}

fn path_of(target: &str) -> &str {
    target.split('?').next().unwrap_or(target)
}

fn query_param<'a>(target: &'a str, key: &str) -> Option<String> {
    let query = target.split_once('?')?.1;
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if name == key {
            return Some(value.to_string());
        }
    }
    None
}

fn header<'a>(request: &'a IncomingRequest, name: &str) -> Option<&'a str> {
    request.headers.iter().rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn route(request: &IncomingRequest, peer: &str, server: &Arc<McpServer>, stream: &mut TcpStream) -> std::io::Result<()> {
    let path = path_of(&request.target);
    match (request.method.as_str(), path) {
        ("GET", HEALTH_PATH) => {
            let payload = json!({
                "ok": true,
                "pid": std::process::id(),
                "time": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            });
            write_json(stream, 200, &payload, &[], false)
        }
        ("GET", STREAMABLE_PATH) => {
            if let Some((status, error, extra)) = server.guard_failure(peer, header(request, "origin"), header(request, "host"), header(request, "authorization")) {
                return write_json(stream, status, &error, &extra, false);
            }
            // No server-initiated streams: this server only answers.
            write_json(stream, 405, &json!({"error": "POST JSON-RPC messages to /mcp"}), &[], false)
        }
        ("GET", SSE_PATH) => {
            if let Some((status, error, extra)) = server.guard_failure(peer, header(request, "origin"), header(request, "host"), header(request, "authorization")) {
                return write_json(stream, status, &error, &extra, true);
            }
            run_legacy_sse(server, stream)
        }
        ("POST", STREAMABLE_PATH) | ("POST", MESSAGE_PATH) => {
            if let Some((status, error, extra)) = server.guard_failure(peer, header(request, "origin"), header(request, "host"), header(request, "authorization")) {
                return write_json(stream, status, &error, &extra, false);
            }
            post_mcp(request, path, server, stream)
        }
        ("DELETE", STREAMABLE_PATH) => {
            if let Some((status, error, extra)) = server.guard_failure(peer, header(request, "origin"), header(request, "host"), header(request, "authorization")) {
                return write_json(stream, status, &error, &extra, false);
            }
            if let Some(session_id) = header(request, "mcp-session-id") {
                server.session_drop(session_id);
            }
            write_json(stream, 200, &Value::Null, &[], false)
        }
        _ => write_json(stream, 404, &json!({"error": "not found"}), &[], false),
    }
}

fn body_error(request: &IncomingRequest) -> Option<(bool, Value)> {
    let transfer = header(request, "transfer-encoding").unwrap_or_default().to_lowercase();
    if transfer.contains("chunked") {
        return Some((true, crate::rpc_error(-32600, "chunked bodies are not accepted".into(), Value::Null)));
    }
    if header(request, "content-length").is_none() {
        return Some((true, crate::rpc_error(-32600, "missing Content-Length".into(), Value::Null)));
    }
    let length = header(request, "content-length").and_then(|value| value.trim().parse::<usize>().ok());
    match length {
        None => Some((true, crate::rpc_error(-32600, "bad Content-Length".into(), Value::Null))),
        // An empty body parses as an error, same as the Python server.
        Some(_) => None,
    }
}

fn post_mcp(request: &IncomingRequest, path: &str, server: &Arc<McpServer>, stream: &mut TcpStream) -> std::io::Result<()> {
    if let Some((close, error)) = body_error(request) {
        return write_json(stream, 400, &error, &[], close);
    }
    let payload: Value = match serde_json::from_slice(&request.body) {
        Ok(payload) => payload,
        Err(error) => {
            return write_json(stream, 400, &crate::rpc_error(-32700, format!("parse error: {}", error), Value::Null), &[], false);
        }
    };
    if path == STREAMABLE_PATH {
        post_streamable(request, server, stream, &payload)
    } else {
        post_legacy(request, server, stream, &payload)
    }
}

fn post_streamable(request: &IncomingRequest, server: &Arc<McpServer>, stream: &mut TcpStream, payload: &Value) -> std::io::Result<()> {
    let is_initialize = payload.get("method").and_then(Value::as_str) == Some("initialize")
        && payload.is_object();
    let session = if is_initialize {
        server.session_create(false)
    } else {
        let Some(session_id) = header(request, "mcp-session-id") else {
            let error = crate::rpc_error(-32600, "missing Mcp-Session-Id header".into(), Value::Null);
            return write_json(stream, 400, &error, &[], false);
        };
        match server.session_get(session_id) {
            Some(session) => session,
            None => {
                let error = crate::rpc_error(-32001, "unknown or expired session".into(), Value::Null);
                return write_json(stream, 404, &error, &[], false);
            }
        }
    };
    match server.handle_payload(&session, payload) {
        // Notification or client response only: nothing to send back.
        None => write_json(stream, 202, &Value::Null, &[], false),
        Some(response) => {
            let extra = if is_initialize {
                vec![("Mcp-Session-Id", session.id.clone())]
            } else {
                Vec::new()
            };
            write_json(stream, 200, &response, &extra, false)
        }
    }
}

fn post_legacy(request: &IncomingRequest, server: &Arc<McpServer>, stream: &mut TcpStream, payload: &Value) -> std::io::Result<()> {
    let session_id = query_param(&request.target, "sessionId");
    let session = session_id.as_deref().and_then(|id| server.session_get(id));
    let valid = session.as_ref().map(|session| session.legacy).unwrap_or(false);
    if !valid {
        return write_json(stream, 404, &json!({"error": "unknown SSE session"}), &[], false);
    }
    let session = session.unwrap();
    match server.handle_payload(&session, payload) {
        Some(Value::Array(responses)) => {
            for response in responses {
                session.push(QueueItem::Response(response));
            }
        }
        Some(response) => session.push(QueueItem::Response(response)),
        None => {}
    }
    write_json(stream, 202, &Value::Null, &[], false)
}

fn run_legacy_sse(server: &Arc<McpServer>, stream: &mut TcpStream) -> std::io::Result<()> {
    let session = server.session_create(true);
    let headers = vec![
        ("Content-Type", "text/event-stream".to_string()),
        ("Cache-Control", "no-store".to_string()),
        ("Connection", "close".to_string()),
    ];
    write_response(stream, 200, "text/event-stream", &[], &headers, true)?;
    let endpoint = format!("event: endpoint\ndata: {}?sessionId={}\n\n", MESSAGE_PATH, session.id);
    stream.write_all(endpoint.as_bytes())?;
    stream.flush()?;
    loop {
        if server.stopping.load(Ordering::SeqCst) {
            break;
        }
        match session.take(Duration::from_secs_f64(crate::SSE_PING)) {
            QueueItem::Close => break,
            QueueItem::Ping => {
                stream.write_all(b": ping\n\n")?;
                stream.flush()?;
            }
            QueueItem::Response(response) => {
                let event = format!("event: message\ndata: {}\n\n", response);
                stream.write_all(event.as_bytes())?;
                stream.flush()?;
            }
        }
    }
    server.session_drop(&session.id);
    Ok(())
}

/// Unused-guard for the peer IpAddr import: peer strings are matched
/// against CIDR allowlists textually.
#[allow(dead_code)]
fn _parse_peer(text: &str) -> Option<IpAddr> {
    text.parse().ok()
}
