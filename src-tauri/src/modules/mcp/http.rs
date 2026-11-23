//! The bridge's client for the app's endpoint (`server.rs`): plain HTTP/1.1
//! over a blocking loopback socket. The bridge has no async runtime and makes
//! one request at a time, so this is all it needs.

use super::server::{CallRequest, Reply, ResourceRequest, CALL_PATH, HEALTH_PATH, RESOURCE_PATH};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// Status code and body. `headers` are sent as given, after the request line.
pub fn raw(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    timeout: Duration,
) -> std::io::Result<(u16, Vec<u8>)> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, timeout.min(Duration::from_secs(3)))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let mut request = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes())?;
    stream.write_all(body)?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response)?;
    parse_response(&response)
}

fn parse_response(response: &[u8]) -> std::io::Result<(u16, Vec<u8>)> {
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "malformed response from DevsPro");
    let split = response.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(bad)?;
    let head = std::str::from_utf8(&response[..split]).map_err(|_| bad())?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(bad)?;
    let body = &response[split + 4..];
    let chunked = head.lines().any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    Ok((status, if chunked { dechunk(body).ok_or_else(bad)? } else { body.to_vec() }))
}

fn dechunk(mut body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = body.windows(2).position(|w| w == b"\r\n")?;
        let size_text = std::str::from_utf8(&body[..line_end]).ok()?;
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        body = &body[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(body.get(..size)?);
        body = body.get(size + 2..)?;
    }
}

fn host(port: u16) -> String {
    format!("127.0.0.1:{port}")
}

/// Whether DevsPro is answering on `port`.
pub fn health(port: u16, timeout: Duration) -> bool {
    match raw(port, "GET", HEALTH_PATH, &[("Host", &host(port))], b"", timeout) {
        Ok((200, body)) => serde_json::from_slice::<Value>(&body).is_ok_and(|v| v["app"] == "devspro"),
        _ => false,
    }
}

/// One tool call. An I/O error means DevsPro could not be reached or went
/// away while the call ran.
pub fn call(port: u16, token: &str, tool: &str, arguments: Value, timeout: Duration) -> std::io::Result<Reply> {
    let body = serde_json::to_vec(&CallRequest { tool: tool.to_string(), arguments })?;
    post(port, token, CALL_PATH, &body, timeout)
}

/// One resource read, the same way.
pub fn resource(port: u16, token: &str, uri: &str, timeout: Duration) -> std::io::Result<Reply> {
    let body = serde_json::to_vec(&ResourceRequest { uri: uri.to_string() })?;
    post(port, token, RESOURCE_PATH, &body, timeout)
}

fn post(port: u16, token: &str, path: &str, body: &[u8], timeout: Duration) -> std::io::Result<Reply> {
    let auth = format!("Bearer {token}");
    let (_, body) = raw(
        port,
        "POST",
        path,
        &[("Host", &host(port)), ("Content-Type", "application/json"), ("Authorization", &auth)],
        body,
        timeout,
    )?;
    serde_json::from_slice(&body).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_chunked_bodies() {
        let plain = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}";
        assert_eq!(parse_response(plain).unwrap(), (200, b"{}".to_vec()));
        let chunked = b"HTTP/1.1 401 Unauthorized\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
        assert_eq!(parse_response(chunked).unwrap(), (401, b"abcde".to_vec()));
        assert!(parse_response(b"garbage").is_err());
    }
}
