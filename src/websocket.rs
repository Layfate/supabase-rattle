//! A small WebSocket client (RFC 6455), for Realtime. `wss://` goes through
//! the TLS bridge like `https://` does.

use crate::error::{Error, Result};
use crate::http::{USER_AGENT, find_header, is_valid_header, parse_head};
use crate::transport::HttpTransport;
use crate::url::Url;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::{Duration, Instant};

const ACCEPT_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// The largest message we accept, by default.
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Opcode {
    Continuation,
    Text,
    Binary,
    Close,
    Ping,
    Pong,
}

impl Opcode {
    fn from_bits(bits: u8) -> Option<Opcode> {
        match bits {
            0x0 => Some(Opcode::Continuation),
            0x1 => Some(Opcode::Text),
            0x2 => Some(Opcode::Binary),
            0x8 => Some(Opcode::Close),
            0x9 => Some(Opcode::Ping),
            0xA => Some(Opcode::Pong),
            _ => None,
        }
    }

    fn bits(&self) -> u8 {
        match self {
            Opcode::Continuation => 0x0,
            Opcode::Text => 0x1,
            Opcode::Binary => 0x2,
            Opcode::Close => 0x8,
            Opcode::Ping => 0x9,
            Opcode::Pong => 0xA,
        }
    }

    fn is_control(&self) -> bool {
        matches!(self, Opcode::Close | Opcode::Ping | Opcode::Pong)
    }
}

/// One frame on the wire.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub fin: bool,
    pub opcode: Opcode,
    pub masked: bool,
    /// Unmasked.
    pub payload: Vec<u8>,
}

/// A whole message.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    /// The peer is closing, with a status code and a reason.
    Close(Option<u16>, String),
}

/// Encodes a frame. Clients must mask (`Some(mask)`); servers must not.
pub fn encode_frame(opcode: Opcode, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | opcode.bits());
    let mask_bit: u8 = if mask.is_some() { 0x80 } else { 0 };
    let length = payload.len();
    if length < 126 {
        out.push(mask_bit | length as u8);
    } else if length <= 0xFFFF {
        out.push(mask_bit | 126);
        out.extend_from_slice(&(length as u16).to_be_bytes());
    } else {
        out.push(mask_bit | 127);
        out.extend_from_slice(&(length as u64).to_be_bytes());
    }
    match mask {
        Some(key) => {
            out.extend_from_slice(&key);
            for (index, byte) in payload.iter().enumerate() {
                out.push(*byte ^ key[index % 4]);
            }
        }
        None => out.extend_from_slice(payload),
    }
    out
}

/// Parses one frame from the front of `raw`. `Ok(None)` means more bytes
/// are needed. Returns the frame and how many bytes it used.
pub fn parse_frame(raw: &[u8], max_payload: usize) -> Result<Option<(Frame, usize)>> {
    if raw.len() < 2 {
        return Ok(None);
    }
    let first = raw[0];
    let second = raw[1];
    if first & 0x70 != 0 {
        return Err(Error::Protocol(
            "a WebSocket frame uses reserved bits".to_string(),
        ));
    }
    let opcode = match Opcode::from_bits(first & 0x0F) {
        Some(opcode) => opcode,
        None => {
            return Err(Error::Protocol(format!(
                "unknown WebSocket opcode {}",
                first & 0x0F
            )));
        }
    };
    let fin = first & 0x80 != 0;
    let masked = second & 0x80 != 0;
    let mut at: usize = 2;
    let length: u64 = match second & 0x7F {
        126 => {
            if raw.len() < 4 {
                return Ok(None);
            }
            at = 4;
            u16::from_be_bytes([raw[2], raw[3]]) as u64
        }
        127 => {
            if raw.len() < 10 {
                return Ok(None);
            }
            at = 10;
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&raw[2..10]);
            u64::from_be_bytes(bytes)
        }
        short => short as u64,
    };
    if opcode.is_control() && (length > 125 || !fin) {
        return Err(Error::Protocol(
            "a WebSocket control frame is too long or fragmented".to_string(),
        ));
    }
    if length > max_payload as u64 {
        return Err(Error::Protocol(format!(
            "a WebSocket frame of {} bytes is larger than the limit of {}",
            length, max_payload
        )));
    }
    let length = length as usize;
    let mut key = [0u8; 4];
    if masked {
        if raw.len() < at + 4 {
            return Ok(None);
        }
        key.copy_from_slice(&raw[at..at + 4]);
        at += 4;
    }
    if raw.len() - at < length {
        return Ok(None);
    }
    let mut payload = raw[at..at + length].to_vec();
    if masked {
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= key[index % 4];
        }
    }
    Ok(Some((
        Frame {
            fin,
            opcode,
            masked,
            payload,
        },
        at + length,
    )))
}

