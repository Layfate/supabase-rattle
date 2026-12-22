//! tls-bridge: plain HTTP in on a local port, verified TLS out to one host.
//!
//! Rattle's `std` has no TLS, and writing TLS by hand is how security bugs
//! happen. So supabase-rattle talks plain HTTP to this small program, which
//! uses rustls (a widely audited TLS library) to talk HTTPS to Supabase.
//!
//! ```sh
//! tls-bridge --listen 127.0.0.1:8443 --target abc.supabase.co
//! ```
//!
//! Then `ClientOptions::default().tls_bridge("127.0.0.1:8443")`.
//!
//! What it does and doesn't do:
//! - It forwards bytes; it never reads, logs or changes the HTTP inside, so
//!   your keys pass through it untouched and unrecorded.
//! - It connects only to `--target`, whatever a client asks for, so it can't
//!   be used to reach other hosts.
//! - It checks the target's certificate against the Mozilla roots in
//!   webpki-roots, and the host name against `--target`.
//! - It listens on loopback by default. Anyone who can reach the port can use
//!   it, so don't bind it to a public address.

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

struct Settings {
    listen: String,
    host: String,
    port: u16,
    quiet: bool,
}

const USAGE: &str = "usage: tls-bridge --target HOST[:PORT] [--listen 127.0.0.1:8443] [--quiet]";

fn parse_args() -> Result<Settings, String> {
    let mut listen = "127.0.0.1:8443".to_string();
    let mut target: Option<String> = None;
    let mut quiet = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--listen" => listen = args.next().ok_or("--listen needs an address")?,
            "--target" => target = Some(args.next().ok_or("--target needs a host")?),
            "--quiet" => quiet = true,
            "-h" | "--help" => return Err(USAGE.to_string()),
            other => return Err(format!("unknown argument {}\n{}", other, USAGE)),
        }
    }
    let target = target.ok_or_else(|| USAGE.to_string())?;
    let target = target
        .trim_start_matches("https://")
        .trim_end_matches('/')
        .to_string();
    let (host, port) = match target.rsplit_once(':') {
        Some((host, port)) => (
            host.to_string(),
            port.parse::<u16>()
                .map_err(|_| format!("bad port in {}", target))?,
        ),
        None => (target.clone(), 443),
    };
    Ok(Settings {
        listen,
        host,
        port,
        quiet,
    })
}

fn tls_config() -> Result<Arc<ClientConfig>, String> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| error.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn main() -> ExitCode {
    let settings = match parse_args() {
        Ok(settings) => settings,
        Err(message) => {
            eprintln!("{}", message);
            return ExitCode::from(2);
        }
    };
    let config = match tls_config() {
        Ok(config) => config,
        Err(message) => {
            eprintln!("tls-bridge: {}", message);
            return ExitCode::FAILURE;
        }
    };
    let listener = match TcpListener::bind(settings.listen.as_str()) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("tls-bridge: can't listen on {}: {}", settings.listen, error);
            return ExitCode::FAILURE;
        }
    };
    if let Ok(address) = listener.local_addr()
        && !address.ip().is_loopback()
    {
        eprintln!(
            "tls-bridge: warning: {} isn't a loopback address, so other machines can use this bridge",
            address
        );
    }
    eprintln!(
        "tls-bridge: http://{} -> https://{}:{}",
        settings.listen, settings.host, settings.port
    );

    let host = Arc::new(settings.host);
    for incoming in listener.incoming() {
        let local = match incoming {
            Ok(local) => local,
            Err(error) => {
                eprintln!("tls-bridge: accept failed: {}", error);
                continue;
            }
        };
        let config = config.clone();
        let host = host.clone();
        let port = settings.port;
        let quiet = settings.quiet;
        thread::spawn(move || {
            if let Err(error) = bridge(local, config, host.as_str(), port)
                && !quiet
            {
                eprintln!("tls-bridge: connection ended: {}", error);
            }
        });
    }
    ExitCode::SUCCESS
}

/// How long to wait for the target to accept a connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How often a thread waiting on an idle client checks whether the server has
/// closed. Shutting the socket down doesn't wake a blocked read on Windows.
const CLOSE_POLL: Duration = Duration::from_millis(250);

/// How long each read of the TLS handshake may take.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// A connection with no traffic from the target for this long is dropped.
const IDLE_TIMEOUT: Duration = Duration::from_secs(600);

