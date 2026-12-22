//! Sending requests over sockets.
//!
//! [`Transport`] is the seam: the client only ever calls `send` or
//! `send_to`, so you can swap in your own (to record traffic in tests, or to
//! go through another proxy). [`HttpTransport`] is the default. It keeps idle
//! connections in a small pool, streams bodies, honors timeouts and
//! cancellation, and can send `https://` requests through a local TLS bridge.

use crate::error::{Error, Result};
use crate::http::{Framing, Request, Response, encode_request, framing, parse_head};
use crate::sync::lock;
use crate::url::Url;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Sends a request and returns the response, whatever its status.
pub trait Transport: Send + Sync {
    fn send(&self, request: &Request) -> Result<Response>;

    /// Like `send`, but writes the body to `sink` as it arrives and returns
    /// the response with an empty body. The default buffers it first.
    fn send_to(&self, request: &Request, sink: &mut dyn Write) -> Result<Response> {
        let mut response = self.send(request)?;
        if response.is_success() {
            sink.write_all(response.body.as_slice())?;
            response.body = Vec::new();
        }
        Ok(response)
    }
}

// ------------------------------------------------------------ cancelling

struct CancelState {
    cancelled: AtomicBool,
    next_id: AtomicU64,
    streams: Mutex<Vec<(u64, TcpStream)>>,
}

/// Stops requests from another thread. Give a clone to
/// [`Request::cancel_with`](crate::http::Request::cancel_with) or
/// [`QueryBuilder::cancel_with`](crate::QueryBuilder::cancel_with), then call
/// [`CancelToken::cancel`]: the request fails with [`Error::Cancelled`].
#[derive(Clone)]
pub struct CancelToken {
    state: Arc<CancelState>,
}

impl Default for CancelToken {
    fn default() -> CancelToken {
        CancelToken::new()
    }
}

impl std::fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancelToken")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl PartialEq for CancelToken {
    fn eq(&self, other: &CancelToken) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }
}