/// The `Sec-WebSocket-Accept` value for a key.
pub fn accept_key(key: &str) -> String {
    let mut joined = String::from(key);
    joined.push_str(ACCEPT_GUID);
    crate::base64::encode(&crate::sha1::sha1(joined.as_bytes()))
}

/// An open WebSocket connection.
#[derive(Debug)]
pub struct WebSocket {
    stream: TcpStream,
    /// Bytes read but not yet parsed.
    buffer: Vec<u8>,
    /// A fragmented message in progress.
    partial: Option<(Opcode, Vec<u8>)>,
    max_message_bytes: usize,
    closed: bool,
}

impl WebSocket {
    /// Opens `url` (`ws://` or `wss://`), sending `headers` with the
    /// handshake. A `wss://` URL needs `tls_bridge`.
    pub fn connect(
        url: &str,
        headers: &[(String, String)],
        tls_bridge: Option<&str>,
        timeout: Option<Duration>,
    ) -> Result<WebSocket> {
        let http_url = if let Some(rest) = url.strip_prefix("wss://") {
            format!("https://{}", rest)
        } else if let Some(rest) = url.strip_prefix("ws://") {
            format!("http://{}", rest)
        } else {
            return Err(Error::InvalidUrl(format!(
                "{} isn't a ws:// or wss:// URL",
                url
            )));
        };
        let parsed = Url::parse(http_url.as_str())?;
        let mut transport = HttpTransport::new();
        if let Some(bridge) = tls_bridge {
            transport = transport.with_tls_bridge(bridge);
        }
        let mut stream = transport.open(&parsed, url, timeout)?;
        stream.set_read_timeout(timeout)?;
        stream.set_write_timeout(timeout)?;

        let key = crate::base64::encode(crate::random::nonce_bytes(16).as_slice());
        let mut wire = String::new();
        wire.push_str(format!("GET {} HTTP/1.1\r\n", parsed.target).as_str());
        wire.push_str(format!("Host: {}\r\n", parsed.host_header()).as_str());
        wire.push_str("Upgrade: websocket\r\nConnection: Upgrade\r\n");
        wire.push_str(format!("Sec-WebSocket-Key: {}\r\n", key).as_str());
        wire.push_str("Sec-WebSocket-Version: 13\r\n");
        wire.push_str(format!("User-Agent: {}\r\n", USER_AGENT).as_str());
        for pair in headers.iter() {
            let name = pair.0.as_str();
            let value = pair.1.as_str();
            if !is_valid_header(name, value) {
                return Err(Error::InvalidInput(format!(
                    "the header {:?} has a character that HTTP doesn't allow",
                    name
                )));
            }
            wire.push_str(format!("{}: {}\r\n", name, value).as_str());
        }
        wire.push_str("\r\n");
        stream.write_all(wire.as_bytes())?;

        let mut raw: Vec<u8> = Vec::new();
        let mut chunk = vec![0u8; 4096];
        let (head, used) = loop {
            if let Some(parsed_head) = parse_head(raw.as_slice())? {
                break parsed_head;
            }
            let count = stream.read(chunk.as_mut_slice())?;
            if count == 0 {
                return Err(Error::Protocol(
                    "the server closed the connection during the WebSocket handshake".to_string(),
                ));
            }
            raw.extend_from_slice(&chunk[..count]);
        };
        if head.status != 101 {
            let body = String::from_utf8_lossy(&raw[used..]).to_string();
            return Err(Error::Api(Box::new(crate::error::ApiError::from_body(
                head.status,
                head.reason.as_str(),
                body.as_bytes(),
            ))));
        }
        let upgrade = find_header(&head.headers, "Upgrade").unwrap_or("");
        let accept = find_header(&head.headers, "Sec-WebSocket-Accept").unwrap_or("");
        if !upgrade.eq_ignore_ascii_case("websocket") || accept != accept_key(key.as_str()).as_str()
        {
            return Err(Error::Protocol(
                "the server's WebSocket handshake is wrong".to_string(),
            ));
        }
        let _ = stream.set_nodelay(true);
        Ok(WebSocket {
            stream,
            buffer: raw[used..].to_vec(),
            partial: None,
            max_message_bytes: DEFAULT_MAX_MESSAGE_BYTES,
            closed: false,
        })
    }