/// Connects to the target and finishes the TLS handshake.
fn open_tls(
    config: Arc<ClientConfig>,
    host: &str,
    port: u16,
) -> Result<(ClientConnection, TcpStream), String> {
    let name = ServerName::try_from(host.to_string()).map_err(|error| error.to_string())?;
    let addresses = (host, port)
        .to_socket_addrs()
        .map_err(|error| format!("can't resolve {}: {}", host, error))?;
    let mut remote = None;
    let mut last = format!("{} has no address", host);
    for address in addresses {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(stream) => {
                remote = Some(stream);
                break;
            }
            Err(error) => last = format!("can't connect to {}: {}", address, error),
        }
    }
    let mut remote = remote.ok_or(last)?;
    let _ = remote.set_nodelay(true);
    let _ = remote.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    let _ = remote.set_write_timeout(Some(IDLE_TIMEOUT));
    let mut connection = ClientConnection::new(config, name).map_err(|error| error.to_string())?;
    while connection.is_handshaking() {
        connection
            .complete_io(&mut remote)
            .map_err(|error| format!("the TLS handshake with {} failed: {}", host, error))?;
    }
    let _ = remote.set_read_timeout(Some(IDLE_TIMEOUT));
    Ok((connection, remote))
}

/// Tells the client why nothing could be forwarded, as an HTTP response, so
/// the program sees the reason rather than a dropped connection.
fn refuse(local: &mut TcpStream, reason: &str) {
    let mut text = String::new();
    for character in reason.chars() {
        match character {
            '"' | '\\' => {
                text.push('\\');
                text.push(character);
            }
            character if character.is_control() => text.push(' '),
            character => text.push(character),
        }
    }
    let body = format!(
        "{{\"code\":\"tls_bridge\",\"message\":\"tls-bridge: {}\"}}",
        text
    );
    let response = format!(
        "HTTP/1.1 502 Bad Gateway\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    if local.write_all(response.as_bytes()).is_err() {
        return;
    }
    let _ = local.shutdown(Shutdown::Write);
    // Take what the client is still sending: closing with unread bytes would
    // reset the connection, and the response could be lost with it.
    let _ = local.set_read_timeout(Some(Duration::from_millis(500)));
    let started = Instant::now();
    let mut buffer = [0u8; 16 * 1024];
    while started.elapsed() < Duration::from_secs(5) {
        match local.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

/// Sends the TLS records that the connection has queued. The connection is
/// unlocked before the socket is written to, so a slow upload never stops
/// the other direction. The writer is locked first, which keeps the records
/// of the two directions in order.
fn send_records(
    connection: MutexGuard<'_, ClientConnection>,
    writer: &Mutex<TcpStream>,
) -> std::io::Result<()> {
    let mut connection = connection;
    if !connection.wants_write() {
        return Ok(());
    }
    let mut socket = writer.lock().map_err(|_| ErrorKind::Other)?;
    let mut records = Vec::new();
    while connection.wants_write() {
        connection.write_tls(&mut records)?;
    }
    drop(connection);
    socket.write_all(&records)?;
    socket.flush()
}

/// Local -> remote: encrypts what the client sends, until it closes.
fn send_upstream(
    local: &mut TcpStream,
    connection: &Mutex<ClientConnection>,
    writer: &Mutex<TcpStream>,
    finished: &AtomicBool,
) -> std::io::Result<()> {
    let mut buffer = vec![0u8; 16 * 1024];
    loop {
        let count = match local.read(&mut buffer) {
            Ok(count) => count,
            Err(error) => match error.kind() {
                ErrorKind::Interrupted => continue,
                ErrorKind::WouldBlock | ErrorKind::TimedOut => {
                    if finished.load(Ordering::SeqCst) {
                        return Ok(());
                    }
                    continue;
                }
                _ => 0,
            },
        };
        let mut guard = connection.lock().map_err(|_| ErrorKind::Other)?;
        if count == 0 {
            guard.send_close_notify();
        } else {
            guard.writer().write_all(&buffer[..count])?;
        }
        send_records(guard, writer)?;
        if count == 0 {
            return Ok(());
        }
    }
}

/// Remote -> local: decrypts what the server sends, until it closes.
fn send_downstream(
    remote: &mut TcpStream,
    local: &mut TcpStream,
    connection: &Mutex<ClientConnection>,
    writer: &Mutex<TcpStream>,
) -> Result<(), String> {
    let mut buffer = vec![0u8; 16 * 1024];
    let mut chunk = vec![0u8; 16 * 1024];
    let mut plain = Vec::new();
    // The bytes of `buffer` not yet decrypted. None at first, but rustls may
    // hold data that came along with the end of the handshake.
    let mut unread = 0..0;
    loop {
        let mut guard = connection.lock().map_err(|_| "lock poisoned")?;
        if !unread.is_empty() {
            unread.start += guard
                .read_tls(&mut &buffer[unread.clone()])
                .map_err(|error| error.to_string())?;
        }
        let state = guard
            .process_new_packets()
            .map_err(|error| error.to_string())?;
        let mut left = state.plaintext_bytes_to_read();
        while left > 0 {
            let read = guard
                .reader()
                .read(&mut chunk)
                .map_err(|error| error.to_string())?;
            if read == 0 {
                break;
            }
            plain.extend_from_slice(&chunk[..read]);
            left = left.saturating_sub(read);
        }
        // Such as the answer to a key update.
        send_records(guard, writer).map_err(|error| error.to_string())?;
        // The client may read slowly, so write with nothing locked.
        local.write_all(&plain).map_err(|error| error.to_string())?;
        plain.clear();
        if state.peer_has_closed() {
            return Ok(());
        }
        if unread.is_empty() {
            match remote.read(&mut buffer) {
                Ok(0) => return Ok(()),
                Ok(count) => unread = 0..count,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error.to_string()),
            }
        }
    }
}

/// Carries one client connection to the target and back.
fn bridge(
    mut local: TcpStream,
    config: Arc<ClientConfig>,
    host: &str,
    port: u16,
) -> Result<(), String> {
    let _ = local.set_nodelay(true);
    // The handshake comes first: until it is done, rustls holds only 64 KiB
    // of what the client sends, and a larger upload would fail.
    let (connection, mut remote) = match open_tls(config, host, port) {
        Ok(opened) => opened,
        Err(reason) => {
            refuse(&mut local, reason.as_str());
            return Err(reason);
        }
    };
    let connection = Arc::new(Mutex::new(connection));
    let writer = Arc::new(Mutex::new(
        remote.try_clone().map_err(|error| error.to_string())?,
    ));
    let mut local_writer = local.try_clone().map_err(|error| error.to_string())?;
    let remote_closer = remote.try_clone().map_err(|error| error.to_string())?;

    let _ = local.set_read_timeout(Some(CLOSE_POLL));
    let finished = Arc::new(AtomicBool::new(false));

    let upstream_finished = finished.clone();
    let upstream_connection = connection.clone();
    let upstream_writer = writer.clone();
    let upstream = thread::spawn(move || {
        let sent = send_upstream(
            &mut local,
            &upstream_connection,
            &upstream_writer,
            &upstream_finished,
        );
        // After a clean end the server may still be answering. After a
        // failure nothing more can work, so wake the other direction too.
        let _ = remote_closer.shutdown(match sent {
            Ok(()) => Shutdown::Write,
            Err(_) => Shutdown::Both,
        });
    });

    let result = send_downstream(&mut remote, &mut local_writer, &connection, &writer);
    // The other thread may be waiting for an idle client to say something.
    finished.store(true, Ordering::SeqCst);
    let _ = local_writer.shutdown(Shutdown::Both);
    let _ = remote.shutdown(Shutdown::Both);
    let _ = upstream.join();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
    use rustls::{ServerConfig, ServerConnection, StreamOwned};

    fn provider() -> Arc<rustls::crypto::CryptoProvider> {
        Arc::new(rustls::crypto::aws_lc_rs::default_provider())
    }

    /// A TLS server for one connection, and a client config that trusts it.
    /// It waits `delay` before the handshake, as a distant server would.
    fn tls_server<F>(delay: Duration, handler: F) -> (u16, Arc<ClientConfig>)
    where
        F: FnOnce(&mut StreamOwned<ServerConnection, TcpStream>) + Send + 'static,
    {
        let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let certificate = made.cert.der().clone();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
        let server = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate.clone()], key)
            .unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(certificate).unwrap();
        let client = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let listener = TcpListener::bind("localhost:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            thread::sleep(delay);
            let connection = ServerConnection::new(Arc::new(server)).unwrap();
            handler(&mut StreamOwned::new(connection, socket));
        });
        (port, Arc::new(client))
    }

    /// Runs `bridge` on a fresh loopback connection and returns the client's end.
    fn through_bridge(config: Arc<ClientConfig>, host: &'static str, port: u16) -> TcpStream {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        client
            .set_write_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let (local, _) = listener.accept().unwrap();
        thread::spawn(move || bridge(local, config, host, port));
        client
    }

    #[test]
    fn uploads_more_than_rustls_buffers_during_the_handshake() {
        const SIZE: usize = 1024 * 1024;
        let (port, config) = tls_server(Duration::from_millis(300), |tls| {
            let mut body = vec![0u8; SIZE];
            tls.read_exact(&mut body).unwrap();
            assert!(body.iter().all(|byte| *byte == 7));
            tls.write_all(b"got it all").unwrap();
            tls.conn.send_close_notify();
            tls.flush().unwrap();
        });
        let mut client = through_bridge(config, "localhost", port);
        client.write_all(&vec![7u8; SIZE]).unwrap();
        let mut answer = Vec::new();
        client.read_to_end(&mut answer).unwrap();
        assert_eq!(answer, b"got it all");
    }

    #[test]
    fn closes_the_client_when_the_server_closes() {
        let (port, config) = tls_server(Duration::ZERO, |tls| {
            let mut byte = [0u8; 1];
            tls.read_exact(&mut byte).unwrap();
            tls.write_all(b"bye").unwrap();
            tls.conn.send_close_notify();
            tls.flush().unwrap();
        });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (local, _) = listener.accept().unwrap();
        let worker = thread::spawn(move || bridge(local, config, "localhost", port));
        client.write_all(b"x").unwrap();
        let mut answer = Vec::new();
        client.read_to_end(&mut answer).unwrap();
        assert_eq!(answer, b"bye");
        // An idle pooled client keeps its end open. The bridge must still let
        // go, or every closed keep-alive connection leaks two threads.
        let started = Instant::now();
        while !worker.is_finished() && started.elapsed() < Duration::from_secs(3) {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            worker.is_finished(),
            "the bridge still holds the connection"
        );
        drop(client);
    }

    #[test]
    fn says_why_when_the_target_is_unreachable_or_untrusted() {
        // A server whose certificate the client config doesn't know.
        let (port, _) = tls_server(Duration::ZERO, |tls| {
            let _ = tls.conn.complete_io(&mut tls.sock);
        });
        let mut client = through_bridge(tls_config().unwrap(), "localhost", port);
        client.write_all(&vec![7u8; 200_000]).unwrap();
        let mut answer = String::new();
        client.read_to_string(&mut answer).unwrap();
        assert!(
            answer.starts_with("HTTP/1.1 502 Bad Gateway\r\n"),
            "{answer}"
        );
        assert!(answer.contains("TLS handshake"), "{answer}");

        // Nothing listens on this port any more.
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let mut client = through_bridge(tls_config().unwrap(), "127.0.0.1", port);
        client.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
        let mut answer = String::new();
        client.read_to_string(&mut answer).unwrap();
        assert!(answer.contains("can't connect"), "{answer}");
    }

    #[test]
    fn streams_large_downloads_and_uploads_at_once() {
        const SIZE: usize = 4 * 1024 * 1024;
        let (port, config) = tls_server(Duration::ZERO, |tls| {
            // Echo, so both directions are busy.
            let mut buffer = vec![0u8; 16 * 1024];
            let mut total = 0;
            while total < SIZE {
                let count = tls.read(&mut buffer).unwrap();
                tls.write_all(&buffer[..count]).unwrap();
                total += count;
            }
            tls.conn.send_close_notify();
            tls.flush().unwrap();
        });
        let mut client = through_bridge(config, "localhost", port);
        let mut sender = client.try_clone().unwrap();
        let sent: Vec<u8> = (0..SIZE).map(|index| (index % 251) as u8).collect();
        let expected = sent.clone();
        let upload = thread::spawn(move || sender.write_all(&sent).unwrap());
        let mut answer = Vec::new();
        client.read_to_end(&mut answer).unwrap();
        upload.join().unwrap();
        assert!(answer == expected, "the echo differs");
    }
}
