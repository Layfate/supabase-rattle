//! A minimal HTTP/1.1 client over `std::net::TcpStream`.
//!
//! Each request opens a connection, sends `Connection: close`, and reads the
//! response to the end. Encoding a request ([`encode_request`]) and parsing a
//! response ([`parse_response`]) are pure functions over bytes, so they can be
//! tested, and later proved, without a network.

use crate::error::{Error, Result};
use crate::json::Json;
use crate::url::Url;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

const USER_AGENT: &str = "supabase-rattle/0.1";

/// How long a connection may wait for the server, by default.
pub const DEFAULT_TIMEOUT_SECONDS: u64 = 30;

/// The largest response we read, by default: 64 MiB.
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// The longest a chunk-size line may be, so junk can't make us scan forever.
const MAX_LINE: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Method {
    Get,
    Head,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    pub fn as_str(&self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Head => "HEAD",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
        }
    }
}

/// Bounds on one exchange, so a slow or misbehaving server can't hang the
/// program or fill its memory.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// Seconds that a connect, read or write may wait. 0 means forever.
    pub timeout_seconds: u64,
    /// The most bytes of response, headers included, that we read.
    pub max_response_bytes: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            timeout_seconds: DEFAULT_TIMEOUT_SECONDS,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub method: Method,
    /// The full URL, as `http://localhost:54321/rest/v1/todos?select=*`.
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub limits: Limits,
}

impl Request {
    pub fn new(method: Method, url: &str) -> Request {
        Request {
            method,
            url: url.to_string(),
            headers: Vec::new(),
            body: Vec::new(),
            limits: Limits::default(),
        }
    }

    /// Sets a header, replacing any earlier one of that name.
    pub fn header(mut self, name: &str, value: &str) -> Request {
        self.set_header(name, value);
        self
    }

    pub fn set_header(&mut self, name: &str, value: &str) {
        self.headers
            .retain(|pair| !pair.0.as_str().eq_ignore_ascii_case(name));
        self.headers.push((name.to_string(), value.to_string()));
    }

    pub fn header_value(&self, name: &str) -> Option<&str> {
        find_header(&self.headers, name)
    }

    /// Sends `body` as JSON.
    pub fn json(mut self, body: &Json) -> Request {
        self.body = body.to_json_string().into_bytes();
        self.set_header("Content-Type", "application/json");
        self
    }

    pub fn bytes(mut self, body: Vec<u8>, content_type: &str) -> Request {
        self.body = body;
        self.set_header("Content-Type", content_type);
        self
    }

    /// Sends the request and returns the response, whatever its status.
    pub fn send(&self) -> Result<Response> {
        let url = Url::parse(self.url.as_str())?;
        if url.scheme.as_str() == "https" {
            return Err(Error::TlsNotSupported(self.url.clone()));
        }
        let wire = encode_request(self, &url);

        let mut stream = TcpStream::connect((url.host.as_str(), url.port))?;
        let timeout = if self.limits.timeout_seconds == 0 {
            None
        } else {
            Some(Duration::from_secs(self.limits.timeout_seconds))
        };
        stream.set_read_timeout(timeout)?;
        stream.set_write_timeout(timeout)?;
        stream.write_all(wire.as_slice())?;
        stream.flush()?;

        let raw = read_capped(&mut stream, self.limits.max_response_bytes)?;
        parse_response(raw.as_slice(), self.method == Method::Head)
    }
}

