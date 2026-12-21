//! PKCE for OAuth sign-in: SHA-256 and unpadded base64url, written out
//! because Rattle's `std` has neither.
//!
//! The flow, with [`crate::Auth`]:
//! 1. `let verifier = pkce::generate_code_verifier()?;` and keep it.
//! 2. Send the user to `auth.sign_in_with_provider_pkce("github", redirect, verifier.as_str())`.
//! 3. When they come back with `?code=...`, call
//!    `auth.exchange_code_for_session(code, verifier.as_str())`.

use crate::error::{Error, Result};
use std::io::Read;

const ROUND_CONSTANTS: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const INITIAL_STATE: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

/// The SHA-256 digest of `data`. Every addition wraps, as the standard says,
/// so the Rust dialect's overflow checks never fire.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    // Pad: a 1 bit, zeros, then the length in bits as a big-endian u64.
    let mut message = data.to_vec();
    let bit_length = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_length.to_be_bytes());

    let mut state = INITIAL_STATE;
    let mut words = [0u32; 64];
    for block in message.chunks(64) {
        for i in 0..16 {
            words[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = words[i - 15].rotate_right(7)
                ^ words[i - 15].rotate_right(18)
                ^ (words[i - 15] >> 3);
            let s1 = words[i - 2].rotate_right(17)
                ^ words[i - 2].rotate_right(19)
                ^ (words[i - 2] >> 10);
            words[i] = words[i - 16]
                .wrapping_add(s0)
                .wrapping_add(words[i - 7])
                .wrapping_add(s1);
        }

        let mut a = state[0];
        let mut b = state[1];
        let mut c = state[2];
        let mut d = state[3];
        let mut e = state[4];
        let mut f = state[5];
        let mut g = state[6];
        let mut h = state[7];
        for i in 0..64 {
            let big_s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ (!e & g);
            let temp1 = h
                .wrapping_add(big_s1)
                .wrapping_add(choose)
                .wrapping_add(ROUND_CONSTANTS[i])
                .wrapping_add(words[i]);
            let big_s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = big_s0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        let added = [a, b, c, d, e, f, g, h];
        for i in 0..8 {
            state[i] = state[i].wrapping_add(added[i]);
        }
    }

    let mut digest = [0u8; 32];
    for i in 0..8 {
        let bytes = state[i].to_be_bytes();
        digest[4 * i] = bytes[0];
        digest[4 * i + 1] = bytes[1];
        digest[4 * i + 2] = bytes[2];
        digest[4 * i + 3] = bytes[3];
    }
    digest
}

const BASE64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64url without `=` padding (RFC 4648, section 5).
pub fn base64url(data: &[u8]) -> String {
    let mut out = String::new();
    for group in data.chunks(3) {
        let b0 = group[0] as u32;
        let b1 = if group.len() > 1 { group[1] as u32 } else { 0 };
        let b2 = if group.len() > 2 { group[2] as u32 } else { 0 };
        let joined = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64URL[((joined >> 18) & 63) as usize] as char);
        out.push(BASE64URL[((joined >> 12) & 63) as usize] as char);
        if group.len() > 1 {
            out.push(BASE64URL[((joined >> 6) & 63) as usize] as char);
        }
        if group.len() > 2 {
            out.push(BASE64URL[(joined & 63) as usize] as char);
        }
    }
    out
}

/// The `S256` code challenge for a verifier: base64url(SHA-256(verifier)).
pub fn code_challenge(verifier: &str) -> String {
    base64url(&sha256(verifier.as_bytes()))
}

/// A fresh 43-character verifier from 32 bytes of `/dev/urandom`. That file
/// exists on Linux, where Rattle runs; elsewhere this gives an error, and you
/// can make the verifier yourself (43 to 128 of `A-Z a-z 0-9 - . _ ~`).
pub fn generate_code_verifier() -> Result<String> {
    let mut file = match std::fs::File::open("/dev/urandom") {
        Ok(file) => file,
        Err(error) => {
            return Err(Error::Io(format!("can't open /dev/urandom: {}", error)));
        }
    };
    let mut bytes = [0u8; 32];
    file.read_exact(&mut bytes)?;
    Ok(base64url(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        let mut out = String::new();
        for byte in bytes.iter() {
            out.push_str(format!("{:02x}", byte).as_str());
        }
        out
    }

    #[test]
    fn hashes_known_vectors() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // Two blocks of padding.
        assert_eq!(
            hex(&sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        let million = vec![b'a'; 1_000_000];
        assert_eq!(
            hex(&sha256(million.as_slice())),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn encodes_base64url() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn matches_rfc_7636_example() {
        assert_eq!(
            code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