impl CancelToken {
    pub fn new() -> CancelToken {
        CancelToken {
            state: Arc::new(CancelState {
                cancelled: AtomicBool::new(false),
                next_id: AtomicU64::new(0),
                streams: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Cancels every request that uses this token, now and later.
    pub fn cancel(&self) {
        self.state.cancelled.store(true, Ordering::SeqCst);
        let streams = lock(&self.state.streams);
        for pair in streams.iter() {
            // Unblocks a read or write that is waiting on the socket.
            let _ = pair.1.shutdown(Shutdown::Both);
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::SeqCst)
    }

    /// Sleeps for `duration`, or until the token is cancelled.
    pub(crate) fn sleep(&self, duration: Duration) {
        let started = Instant::now();
        while !self.is_cancelled() {
            let spent = started.elapsed();
            if spent >= duration {
                return;
            }
            let left = duration - spent;
            std::thread::sleep(if left < CANCEL_POLL {
                left
            } else {
                CANCEL_POLL
            });
        }
    }

    fn register(&self, stream: &TcpStream) -> Option<u64> {
        let clone = stream.try_clone().ok()?;
        let id = self.state.next_id.fetch_add(1, Ordering::SeqCst);
        lock(&self.state.streams).push((id, clone));
        // A cancel that came in just before registering must still win.
        if self.is_cancelled() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        Some(id)
    }

    fn unregister(&self, id: Option<u64>) {
        if let Some(id) = id {
            lock(&self.state.streams).retain(|pair| pair.0 != id);
        }
    }
}

// ------------------------------------------------------------ the default transport

/// How many idle connections we keep, across all hosts.
const MAX_IDLE: usize = 8;

/// Idle connections older than this are closed rather than reused.
const IDLE_SECONDS: u64 = 30;

struct Idle {
    /// Where the socket goes: `host:port`, or the bridge's address.
    target: String,
    stream: TcpStream,
    since: Instant,
}

/// The default transport: HTTP/1.1 over `std::net::TcpStream`.
pub struct HttpTransport {
    keep_alive: bool,
    /// `host:port` of a local TLS bridge for `https://` URLs.
    tls_bridge: Option<String>,
    idle: Mutex<Vec<Idle>>,
}

impl std::fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpTransport")
            .field("keep_alive", &self.keep_alive)
            .field("tls_bridge", &self.tls_bridge)
            .field("idle_connections", &lock(&self.idle).len())
            .finish()
    }
}

impl Default for HttpTransport {
    fn default() -> HttpTransport {
        HttpTransport::new()
    }
}

/// What went wrong in one exchange, and whether any of the response arrived.
struct Failure {
    error: Error,
    got_bytes: bool,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Failure {
        Failure {
            error,
            got_bytes: true,
        }
    }
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Failure {
        Failure {
            error: Error::from(error),
            got_bytes: true,
        }
    }
}

impl HttpTransport {
    /// One connection per request, closed after it.
    pub fn new() -> HttpTransport {
        HttpTransport {
            keep_alive: false,
            tls_bridge: None,
            idle: Mutex::new(Vec::new()),
        }
    }

    /// Reuses connections between requests.
    pub fn pooled() -> HttpTransport {
        let mut transport = HttpTransport::new();
        transport.keep_alive = true;
        transport
    }

    /// Sends `https://` requests to a TLS bridge at `address` (`host:port`)
    /// as plain HTTP. The bridge makes the TLS connection to the real host.
    /// See `docs/TLS.md`.
    pub fn with_tls_bridge(mut self, address: &str) -> HttpTransport {
        self.tls_bridge = Some(address.to_string());
        self
    }

    pub fn keeps_alive(&self) -> bool {
        self.keep_alive
    }

    /// How many idle connections are pooled now.
    pub fn idle_connections(&self) -> usize {
        lock(&self.idle).len()
    }

    fn target(&self, url: &Url, original: &str) -> Result<String> {
        if url.scheme.as_str() == "https" {
            return match &self.tls_bridge {
                Some(bridge) => Ok(bridge.clone()),
                None => Err(Error::TlsNotSupported(original.to_string())),
            };
        }
        if url.host.contains(':') {
            Ok(format!("[{}]:{}", url.host, url.port))
        } else {
            Ok(format!("{}:{}", url.host, url.port))
        }
    }

    /// An idle connection to `target` that the server hasn't closed.
    fn take_idle(&self, target: &str) -> Option<TcpStream> {
        let mut idle = lock(&self.idle);
        let mut found = None;
        let mut index = 0;
        while index < idle.len() {
            let fresh = idle[index].since.elapsed() < Duration::from_secs(IDLE_SECONDS);
            if !fresh {
                idle.remove(index);
                continue;
            }
            if idle[index].target.as_str() == target {
                found = Some(idle.remove(index).stream);
                break;
            }
            index += 1;
        }
        drop(idle);
        let stream = found?;
        if is_still_open(&stream) {
            Some(stream)
        } else {
            None
        }
    }

    fn put_idle(&self, target: &str, stream: TcpStream) {
        let mut idle = lock(&self.idle);
        if idle.len() >= MAX_IDLE {
            idle.remove(0);
        }
        idle.push(Idle {
            target: target.to_string(),
            stream,
            since: Instant::now(),
        });
    }

    /// A new connection to `url`'s server, or to the TLS bridge for an
    /// `https://` URL. For protocols that take over the socket, such as
    /// WebSocket.
    pub(crate) fn open(
        &self,
        url: &Url,
        original: &str,
        timeout: Option<Duration>,
    ) -> Result<TcpStream> {
        let target = self.target(url, original)?;
        HttpTransport::connect(target.as_str(), timeout)
    }

    fn connect(target: &str, timeout: Option<Duration>) -> Result<TcpStream> {
        let stream = match timeout {
            Some(limit) => {
                let mut last = Error::Io(format!("can't resolve {}", target));
                let mut connected = None;
                let addresses = std::net::ToSocketAddrs::to_socket_addrs(target)?;
                for address in addresses {
                    match TcpStream::connect_timeout(&address, limit) {
                        Ok(stream) => {
                            connected = Some(stream);
                            break;
                        }
                        Err(error) => last = Error::from(error),
                    }
                }
                match connected {
                    Some(stream) => stream,
                    None => return Err(last),
                }
            }
            None => TcpStream::connect(target)?,
        };
        let _ = stream.set_nodelay(true);
        Ok(stream)
    }

    fn exchange(&self, request: &Request, mut sink: Option<&mut dyn Write>) -> Result<Response> {
        if let Some(token) = &request.cancel {
            if token.is_cancelled() {
                return Err(Error::Cancelled);
            }
        }
        request.check_headers()?;
        let url = Url::parse(request.url.as_str())?;
        let target = self.target(&url, request.url.as_str())?;
        let wire = encode_request(request, &url, self.keep_alive);
        let timeout = if request.limits.timeout_seconds == 0 {
            None
        } else {
            Some(Duration::from_secs(request.limits.timeout_seconds))
        };

        let mut attempt = 0;
        loop {
            let reused = if self.keep_alive && attempt == 0 {
                self.take_idle(target.as_str())
            } else {
                None
            };
            let was_reused = reused.is_some();
            let mut stream = match reused {
                Some(stream) => stream,
                None => HttpTransport::connect(target.as_str(), timeout)?,
            };
            // With a cancel token, wake up often to check it.
            let read_timeout = match (&request.cancel, timeout) {
                (Some(_), Some(limit)) if limit > CANCEL_POLL => Some(CANCEL_POLL),
                (Some(_), None) => Some(CANCEL_POLL),
                _ => timeout,
            };
            stream.set_read_timeout(read_timeout)?;
            stream.set_write_timeout(timeout)?;
            let context = ReadContext {
                idle: timeout,
                cancel: request.cancel.as_ref(),
            };

            let registration = match &request.cancel {
                Some(token) => token.register(&stream),
                None => None,
            };
            let result = round_trip(
                &mut stream,
                wire.as_slice(),
                request.method == crate::http::Method::Head,
                request.limits.max_response_bytes,
                sink.as_deref_mut(),
                &context,
            );
            if let Some(token) = &request.cancel {
                token.unregister(registration);
                if token.is_cancelled() {
                    return Err(Error::Cancelled);
                }
            }

            match result {
                Ok((response, reusable)) => {
                    if reusable && self.keep_alive {
                        self.put_idle(target.as_str(), stream);
                    }
                    return Ok(response);
                }
                Err(failure) => {
                    // A pooled connection that the server had closed: nothing
                    // came back, so an idempotent request can go again.
                    if was_reused && !failure.got_bytes && request.method.is_idempotent() {
                        attempt += 1;
                        continue;
                    }
                    return Err(failure.error);
                }
            }
        }
    }
}

/// Whether the server still has this idle connection open.
fn is_still_open(stream: &TcpStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return false;
    }
    let mut probe = [0u8; 1];
    let open = match stream.peek(&mut probe) {
        Ok(_) => false, // 0 is a close; anything else is data we didn't ask for
        Err(error) => error.kind() == ErrorKind::WouldBlock,
    };
    stream.set_nonblocking(false).is_ok() && open
}

/// How long reads may wait, and what can stop them.
struct ReadContext<'a> {
    /// The longest one read may wait for data. `None` waits forever.
    idle: Option<Duration>,
    cancel: Option<&'a CancelToken>,
}