/// Reads to the end of the stream, refusing more than `max` bytes.
fn read_capped<R: Read>(stream: &mut R, max: usize) -> Result<Vec<u8>> {
    let mut raw = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            return Ok(raw);
        }
        if raw.len().saturating_add(count) > max {
            return Err(Error::Protocol(format!(
                "the response is larger than the limit of {} bytes",
                max
            )));
        }
        raw.extend_from_slice(&buffer[..count]);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn is_success(&self) -> bool {
        self.status >= 200 && self.status < 300
    }

    /// A header's value, by a name in any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        find_header(&self.headers, name)
    }

    pub fn text(&self) -> Result<String> {
        match String::from_utf8(self.body.clone()) {
            Ok(text) => Ok(text),
            Err(_) => Err(Error::Protocol("the body isn't UTF-8".to_string())),
        }
    }

    /// The body as JSON. An empty body is `null`.
    pub fn json(&self) -> Result<Json> {
        if self.body.iter().all(|byte| byte.is_ascii_whitespace()) {
            return Ok(Json::Null);
        }
        Json::parse_bytes(self.body.as_slice())
    }

    /// Turns a status outside 200..=299 into [`Error::Api`], with the message
    /// that PostgREST, Auth or Storage put in the body.
    pub fn error_for_status(self) -> Result<Response> {
        if self.is_success() {
            return Ok(self);
        }
        let body = String::from_utf8_lossy(self.body.as_slice()).to_string();
        let message = match Json::parse_bytes(self.body.as_slice()) {
            Ok(json) => api_message(&json).unwrap_or_else(|| self.reason.clone()),
            Err(_) => {
                if body.trim().is_empty() {
                    self.reason.clone()
                } else {
                    body.clone()
                }
            }
        };
        Err(Error::Api {
            status: self.status,
            message,
            body,
        })
    }
}

/// The services name their error text differently.
fn api_message(json: &Json) -> Option<String> {
    for key in ["message", "msg", "error_description", "error"] {
        if let Some(text) = json.str_field(key) {
            return Some(text);
        }
    }
    None
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    for pair in headers.iter() {
        if pair.0.as_str().eq_ignore_ascii_case(name) {
            return Some(pair.1.as_str());
        }
    }
    None
}

/// The bytes of a request, ready to write to the socket.
pub fn encode_request(request: &Request, url: &Url) -> Vec<u8> {
    let mut head = String::new();
    head.push_str(request.method.as_str());
    head.push(' ');
    head.push_str(url.target.as_str());
    head.push_str(" HTTP/1.1\r\n");

    let mut push = |name: &str, value: &str| {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    };
    push("Host", url.host_header().as_str());
    if request.header_value("User-Agent").is_none() {
        push("User-Agent", USER_AGENT);
    }
    if request.header_value("Accept").is_none() {
        push("Accept", "application/json");
    }
    for pair in request.headers.iter() {
        let name = pair.0.as_str();
        // We frame the message ourselves, so these would only contradict us.
        if name.eq_ignore_ascii_case("Host")
            || name.eq_ignore_ascii_case("Content-Length")
            || name.eq_ignore_ascii_case("Connection")
            || name.eq_ignore_ascii_case("Transfer-Encoding")
        {
            continue;
        }
        // A line break in a value would let it add headers of its own.
        if contains_line_break(name) || contains_line_break(pair.1.as_str()) {
            continue;
        }
        push(name, pair.1.as_str());
    }
    let needs_length = !request.body.is_empty()
        || matches!(request.method, Method::Post | Method::Put | Method::Patch);
    if needs_length {
        push("Content-Length", request.body.len().to_string().as_str());
    }
    push("Connection", "close");
    head.push_str("\r\n");

    let mut out = head.into_bytes();
    out.extend_from_slice(request.body.as_slice());
    out
}

fn contains_line_break(text: &str) -> bool {
    text.contains('\r') || text.contains('\n')
}

fn find_subslice(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    let mut at = from;
    while at + needle.len() <= haystack.len() {
        if &haystack[at..at + needle.len()] == needle {
            return Some(at);
        }
        at += 1;
    }
    None
}

fn protocol(what: &str) -> Error {
    Error::Protocol(what.to_string())
}

