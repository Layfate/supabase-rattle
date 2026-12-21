//! Random bytes from the operating system.

use crate::error::{Error, Result};
use std::io::Read;

/// Unpredictable bytes from `/dev/urandom`, for secrets such as PKCE
/// verifiers. Rattle runs on Linux, which always has it.
pub fn secure_bytes(count: usize) -> Result<Vec<u8>> {
    let mut file = match std::fs::File::open("/dev/urandom") {
        Ok(file) => file,
        Err(error) => {
            return Err(Error::Io(format!("can't open /dev/urandom: {}", error)));
        }
    };
    let mut bytes = vec![0u8; count];
    file.read_exact(bytes.as_mut_slice())?;
    Ok(bytes)
}

/// Bytes that needn't be secret, such as WebSocket masks and nonces: the
/// secure source if there is one, else a hash of the clock and a counter
/// (only on systems without `/dev/urandom`, which Rattle doesn't run on).
pub fn nonce_bytes(count: usize) -> Vec<u8> {
    if let Ok(bytes) = secure_bytes(count) {
        return bytes;
    }
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        let nanos = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(elapsed) => elapsed.as_nanos(),
            Err(_) => 0,
        };
        let seed = format!("{}:{}", nanos, COUNTER.fetch_add(1, Ordering::SeqCst));
        for byte in crate::pkce::sha256(seed.as_bytes()).iter() {
            if out.len() < count {
                out.push(*byte);
            }
        }
    }
    out
}
