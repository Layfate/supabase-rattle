use std::fmt;

/// Everything that can go wrong in a call.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The project URL couldn't be parsed.
    InvalidUrl(String),
    /// The URL is `https://`, and Rattle's `std` has no TLS.
    TlsNotSupported(String),
    /// Connecting, reading or writing failed.
    Io(String),
    /// The server sent something that isn't valid HTTP.
    Protocol(String),
    /// A body wasn't valid JSON, or didn't have the expected shape.
    Json(String),
    /// Supabase answered with a status outside 200..=299.
    Api {
        status: u16,
        message: String,
        body: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidUrl(text) => write!(f, "invalid URL: {}", text),
            Error::TlsNotSupported(url) => write!(
                f,
                "{} needs TLS, which Rattle's std doesn't have yet; use an http:// URL such as a local `supabase start` stack",
                url
            ),
            Error::Io(text) => write!(f, "IO error: {}", text),
            Error::Protocol(text) => write!(f, "HTTP protocol error: {}", text),
            Error::Json(text) => write!(f, "JSON error: {}", text),
            Error::Api {
                status, message, ..
            } => write!(f, "Supabase returned {}: {}", status, message),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Error {
        Error::Io(error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;