/// Parses a whole response, as read up to the server closing the connection.
/// `no_body` is for a `HEAD` request, whose response has headers alone.
pub fn parse_response(raw: &[u8], no_body: bool) -> Result<Response> {
    let mut start = 0;
    loop {
        let end = match find_subslice(raw, b"\r\n\r\n", start) {
            Some(end) => end,
            None => return Err(protocol("the response ended inside its headers")),
        };
        let head = match std::str::from_utf8(&raw[start..end]) {
            Ok(head) => head,
            Err(_) => return Err(protocol("the headers aren't UTF-8")),
        };
        let mut lines = head.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let (status, reason) = parse_status_line(status_line)?;

        let mut headers = Vec::new();
        for line in lines {
            match line.find(':') {
                Some(colon) => {
                    let name = line[..colon].trim().to_string();
                    let value = line[colon + 1..].trim().to_string();
                    headers.push((name, value));
                }
                None => return Err(protocol("a header line has no ':'")),
            }
        }

        let body_start = end + 4;
        // A 1xx response is followed by the real one.
        if (100..200).contains(&status) {
            start = body_start;
            continue;
        }

        let rest = &raw[body_start..];
        let body = if no_body || status == 204 || status == 304 {
            Vec::new()
        } else if find_header(&headers, "Transfer-Encoding")
            .map(|value| value.to_ascii_lowercase().contains("chunked"))
            .unwrap_or(false)
        {
            decode_chunked(rest)?
        } else if let Some(length) = find_header(&headers, "Content-Length") {
            let length = match length.parse::<usize>() {
                Ok(length) => length,
                Err(_) => return Err(protocol("a bad Content-Length")),
            };
            if rest.len() < length {
                return Err(protocol("the body is shorter than its Content-Length"));
            }
            rest[..length].to_vec()
        } else {
            rest.to_vec()
        };

        return Ok(Response {
            status,
            reason,
            headers,
            body,
        });
    }
}

fn parse_status_line(line: &str) -> Result<(u16, String)> {
    let mut parts = line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(protocol("not an HTTP/1.x response"));
    }
    let status = match parts.next().unwrap_or("").parse::<u16>() {
        Ok(status) if (100..1000).contains(&status) => status,
        _ => return Err(protocol("a bad status code")),
    };
    let reason = parts.next().unwrap_or("").to_string();
    Ok((status, reason))
}

/// Decodes a `Transfer-Encoding: chunked` body.
pub fn decode_chunked(raw: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    loop {
        let line_end = match find_subslice(raw, b"\r\n", at) {
            Some(end) if end - at <= MAX_LINE => end,
            Some(_) => return Err(protocol("a chunk-size line is too long")),
            None => return Err(protocol("the body ended inside a chunk size")),
        };
        let line = &raw[at..line_end];
        // Leave out any `;extension`.
        let mut digits_end = 0;
        while digits_end < line.len() && line[digits_end] != b';' {
            digits_end += 1;
        }
        let size = parse_hex(&line[..digits_end])?;
        at = line_end + 2;
        if size == 0 {
            // Trailers may follow; we don't need them.
            return Ok(out);
        }
        let chunk_end = match at.checked_add(size) {
            Some(end) if end <= raw.len() => end,
            _ => return Err(protocol("the body ended inside a chunk")),
        };
        out.extend_from_slice(&raw[at..chunk_end]);
        if raw.get(chunk_end) != Some(&b'\r') || raw.get(chunk_end + 1) != Some(&b'\n') {
            return Err(protocol("a chunk doesn't end with CRLF"));
        }
        at = chunk_end + 2;
    }
}

fn parse_hex(digits: &[u8]) -> Result<usize> {
    let digits = trim_spaces(digits);
    if digits.is_empty() {
        return Err(protocol("an empty chunk size"));
    }
    let mut value: usize = 0;
    for byte in digits.iter() {
        let digit = match *byte {
            b'0'..=b'9' => (*byte - b'0') as usize,
            b'a'..=b'f' => (*byte - b'a' + 10) as usize,
            b'A'..=b'F' => (*byte - b'A' + 10) as usize,
            _ => return Err(protocol("a bad chunk size")),
        };
        value = match value
            .checked_mul(16)
            .and_then(|shifted| shifted.checked_add(digit))
        {
            Some(value) => value,
            None => return Err(protocol("a chunk size overflows")),
        };
    }
    Ok(value)
}