    pub fn max_message_bytes(mut self, bytes: usize) -> WebSocket {
        self.max_message_bytes = bytes;
        self
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    fn send_frame(&mut self, opcode: Opcode, payload: &[u8]) -> Result<()> {
        if self.closed {
            return Err(Error::Protocol("the WebSocket is closed".to_string()));
        }
        let bytes = crate::random::nonce_bytes(4);
        let mask = [bytes[0], bytes[1], bytes[2], bytes[3]];
        let wire = encode_frame(opcode, payload, Some(mask));
        self.stream.write_all(wire.as_slice())?;
        Ok(())
    }

    pub fn send_text(&mut self, text: &str) -> Result<()> {
        self.send_frame(Opcode::Text, text.as_bytes())
    }

    pub fn send_binary(&mut self, data: &[u8]) -> Result<()> {
        self.send_frame(Opcode::Binary, data)
    }

    pub fn ping(&mut self, data: &[u8]) -> Result<()> {
        self.send_frame(Opcode::Ping, data)
    }

    /// Starts the closing handshake, then shuts the socket.
    pub fn close(&mut self, code: u16, reason: &str) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        let mut payload = code.to_be_bytes().to_vec();
        payload.extend_from_slice(reason.as_bytes());
        let result = self.send_frame(Opcode::Close, payload.as_slice());
        self.closed = true;
        let _ = self.stream.shutdown(Shutdown::Both);
        result
    }

    /// The next message, waiting at most `wait` (`None` waits forever).
    /// `Ok(None)` means nothing came in time. Pings are answered here and
    /// also returned, so callers can see the link is alive. A `wait` of zero
    /// polls: it takes what has already arrived.
    pub fn read(&mut self, wait: Option<Duration>) -> Result<Option<Message>> {
        let started = Instant::now();
        let mut chunk = vec![0u8; 16 * 1024];
        let mut has_read = false;
        loop {
            if let Some(message) = self.next_buffered()? {
                return Ok(Some(message));
            }
            if self.closed {
                return Err(Error::Realtime("the WebSocket is closed".to_string()));
            }
            let remaining = match wait {
                Some(limit) => {
                    let spent = started.elapsed();
                    if spent >= limit && has_read {
                        return Ok(None);
                    }
                    Some(limit.saturating_sub(spent))
                }
                None => None,
            };
            // A zero timeout means "block forever" to the socket.
            let remaining = remaining.map(|left| {
                if left < Duration::from_millis(1) {
                    Duration::from_millis(1)
                } else {
                    left
                }
            });
            has_read = true;
            self.stream.set_read_timeout(remaining)?;
            match self.stream.read(chunk.as_mut_slice()) {
                Ok(0) => {
                    self.closed = true;
                    return Err(Error::Realtime(
                        "the server closed the connection".to_string(),
                    ));
                }
                Ok(count) => self.buffer.extend_from_slice(&chunk[..count]),
                Err(error) => match error.kind() {
                    ErrorKind::WouldBlock | ErrorKind::TimedOut => return Ok(None),
                    ErrorKind::Interrupted => {}
                    _ => {
                        self.closed = true;
                        return Err(Error::from(error));
                    }
                },
            }
        }
    }