/// How often a read, or a wait before a retry, checks for cancellation.
const CANCEL_POLL: Duration = Duration::from_millis(100);

/// Reads some bytes, waiting at most `context.idle`, and gives up early if
/// the request is cancelled. The socket's own read timeout is short when a
/// cancel token is set, so we wake up to check it; that works on every
/// platform, unlike interrupting a blocked read.
fn read_some(
    stream: &mut TcpStream,
    buffer: &mut [u8],
    context: &ReadContext<'_>,
) -> Result<usize> {
    let started = Instant::now();
    loop {
        match stream.read(buffer) {
            Ok(count) => return Ok(count),
            Err(error) => match error.kind() {
                ErrorKind::Interrupted => continue,
                ErrorKind::WouldBlock | ErrorKind::TimedOut => {
                    if let Some(token) = context.cancel {
                        if token.is_cancelled() {
                            return Err(Error::Cancelled);
                        }
                    }
                    match context.idle {
                        Some(idle) if started.elapsed() >= idle => return Err(Error::Timeout),
                        _ => continue,
                    }
                }
                _ => {
                    if let Some(token) = context.cancel {
                        if token.is_cancelled() {
                            return Err(Error::Cancelled);
                        }
                    }
                    return Err(Error::from(error));
                }
            },
        }
    }
}