fn trim_spaces(bytes: &[u8]) -> &[u8] {
    let mut start = 0;
    let mut end = bytes.len();
    while start < end && (bytes[start] == b' ' || bytes[start] == b'\t') {
        start += 1;
    }
    while end > start && (bytes[end - 1] == b' ' || bytes[end - 1] == b'\t') {
        end -= 1;
    }
    &bytes[start..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_a_json_post() {
        let request = Request::new(Method::Post, "http://localhost:54321/rest/v1/todos")
            .header("apikey", "k")
            .json(&Json::object().set("title", "x"));
        let url = Url::parse(request.url.as_str()).unwrap();
        let wire = String::from_utf8(encode_request(&request, &url)).unwrap();
        assert_eq!(
            wire,
            "POST /rest/v1/todos HTTP/1.1\r\n\
             Host: localhost:54321\r\n\
             User-Agent: supabase-rattle/0.1\r\n\
             Accept: application/json\r\n\
             apikey: k\r\n\
             Content-Type: application/json\r\n\
             Content-Length: 13\r\n\
             Connection: close\r\n\r\n\
             {\"title\":\"x\"}"
        );
    }

    #[test]
    fn drops_headers_with_line_breaks() {
        let request = Request::new(Method::Get, "http://h/").header("x-evil", "a\r\nInjected: yes");
        let url = Url::parse("http://h/").unwrap();
        let wire = String::from_utf8(encode_request(&request, &url)).unwrap();
        assert!(!wire.contains("Injected"));
    }

    #[test]
    fn parses_content_length() {
        let raw = b"HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n[]extra";
        let response = parse_response(raw, false).unwrap();
        assert_eq!(response.status, 201);
        assert_eq!(response.reason, "Created");
        assert_eq!(response.header("content-type"), Some("application/json"));
        assert_eq!(response.body, b"[]".to_vec());
    }

    #[test]
    fn parses_chunked() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4;x=y\r\n[{\"a\r\n5\r\n\":1}]\r\n0\r\n\r\n";
        let response = parse_response(raw, false).unwrap();
        assert_eq!(
            response
                .json()
                .unwrap()
                .at(0)
                .unwrap()
                .get("a")
                .unwrap()
                .as_i64(),
            Some(1)
        );
    }

    #[test]
    fn skips_informational_responses() {
        let raw = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n";
        let response = parse_response(raw, false).unwrap();
        assert_eq!(response.status, 204);
        assert!(response.body.is_empty());
        assert_eq!(response.json().unwrap(), Json::Null);
    }

    #[test]
    fn reads_to_end_without_length() {
        let response = parse_response(b"HTTP/1.0 200 OK\r\n\r\nhello", false).unwrap();
        assert_eq!(response.text().unwrap(), "hello");
    }

    #[test]
    fn refuses_broken_responses() {
        let bad: [&[u8]; 6] = [
            b"",
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n",
            b"SMTP 200 OK\r\n\r\n",
            b"HTTP/1.1 2x0 OK\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nabc",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffffffff\r\n",
        ];
        for raw in bad {
            assert!(parse_response(raw, false).is_err());
        }
    }

    #[test]
    fn maps_api_errors() {
        let raw = b"HTTP/1.1 409 Conflict\r\nContent-Length: 54\r\n\r\n{\"code\":\"23505\",\"message\":\"duplicate key\",\"hint\":null}";
        let error = parse_response(raw, false)
            .unwrap()
            .error_for_status()
            .unwrap_err();
        match error {
            Error::Api {
                status, message, ..
            } => {
                assert_eq!(status, 409);
                assert_eq!(message, "duplicate key");
            }
            other => panic!("unexpected {:?}", other),
        }
    }

    #[test]
    fn caps_response_size() {
        let data = vec![b'x'; 100];
        assert_eq!(read_capped(&mut data.as_slice(), 100).unwrap().len(), 100);
        assert!(read_capped(&mut data.as_slice(), 99).is_err());
    }

    #[test]
    fn refuses_https() {
        let error = Request::new(Method::Get, "https://abc.supabase.co/rest/v1/")
            .send()
            .unwrap_err();
        assert!(matches!(error, Error::TlsNotSupported(_)));
    }
}
