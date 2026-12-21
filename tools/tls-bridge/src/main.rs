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
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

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
    if let Ok(address) = listener.local_addr() {
        if !address.ip().is_loopback() {
            eprintln!(
                "tls-bridge: warning: {} isn't a loopback address, so other machines can use this bridge",
                address
            );
        }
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
            if let Err(error) = bridge(local, config, host.as_str(), port) {
                if !quiet {
                    eprintln!("tls-bridge: connection ended: {}", error);
                }
            }
        });
    }
    ExitCode::SUCCESS
}

/// Writes whatever TLS records the connection has queued.
fn flush_tls(connection: &mut ClientConnection, socket: &mut TcpStream) -> std::io::Result<()> {
    while connection.wants_write() {
        connection.write_tls(socket)?;
    }
    socket.flush()
}

fn bridge(
    mut local: TcpStream,
    config: Arc<ClientConfig>,
    host: &str,
    port: u16,
) -> Result<(), String> {
    let name = ServerName::try_from(host.to_string()).map_err(|error| error.to_string())?;
    let mut remote = TcpStream::connect((host, port)).map_err(|error| error.to_string())?;
    let _ = remote.set_nodelay(true);
    let _ = local.set_nodelay(true);
    let mut connection = ClientConnection::new(config, name).map_err(|error| error.to_string())?;
    // Send the ClientHello.
    flush_tls(&mut connection, &mut remote).map_err(|error| error.to_string())?;

    let connection = Arc::new(Mutex::new(connection));
    let mut remote_writer = remote.try_clone().map_err(|error| error.to_string())?;
    let mut local_writer = local.try_clone().map_err(|error| error.to_string())?;

    // Local -> remote: encrypt what the client sends.
    let upstream_connection = connection.clone();
    let upstream = thread::spawn(move || {
        let mut buffer = vec![0u8; 16 * 1024];
        loop {
            let count = match local.read(&mut buffer) {
                Ok(0) | Err(_) => 0,
                Ok(count) => count,
            };
            let mut guard = match upstream_connection.lock() {
                Ok(guard) => guard,
                Err(_) => return,
            };
            if count == 0 {
                guard.send_close_notify();
                let _ = flush_tls(&mut guard, &mut remote_writer);
                let _ = remote_writer.shutdown(Shutdown::Write);
                return;
            }
            if guard.writer().write_all(&buffer[..count]).is_err()
                || flush_tls(&mut guard, &mut remote_writer).is_err()
            {
                return;
            }
        }
    });

    // Remote -> local: decrypt what the server sends.
    let mut buffer = vec![0u8; 16 * 1024];
    let mut plain = vec![0u8; 16 * 1024];
    let _ = remote.set_read_timeout(Some(Duration::from_secs(600)));
    let result = loop {
        let count = match remote.read(&mut buffer) {
            Ok(count) => count,
            Err(error) => break Err(error.to_string()),
        };
        let mut guard = connection.lock().map_err(|_| "lock poisoned".to_string())?;
        if count == 0 {
            break Ok(());
        }
        let mut input = &buffer[..count];
        while !input.is_empty() {
            if let Err(error) = guard.read_tls(&mut input) {
                return Err(error.to_string());
            }
            let state = guard
                .process_new_packets()
                .map_err(|error| error.to_string())?;
            // The handshake may need us to answer.
            flush_tls(&mut guard, &mut remote).map_err(|error| error.to_string())?;
            let mut left = state.plaintext_bytes_to_read();
            while left > 0 {
                let read = guard
                    .reader()
                    .read(&mut plain)
                    .map_err(|error| error.to_string())?;
                if read == 0 {
                    break;
                }
                local_writer
                    .write_all(&plain[..read])
                    .map_err(|error| error.to_string())?;
                left = left.saturating_sub(read);
            }
            if state.peer_has_closed() {
                let _ = local_writer.shutdown(Shutdown::Write);
                drop(guard);
                let _ = upstream.join();
                return Ok(());
            }
        }
    };
    let _ = local_writer.shutdown(Shutdown::Both);
    let _ = upstream.join();
    result
}
