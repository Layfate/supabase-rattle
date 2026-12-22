//! Just enough URL handling for Supabase: splitting a URL into parts, and
//! percent-encoding.

use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq)]
pub struct Url {
    /// `http` or `https`.
    pub scheme: String,
    /// The host without brackets, as `localhost`, `127.0.0.1` or `::1`.
    pub host: String,
    pub port: u16,
    /// The path and query, starting with `/`.
    pub target: String,
}

impl Url {
    /// Splits an `http://` or `https://` URL. A `#fragment` is dropped, since
    /// it never goes to the server.
    pub fn parse(text: &str) -> Result<Url> {
        // A space or a line break would end the request line early, and let the
        // rest of the URL pass as headers.
        if text.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
            return Err(Error::InvalidUrl(format!(
                "{:?} (it has a space or a control character)",
                text
            )));
        }
        let (scheme, rest) = if let Some(rest) = text.strip_prefix("http://") {
            ("http", rest)
        } else if let Some(rest) = text.strip_prefix("https://") {
            ("https", rest)
        } else {
            return Err(Error::InvalidUrl(format!(
                "{} (it must start with http:// or https://)",
                text
            )));
        };

        let rest = match rest.find('#') {
            Some(hash) => &rest[..hash],
            None => rest,
        };
        // The host ends at the path or at the query, whichever is first.
        let (authority, target) = match rest.find(['/', '?']) {
            Some(end) => rest.split_at(end),
            None => (rest, ""),
        };
        if authority.contains('@') {
            return Err(Error::InvalidUrl(format!(
                "{} (credentials in URLs aren't supported)",
                text
            )));
        }

        let default_port: u16 = if scheme == "https" { 443 } else { 80 };
        let (host, port_text) = if let Some(inside) = authority.strip_prefix('[') {
            // [IPv6]:port
            match inside.find(']') {
                Some(close) => {
                    let (host, after) = inside.split_at(close);
                    let after = &after[1..];
                    match after.strip_prefix(':') {
                        Some(port) => (host, Some(port)),
                        None if after.is_empty() => (host, None),
                        None => return Err(Error::InvalidUrl(text.to_string())),
                    }
                }
                None => return Err(Error::InvalidUrl(text.to_string())),
            }
        } else {
            match authority.rfind(':') {
                Some(colon) => (&authority[..colon], Some(&authority[colon + 1..])),
                None => (authority, None),
            }
        };
        if host.is_empty() {
            return Err(Error::InvalidUrl(format!("{} (no host)", text)));
        }
        let port = match port_text {
            Some(digits) => match digits.parse::<u16>() {
                Ok(port) => port,
                Err(_) => return Err(Error::InvalidUrl(format!("{} (bad port)", text))),
            },
            None => default_port,
        };

        let target = if target.is_empty() {
            "/".to_string()
        } else if target.starts_with('?') {
            format!("/{}", target)
        } else {
            target.to_string()
        };

        Ok(Url {
            scheme: scheme.to_string(),
            host: host.to_string(),
            port,
            target,
        })
    }

    /// The value of a `Host` header: the port is left out if it is the default.
    pub fn host_header(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let default_port: u16 = if self.scheme.as_str() == "https" {
            443
        } else {
            80
        };
        if self.port == default_port {
            host
        } else {
            format!("{}:{}", host, self.port)
        }
    }
}

/// Strips trailing slashes from a base URL.
pub fn trim_base(url: &str) -> String {
    url.trim_end_matches('/').to_string()
}

const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.' || byte == b'_' || byte == b'~'
}

fn encode_with(text: &str, keep_slash: bool) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if is_unreserved(byte) || (keep_slash && byte == b'/') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX_UPPER[(byte >> 4) as usize] as char);
            out.push(HEX_UPPER[(byte & 0xf) as usize] as char);
        }
    }
    out
}

/// Percent-encodes a query key or value, or a single path segment.
pub fn encode_component(text: &str) -> String {
    encode_with(text, false)
}

/// Percent-encodes a path, keeping its `/` separators.
pub fn encode_path(text: &str) -> String {
    encode_with(text, true)
}

/// Joins `key=value` pairs into a query string, encoding each side.
pub fn query_string(pairs: &[(String, String)]) -> String {
    let mut out = String::new();
    for pair in pairs.iter() {
        if !out.is_empty() {
            out.push('&');
        }
        out.push_str(encode_component(pair.0.as_str()).as_str());
        out.push('=');
        out.push_str(encode_component(pair.1.as_str()).as_str());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_local_supabase_url() {
        let url = Url::parse("http://localhost:54321/rest/v1/todos?select=*").unwrap();
        assert_eq!(url.scheme, "http");
        assert_eq!(url.host, "localhost");
        assert_eq!(url.port, 54321);
        assert_eq!(url.target, "/rest/v1/todos?select=*");
        assert_eq!(url.host_header(), "localhost:54321");
    }

    #[test]
    fn fills_in_defaults() {
        let url = Url::parse("https://abc.supabase.co").unwrap();
        assert_eq!(url.port, 443);
        assert_eq!(url.target, "/");
        assert_eq!(url.host_header(), "abc.supabase.co");
        assert_eq!(Url::parse("http://h?x=1").unwrap().target, "/?x=1");
    }

    #[test]
    fn parses_ipv6() {
        let url = Url::parse("http://[::1]:8000/a").unwrap();
        assert_eq!(url.host, "::1");
        assert_eq!(url.port, 8000);
        assert_eq!(url.host_header(), "[::1]:8000");
    }

    #[test]
    fn refuses_bad_urls() {
        for text in [
            "localhost:54321",
            "ftp://x",
            "http://",
            "http://h:99999",
            "http://u:p@h",
            "http://[::1",
        ] {
            assert!(Url::parse(text).is_err(), "accepted {}", text);
        }
    }

    #[test]
    fn encodes() {
        assert_eq!(encode_component("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
        assert_eq!(encode_path("folder/my file.png"), "folder/my%20file.png");
        let pairs = vec![
            ("select".to_string(), "id,title".to_string()),
            ("title".to_string(), "eq.hello world".to_string()),
        ];
        assert_eq!(
            query_string(&pairs),
            "select=id%2Ctitle&title=eq.hello%20world"
        );
        assert_eq!(trim_base("http://h:1//"), "http://h:1");
    }
}