/// Writes the request and reads one response. Gives the response and
/// whether the connection can carry another request.
fn round_trip(
    stream: &mut TcpStream,
    wire: &[u8],
    no_body: bool,
    max_body: usize,
    sink: Option<&mut (dyn Write + '_)>,
    context: &ReadContext<'_>,
) -> std::result::Result<(Response, bool), Failure> {
    if let Err(error) = stream.write_all(wire) {
        return Err(Failure {
            error: Error::from(error),
            got_bytes: false,
        });
    }
    let _ = stream.flush();

    let mut buffer = vec![0u8; 16 * 1024];
    let mut pending: Vec<u8> = Vec::new();
    let mut got_bytes = false;

    // Read heads until a final (non-1xx) one.
    let head = loop {
        if let Some((head, used)) = parse_head(pending.as_slice())? {
            pending.drain(..used);
            if head.status < 200 {
                continue;
            }
            break head;
        }
        let count = match read_some(stream, buffer.as_mut_slice(), context) {
            Ok(count) => count,
            Err(error) => return Err(Failure { error, got_bytes }),
        };
        if count == 0 {
            return Err(Failure {
                error: Error::Io("the server closed the connection".to_string()),
                got_bytes,
            });
        }
        got_bytes = true;
        pending.extend_from_slice(&buffer[..count]);
    };

    let framing = framing(&head, no_body)?;
    // Only a success streams; an error's body is kept for its message.
    let sink = if (200..300).contains(&head.status) {
        sink
    } else {
        None
    };
    let mut body = BodySink::new(sink, max_body);
    let mut reusable = head.keeps_alive();
    match framing {
        Framing::Empty => {
            reusable = reusable && pending.is_empty();
        }
        Framing::Length(length) => {
            let mut left = length;
            let first = if pending.len() < left {
                pending.len()
            } else {
                left
            };
            body.write(&pending[..first])?;
            left -= first;
            reusable = reusable && pending.len() == first;
            while left > 0 {
                let want = if left < buffer.len() {
                    left
                } else {
                    buffer.len()
                };
                let count = read_some(stream, &mut buffer[..want], context)?;
                if count == 0 {
                    return Err(Failure::from(Error::Protocol(
                        "the body is shorter than its Content-Length".to_string(),
                    )));
                }
                body.write(&buffer[..count])?;
                left -= count;
            }
        }
        Framing::Chunked => {
            let mut decoder = crate::http::ChunkedDecoder::new();
            let mut decoded = Vec::new();
            let used = decoder.feed(pending.as_slice(), &mut decoded)?;
            body.write(decoded.as_slice())?;
            reusable = reusable && used == pending.len();
            while !decoder.is_done() {
                let count = read_some(stream, buffer.as_mut_slice(), context)?;
                if count == 0 {
                    if decoder.saw_last_chunk() {
                        reusable = false;
                        break;
                    }
                    return Err(Failure::from(Error::Protocol(
                        "the body ended inside a chunk".to_string(),
                    )));
                }
                decoded.clear();
                let used = decoder.feed(&buffer[..count], &mut decoded)?;
                body.write(decoded.as_slice())?;
                if used != count {
                    reusable = false;
                }
            }
        }
        Framing::UntilClose => {
            reusable = false;
            body.write(pending.as_slice())?;
            loop {
                let count = read_some(stream, buffer.as_mut_slice(), context)?;
                if count == 0 {
                    break;
                }
                body.write(&buffer[..count])?;
            }
        }
    }

    Ok((
        Response {
            status: head.status,
            reason: head.reason,
            headers: head.headers,
            body: body.finish(),
        },
        reusable,
    ))
}

/// Where a body goes: into memory up to a cap, or straight to a writer.
struct BodySink<'a, 'b> {
    sink: Option<&'a mut (dyn Write + 'b)>,
    buffered: Vec<u8>,
    max: usize,
}

impl<'a, 'b> BodySink<'a, 'b> {
    fn new(sink: Option<&'a mut (dyn Write + 'b)>, max: usize) -> BodySink<'a, 'b> {
        BodySink {
            sink,
            buffered: Vec::new(),
            max,
        }
    }

    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        match &mut self.sink {
            Some(sink) => {
                sink.write_all(bytes)?;
                Ok(())
            }
            None => {
                if self.buffered.len().saturating_add(bytes.len()) > self.max {
                    return Err(Error::Protocol(format!(
                        "the response is larger than the limit of {} bytes",
                        self.max
                    )));
                }
                self.buffered.extend_from_slice(bytes);
                Ok(())
            }
        }
    }

    fn finish(self) -> Vec<u8> {
        self.buffered
    }
}

impl Transport for HttpTransport {
    fn send(&self, request: &Request) -> Result<Response> {
        self.exchange(request, None)
    }

    /// Streams the body of a successful response into `sink`. An error
    /// response is buffered instead, so its message can be read.
    fn send_to(&self, request: &Request, sink: &mut dyn Write) -> Result<Response> {
        self.exchange(request, Some(sink))
    }
}
