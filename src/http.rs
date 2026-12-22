//! HTTP/1.1 messages: requests, responses, and the pure functions that
//! encode and parse them. Nothing here touches a socket; that is
//! [`crate::transport`]. Keeping the protocol pure is what lets it be tested
//! byte for byte, fuzzed, and later proved.

use crate::error::{ApiError, Error, Result};
use crate::json::Json;
use crate::transport::{CancelToken, HttpTransport, Transport};
use crate::url::Url;
use std::fmt;

pub const USER_AGENT: &str = concat!("supabase-rattle/", env!("CARGO_PKG_VERSION"));

/// How long a connect, read or write may wait, by default.
pub const DEFAULT_TIMEOUT_SECONDS: u64 = 30;

/// The largest response we read, by default: 64 MiB.
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// The largest response head (status line and headers) we accept.
pub const MAX_HEAD_BYTES: usize = 64 * 1024;

/// The longest a chunk-size or trailer line may be.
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

    /// Whether sending the request twice has the same effect as once, so a
    /// retry is safe.
    pub fn is_idempotent(&self) -> bool {
        matches!(
            self,
            Method::Get | Method::Head | Method::Put | Method::Delete
        )
    }
}

/// Bounds on one exchange, so a slow or misbehaving server can't hang the
/// program or fill its memory.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// Seconds that a connect, read or write may wait. 0 means forever.
    pub timeout_seconds: u64,
    /// The most bytes of response body that we buffer.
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

/// Header names whose values are secrets, and are never printed.
const SECRET_HEADERS: [&str; 4] = ["apikey", "authorization", "cookie", "x-signature"];

pub fn is_secret_header(name: &str) -> bool {
    SECRET_HEADERS
        .iter()
        .any(|secret| name.eq_ignore_ascii_case(secret))
}

#[derive(Clone, PartialEq)]
pub struct Request {
    pub method: Method,
    /// The full URL, as `http://localhost:54321/rest/v1/todos?select=*`.
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub limits: Limits,
    /// Lets another thread stop the request.
    pub cancel: Option<CancelToken>,
}

/// Prints the request with secret headers redacted, so logging one is safe.
impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut headers = Vec::new();
        for pair in self.headers.iter() {
            let value = if is_secret_header(pair.0.as_str()) {
                "[redacted]".to_string()
            } else {
                pair.1.clone()
            };
            headers.push((pair.0.clone(), value));
        }
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &headers)
            .field("body_bytes", &self.body.len())
            .field("limits", &self.limits)
            .finish()
    }
}