    /// A whole message from the bytes already read, if there is one.
    fn next_buffered(&mut self) -> Result<Option<Message>> {
        loop {
            let parsed = parse_frame(self.buffer.as_slice(), self.max_message_bytes)?;
            let (frame, used) = match parsed {
                Some(found) => found,
                None => return Ok(None),
            };
            self.buffer.drain(..used);
            if frame.masked {
                return Err(Error::Protocol(
                    "the server sent a masked WebSocket frame".to_string(),
                ));
            }
            match frame.opcode {
                Opcode::Ping => {
                    let _ = self.send_frame(Opcode::Pong, frame.payload.as_slice());
                    return Ok(Some(Message::Ping(frame.payload)));
                }
                Opcode::Pong => return Ok(Some(Message::Pong(frame.payload))),
                Opcode::Close => {
                    let code = if frame.payload.len() >= 2 {
                        Some(u16::from_be_bytes([frame.payload[0], frame.payload[1]]))
                    } else {
                        None
                    };
                    let reason = if frame.payload.len() > 2 {
                        String::from_utf8_lossy(&frame.payload[2..]).to_string()
                    } else {
                        String::new()
                    };
                    if !self.closed {
                        let _ = self.send_frame(
                            Opcode::Close,
                            &frame.payload[..frame.payload.len().min(2)],
                        );
                        self.closed = true;
                        let _ = self.stream.shutdown(Shutdown::Both);
                    }
                    return Ok(Some(Message::Close(code, reason)));
                }
                Opcode::Text | Opcode::Binary => {
                    if self.partial.is_some() {
                        return Err(Error::Protocol(
                            "a new WebSocket message began inside a fragmented one".to_string(),
                        ));
                    }
                    if frame.fin {
                        return finish(frame.opcode, frame.payload).map(Some);
                    }
                    self.partial = Some((frame.opcode, frame.payload));
                }
                Opcode::Continuation => {
                    let (opcode, mut data) = match self.partial.take() {
                        Some(partial) => partial,
                        None => {
                            return Err(Error::Protocol(
                                "a WebSocket continuation frame came with no message".to_string(),
                            ));
                        }
                    };
                    if data.len().saturating_add(frame.payload.len()) > self.max_message_bytes {
                        return Err(Error::Protocol(
                            "a WebSocket message is larger than the limit".to_string(),
                        ));
                    }
                    data.extend_from_slice(frame.payload.as_slice());
                    if frame.fin {
                        return finish(opcode, data).map(Some);
                    }
                    self.partial = Some((opcode, data));
                }
            }
        }
    }
}

fn finish(opcode: Opcode, data: Vec<u8>) -> Result<Message> {
    match opcode {
        Opcode::Text => match String::from_utf8(data) {
            Ok(text) => Ok(Message::Text(text)),
            Err(_) => Err(Error::Protocol(
                "a WebSocket text message isn't UTF-8".to_string(),
            )),
        },
        _ => Ok(Message::Binary(data)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_the_rfc_accept_key() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn round_trips_frames_of_every_length_class() {
        for length in [0usize, 1, 125, 126, 1000, 65535, 65536, 70000] {
            let payload: Vec<u8> = (0..length).map(|index| (index % 251) as u8).collect();
            for mask in [None, Some([1u8, 2, 3, 4])] {
                let wire = encode_frame(Opcode::Binary, payload.as_slice(), mask);
                let (frame, used) = parse_frame(wire.as_slice(), 1 << 20).unwrap().unwrap();
                assert_eq!(used, wire.len());
                assert_eq!(frame.payload, payload);
                assert_eq!(frame.masked, mask.is_some());
                // Every shorter prefix asks for more.
                for cut in [0usize, 1, wire.len() / 2, wire.len() - 1] {
                    if cut < wire.len() {
                        assert_eq!(parse_frame(&wire[..cut], 1 << 20).unwrap(), None);
                    }
                }
            }
        }
    }

    #[test]
    fn matches_rfc_6455_examples() {
        // A single-frame unmasked text message, and the masked "Hello".
        let (frame, _) = parse_frame(&[0x81, 0x05, 0x48, 0x65, 0x6c, 0x6c, 0x6f], 100)
            .unwrap()
            .unwrap();
        assert_eq!(frame.payload, b"Hello".to_vec());
        let masked = [
            0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58,
        ];
        let (frame, _) = parse_frame(&masked, 100).unwrap().unwrap();
        assert_eq!(frame.payload, b"Hello".to_vec());
        assert_eq!(
            encode_frame(Opcode::Text, b"Hello", Some([0x37, 0xfa, 0x21, 0x3d])),
            masked.to_vec()
        );
    }

    #[test]
    fn refuses_bad_frames() {
        // Reserved bits, unknown opcode, long control frame, over the cap.
        assert!(parse_frame(&[0xC1, 0x00], 100).is_err());
        assert!(parse_frame(&[0x83, 0x00], 100).is_err());
        assert!(parse_frame(&[0x89, 0x7E, 0x00, 0x7E], 1000).is_err());
        assert!(
            parse_frame(
                &[0x82, 0x7F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
                100
            )
            .is_err()
        );
    }
}
