//! Base64 (RFC 4648), standard and URL-safe, for JWT claims, PKCE and
//! upload metadata.

const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_SAFE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_with(data: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity(data.len().saturating_mul(4) / 3 + 4);
    for group in data.chunks(3) {
        let b0 = group[0] as u32;
        let b1 = if group.len() > 1 { group[1] as u32 } else { 0 };
        let b2 = if group.len() > 2 { group[2] as u32 } else { 0 };
        let joined = (b0 << 16) | (b1 << 8) | b2;
        out.push(alphabet[((joined >> 18) & 63) as usize] as char);
        out.push(alphabet[((joined >> 12) & 63) as usize] as char);
        if group.len() > 1 {
            out.push(alphabet[((joined >> 6) & 63) as usize] as char);
        } else if pad {
            out.push('=');
        }
        if group.len() > 2 {
            out.push(alphabet[(joined & 63) as usize] as char);
        } else if pad {
            out.push('=');
        }
    }
    out
}

/// Standard base64 with `=` padding.
pub fn encode(data: &[u8]) -> String {
    encode_with(data, STANDARD, true)
}

/// URL-safe base64 without padding, as in JWTs and PKCE.
pub fn encode_url(data: &[u8]) -> String {
    encode_with(data, URL_SAFE, false)
}

fn value_of(byte: u8) -> Option<u32> {
    match byte {
        b'A'..=b'Z' => Some((byte - b'A') as u32),
        b'a'..=b'z' => Some((byte - b'a') as u32 + 26),
        b'0'..=b'9' => Some((byte - b'0') as u32 + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// Decodes either alphabet, with or without padding. `None` if `text` isn't
/// base64.
pub fn decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.trim_end_matches('=').as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3 + 3);
    for group in bytes.chunks(4) {
        let mut joined: u32 = 0;
        for index in 0..4 {
            let value = if index < group.len() {
                value_of(group[index])?
            } else {
                0
            };
            joined = (joined << 6) | value;
        }
        out.push((joined >> 16) as u8);
        if group.len() > 2 {
            out.push((joined >> 8) as u8);
        }
        if group.len() > 3 {
            out.push(joined as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_rfc_4648_vectors() {
        let cases = [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ];
        for case in cases.iter() {
            assert_eq!(encode(case.0.as_bytes()), case.1);
            assert_eq!(decode(case.1).unwrap(), case.0.as_bytes().to_vec());
            let unpadded = case.1.trim_end_matches('=');
            assert_eq!(encode_url(case.0.as_bytes()), unpadded);
            assert_eq!(decode(unpadded).unwrap(), case.0.as_bytes().to_vec());
        }
    }

    #[test]
    fn round_trips_every_byte() {
        let data: Vec<u8> = (0..=255u8).collect();
        assert_eq!(decode(encode(&data).as_str()).unwrap(), data);
        assert_eq!(decode(encode_url(&data).as_str()).unwrap(), data);
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(decode("a"), None);
        assert_eq!(decode("ab!d"), None);
        assert_eq!(decode("Zm9v\n"), None);
    }
}