impl Request {
    pub fn new(method: Method, url: &str) -> Request {
        Request {
            method,
            url: url.to_string(),
            headers: Vec::new(),
            body: Vec::new(),
            limits: Limits::default(),
            cancel: None,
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

    pub fn remove_header(&mut self, name: &str) {
        self.headers
            .retain(|pair| !pair.0.as_str().eq_ignore_ascii_case(name));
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

    pub fn cancel_with(mut self, token: &CancelToken) -> Request {
        self.cancel = Some(token.clone());
        self
    }

    /// Refuses a header that can't be sent as it is, such as a value with a
    /// line break. The error names the header but not its value, which may be
    /// a secret.
    pub fn check_headers(&self) -> Result<()> {
        for pair in self.headers.iter() {
            if !is_valid_header(pair.0.as_str(), pair.1.as_str()) {
                return Err(Error::InvalidInput(format!(
                    "the header {:?} has a character that HTTP doesn't allow",
                    pair.0
                )));
            }
        }
        Ok(())
    }

    /// Sends the request on a fresh connection with no pooling, retries or
    /// TLS bridge. A [`crate::Client`] is usually what you want instead.
    pub fn send(&self) -> Result<Response> {
        HttpTransport::new().send(self)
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

    /// Turns a status outside 200..=299 into [`Error::Api`], with the
    /// service's message, code, details and hint.
    pub fn error_for_status(self) -> Result<Response> {
        if self.is_success() {
            return Ok(self);
        }
        Err(Error::Api(Box::new(ApiError::from_body(
            self.status,
            self.reason.as_str(),
            self.body.as_slice(),
        ))))
    }
}

pub fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    for pair in headers.iter() {
        if pair.0.as_str().eq_ignore_ascii_case(name) {
            return Some(pair.1.as_str());
        }
    }
    None
}

// ------------------------------------------------------------ encoding

/// The bytes of a request, ready to write to the socket. With `keep_alive`
/// the connection may be reused; without it the server closes it.
pub fn encode_request(request: &Request, url: &Url, keep_alive: bool) -> Vec<u8> {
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
        // A line break in a name or value would let it add headers of its own.
        // Sending refuses these first, with `Request::check_headers`.
        if !is_valid_header(name, pair.1.as_str()) {
            continue;
        }
        push(name, pair.1.as_str());
    }
    let needs_length = !request.body.is_empty()
        || matches!(request.method, Method::Post | Method::Put | Method::Patch);
    if needs_length {
        push("Content-Length", request.body.len().to_string().as_str());
    }
    push(
        "Connection",
        if keep_alive { "keep-alive" } else { "close" },
    );
    head.push_str("\r\n");

    let mut out = head.into_bytes();
    out.extend_from_slice(request.body.as_slice());
    out
}

/// A header name must be a token, and a value must have no line breaks or
/// other control characters but tab.
pub fn is_valid_header(name: &str, value: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
        && value
            .bytes()
            .all(|byte| byte == b'\t' || (byte >= 0x20 && byte != 0x7f))
}

// ------------------------------------------------------------ parsing

fn protocol(what: &str) -> Error {
    Error::Protocol(what.to_string())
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

/// A response's status line and headers.
#[derive(Debug, Clone, PartialEq)]
pub struct Head {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    /// `HTTP/1.0`, which closes the connection unless it says otherwise.
    pub is_http_1_0: bool,
}

impl Head {
    pub fn header(&self, name: &str) -> Option<&str> {
        find_header(&self.headers, name)
    }

    /// Whether the server will keep the connection open after this response.
    pub fn keeps_alive(&self) -> bool {
        match self.header("Connection") {
            Some(value) => {
                let value = value.to_ascii_lowercase();
                if value.contains("close") {
                    false
                } else {
                    !self.is_http_1_0 || value.contains("keep-alive")
                }
            }
            None => !self.is_http_1_0,
        }
    }
}

/// Parses a response head at the start of `raw`. Gives `None` if more bytes
/// are needed, or the head and how many bytes it took, blank line included.
pub fn parse_head(raw: &[u8]) -> Result<Option<(Head, usize)>> {
    let end = match find_subslice(raw, b"\r\n\r\n", 0) {
        Some(end) => end,
        None => {
            if raw.len() > MAX_HEAD_BYTES {
                return Err(protocol("the response headers are too large"));
            }
            return Ok(None);
        }
    };
    if end > MAX_HEAD_BYTES {
        return Err(protocol("the response headers are too large"));
    }
    let text = match std::str::from_utf8(&raw[..end]) {
        Ok(text) => text,
        Err(_) => return Err(protocol("the headers aren't UTF-8")),
    };
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let (status, reason, is_http_1_0) = parse_status_line(status_line)?;

    let mut headers = Vec::new();
    for line in lines {
        match line.find(':') {
            Some(colon) => {
                let name = line[..colon].trim().to_string();
                let value = line[colon + 1..].trim().to_string();
                if name.is_empty() {
                    return Err(protocol("a header has no name"));
                }
                headers.push((name, value));
            }
            None => return Err(protocol("a header line has no ':'")),
        }
    }
    Ok(Some((
        Head {
            status,
            reason,
            headers,
            is_http_1_0,
        },
        end + 4,
    )))
}

fn parse_status_line(line: &str) -> Result<(u16, String, bool)> {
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
    Ok((status, reason, version == "HTTP/1.0"))
}

/// How a response's body is delimited.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Framing {
    /// No body at all.
    Empty,
    /// Exactly this many bytes.
    Length(usize),
    /// `Transfer-Encoding: chunked`.
    Chunked,
    /// Everything until the server closes the connection.
    UntilClose,
}

/// The framing of a final response. `no_body` is for a `HEAD` request.
pub fn framing(head: &Head, no_body: bool) -> Result<Framing> {
    if no_body || head.status == 204 || head.status == 304 || head.status < 200 {
        return Ok(Framing::Empty);
    }
    if let Some(encoding) = head.header("Transfer-Encoding") {
        if encoding.to_ascii_lowercase().contains("chunked") {
            return Ok(Framing::Chunked);
        }
    }
    match head.header("Content-Length") {
        Some(length) => match length.parse::<usize>() {
            Ok(length) => Ok(Framing::Length(length)),
            Err(_) => Err(protocol("a bad Content-Length")),
        },
        None => Ok(Framing::UntilClose),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ChunkState {
    /// Reading a chunk-size line.
    Size,
    /// This many bytes of chunk data are left.
    Data(usize),
    /// After the data: expecting `\r` (0) or `\n` (1).
    DataEnd(u8),
    /// After the last chunk: reading trailer lines until a blank one.
    Trailers,
    Done,
}

/// Decodes a chunked body as its bytes arrive, so it can be streamed.
#[derive(Debug, Clone)]
pub struct ChunkedDecoder {
    state: ChunkState,
    line: Vec<u8>,
}

impl Default for ChunkedDecoder {
    fn default() -> ChunkedDecoder {
        ChunkedDecoder::new()
    }
}

impl ChunkedDecoder {
    pub fn new() -> ChunkedDecoder {
        ChunkedDecoder {
            state: ChunkState::Size,
            line: Vec::new(),
        }
    }

    /// Whether the whole body, trailers included, has been read.
    pub fn is_done(&self) -> bool {
        self.state == ChunkState::Done
    }

    /// Whether the last (empty) chunk has been read, even if its trailers
    /// haven't.
    pub fn saw_last_chunk(&self) -> bool {
        self.state == ChunkState::Trailers || self.state == ChunkState::Done
    }

    /// Takes bytes from `input`, appends the data that they carry to `out`,
    /// and returns how many bytes it took. It stops at the end of the body.
    pub fn feed(&mut self, input: &[u8], out: &mut Vec<u8>) -> Result<usize> {
        let mut at = 0;
        while at < input.len() && self.state != ChunkState::Done {
            match self.state {
                ChunkState::Size | ChunkState::Trailers => {
                    let byte = input[at];
                    at += 1;
                    if byte != b'\n' {
                        if self.line.len() >= MAX_LINE {
                            return Err(protocol("a chunk line is too long"));
                        }
                        self.line.push(byte);
                        continue;
                    }
                    if self.line.last() == Some(&b'\r') {
                        self.line.pop();
                    }
                    if self.state == ChunkState::Trailers {
                        if self.line.is_empty() {
                            self.state = ChunkState::Done;
                        }
                        self.line.clear();
                        continue;
                    }
                    // Leave out any `;extension`.
                    let mut digits_end = 0;
                    while digits_end < self.line.len() && self.line[digits_end] != b';' {
                        digits_end += 1;
                    }
                    let size = parse_hex(&self.line[..digits_end])?;
                    self.line.clear();
                    self.state = if size == 0 {
                        ChunkState::Trailers
                    } else {
                        ChunkState::Data(size)
                    };
                }
                ChunkState::Data(left) => {
                    let available = input.len() - at;
                    let take = if available < left { available } else { left };
                    out.extend_from_slice(&input[at..at + take]);
                    at += take;
                    self.state = if take == left {
                        ChunkState::DataEnd(0)
                    } else {
                        ChunkState::Data(left - take)
                    };
                }
                ChunkState::DataEnd(seen) => {
                    let expected = if seen == 0 { b'\r' } else { b'\n' };
                    if input[at] != expected {
                        return Err(protocol("a chunk doesn't end with CRLF"));
                    }
                    at += 1;
                    self.state = if seen == 0 {
                        ChunkState::DataEnd(1)
                    } else {
                        ChunkState::Size
                    };
                }
                ChunkState::Done => {}
            }
        }
        Ok(at)
    }
}

/// Decodes a whole `Transfer-Encoding: chunked` body.
pub fn decode_chunked(raw: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = ChunkedDecoder::new();
    let mut out = Vec::new();
    decoder.feed(raw, &mut out)?;
    if decoder.saw_last_chunk() {
        Ok(out)
    } else {
        Err(protocol("the body ended inside a chunk"))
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

/// Parses a whole response, as read up to the server closing the connection.
/// `no_body` is for a `HEAD` request. Informational (1xx) responses before
/// the final one are skipped.
pub fn parse_response(raw: &[u8], no_body: bool) -> Result<Response> {
    let mut start = 0;
    loop {
        let (head, used) = match parse_head(&raw[start..])? {
            Some(parsed) => parsed,
            None => return Err(protocol("the response ended inside its headers")),
        };
        let body_start = start + used;
        if head.status < 200 {
            start = body_start;
            continue;
        }
        let rest = &raw[body_start..];
        let body = match framing(&head, no_body)? {
            Framing::Empty => Vec::new(),
            Framing::Length(length) => {
                if rest.len() < length {
                    return Err(protocol("the body is shorter than its Content-Length"));
                }
                rest[..length].to_vec()
            }
            Framing::Chunked => decode_chunked(rest)?,
            Framing::UntilClose => rest.to_vec(),
        };
        return Ok(Response {
            status: head.status,
            reason: head.reason,
            headers: head.headers,
            body,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_a_json_post() {
        let request = Request::new(Method::Post, "http://localhost:54321/rest/v1/todos")
            .header("apikey", "k")
            .header("User-Agent", "test")
            .json(&Json::object().set("title", "x"));
        let url = Url::parse(request.url.as_str()).unwrap();
        let wire = String::from_utf8(encode_request(&request, &url, false)).unwrap();
        assert_eq!(
            wire,
            "POST /rest/v1/todos HTTP/1.1\r\n\
             Host: localhost:54321\r\n\
             Accept: application/json\r\n\
             apikey: k\r\n\
             User-Agent: test\r\n\
             Content-Type: application/json\r\n\
             Content-Length: 13\r\n\
             Connection: close\r\n\r\n\
             {\"title\":\"x\"}"
        );
        let kept = String::from_utf8(encode_request(&request, &url, true)).unwrap();
        assert!(kept.contains("Connection: keep-alive\r\n"));
    }

    #[test]
    fn drops_bad_headers() {
        let request = Request::new(Method::Get, "http://h/")
            .header("x-evil", "a\r\nInjected: yes")
            .header("bad name", "v")
            .header("x-ok", "fine\tvalue");
        let url = Url::parse("http://h/").unwrap();
        let wire = String::from_utf8(encode_request(&request, &url, false)).unwrap();
        assert!(!wire.contains("Injected"));
        assert!(!wire.contains("bad name"));
        assert!(wire.contains("x-ok: fine\tvalue\r\n"));
    }

    #[test]
    fn redacts_secrets_in_debug() {
        let request = Request::new(Method::Get, "http://h/")
            .header("apikey", "sb_secret_abc")
            .header("Authorization", "Bearer jwt");
        let printed = format!("{:?}", request);
        assert!(!printed.contains("sb_secret_abc"));
        assert!(!printed.contains("jwt"));
        assert!(printed.contains("[redacted]"));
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
    fn decodes_chunks_fed_one_byte_at_a_time() {
        let raw = b"3\r\nabc\r\n10\r\n0123456789abcdef\r\n0\r\nX-Trailer: 1\r\n\r\nNEXT";
        let mut decoder = ChunkedDecoder::new();
        let mut out = Vec::new();
        let mut used = 0;
        for byte in raw.iter() {
            if decoder.is_done() {
                break;
            }
            used += decoder.feed(&[*byte], &mut out).unwrap();
        }
        assert!(decoder.is_done());
        assert_eq!(out, b"abc0123456789abcdef".to_vec());
        assert_eq!(&raw[used..], b"NEXT");
    }

    #[test]
    fn knows_when_connections_stay_open() {
        let (head, _) = parse_head(b"HTTP/1.1 200 OK\r\n\r\n").unwrap().unwrap();
        assert!(head.keeps_alive());
        let (head, _) = parse_head(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
            .unwrap()
            .unwrap();
        assert!(!head.keeps_alive());
        let (head, _) = parse_head(b"HTTP/1.0 200 OK\r\n\r\n").unwrap().unwrap();
        assert!(!head.keeps_alive());
        assert_eq!(parse_head(b"HTTP/1.1 200 OK\r\nPartial").unwrap(), None);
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
        let bad: [&[u8]; 7] = [
            b"",
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n",
            b"SMTP 200 OK\r\n\r\n",
            b"HTTP/1.1 2x0 OK\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nabc",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffffffff\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabcXY",
        ];
        for raw in bad {
            assert!(parse_response(raw, false).is_err());
        }
        let mut huge = b"HTTP/1.1 200 OK\r\n".to_vec();
        huge.extend_from_slice(vec![b'a'; MAX_HEAD_BYTES + 1].as_slice());
        assert!(parse_head(huge.as_slice()).is_err());
    }

    #[test]
    fn maps_api_errors() {
        let raw = b"HTTP/1.1 409 Conflict\r\nContent-Length: 54\r\n\r\n{\"code\":\"23505\",\"message\":\"duplicate key\",\"hint\":null}";
        let error = parse_response(raw, false)
            .unwrap()
            .error_for_status()
            .unwrap_err();
        match error {
            Error::Api(api) => {
                assert_eq!(api.status, 409);
                assert_eq!(api.message, "duplicate key");
                assert_eq!(api.code.as_deref(), Some("23505"));
            }
            other => panic!("unexpected {:?}", other),
        }
    }

    #[test]
    fn refuses_https_without_a_bridge() {
        let error = Request::new(Method::Get, "https://abc.supabase.co/rest/v1/")
            .send()
            .unwrap_err();
        assert!(matches!(error, Error::TlsNotSupported(_)));
    }
}
