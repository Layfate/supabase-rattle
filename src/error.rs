use crate::json::Json;
use std::fmt;

/// Everything that can go wrong in a call.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The project URL couldn't be parsed.
    InvalidUrl(String),
    /// The URL is `https://` and the client has no TLS bridge. See
    /// [`crate::ClientOptions::tls_bridge`].
    TlsNotSupported(String),
    /// Connecting, reading or writing failed.
    Io(String),
    /// The server took longer than the configured timeout.
    Timeout,
    /// A [`crate::CancelToken`] stopped the request.
    Cancelled,
    /// The server sent something that isn't valid HTTP or WebSocket.
    Protocol(String),
    /// A body wasn't valid JSON, or didn't have the expected shape.
    Json(String),
    /// Supabase answered with a status outside 200..=299. Boxed, so that
    /// `Result` stays small on the success path.
    Api(Box<ApiError>),
    /// A problem in the Realtime connection, such as a refused join.
    Realtime(String),
    /// The arguments can't make a valid request, such as an empty path.
    InvalidInput(String),
}

/// An error that PostgREST, Auth, Storage or another service returned.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub status: u16,
    /// The service's own code: PostgREST's, like `"23505"` or `"PGRST116"`,
    /// or Auth's, like `"invalid_credentials"`.
    pub code: Option<String>,
    pub message: String,
    /// PostgREST's `details`.
    pub details: Option<String>,
    /// PostgREST's `hint`.
    pub hint: Option<String>,
    /// The whole body, as text.
    pub body: String,
}

impl ApiError {
    /// Reads the error out of a response body. The services name their
    /// fields differently, so this tries each spelling.
    pub fn from_body(status: u16, reason: &str, body: &[u8]) -> ApiError {
        let text = String::from_utf8_lossy(body).to_string();
        let mut error = ApiError {
            status,
            code: None,
            message: String::new(),
            details: None,
            hint: None,
            body: text.clone(),
        };
        match Json::parse_bytes(body) {
            Ok(json) => {
                for key in ["message", "msg", "error_description", "error"] {
                    if let Some(found) = json.str_field(key) {
                        error.message = found;
                        break;
                    }
                }
                error.code = json
                    .str_field("error_code")
                    .or_else(|| json.str_field("code"));
                // Storage puts its code in "error" and its text in "message".
                if error.code.is_none() && json.str_field("message").is_some() {
                    error.code = json.str_field("error");
                }
                error.details = json.str_field("details");
                error.hint = json.str_field("hint");
            }
            Err(_) => {
                if !text.trim().is_empty() {
                    error.message = text.trim().to_string();
                }
            }
        }
        if error.message.is_empty() {
            error.message = if reason.is_empty() {
                format!("HTTP {}", status)
            } else {
                reason.to_string()
            };
        }
        error
    }
}

impl Error {
    /// Whether trying again might work: a dropped connection, a timeout, or a
    /// gateway or server that was briefly unavailable.
    pub fn is_retryable(&self) -> bool {
        match self {
            Error::Io(_) | Error::Timeout => true,
            Error::Api(api) => {
                api.status == 408
                    || api.status == 429
                    || (502..=504).contains(&api.status)
                    || (520..=530).contains(&api.status)
            }
            _ => false,
        }
    }

    /// The HTTP status, for an API error.
    pub fn status(&self) -> Option<u16> {
        match self {
            Error::Api(api) => Some(api.status),
            _ => None,
        }
    }

    /// The service's error code, for an API error.
    pub fn code(&self) -> Option<&str> {
        match self {
            Error::Api(api) => api.code.as_deref(),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidUrl(text) => write!(f, "invalid URL: {}", text),
            Error::TlsNotSupported(url) => write!(
                f,
                "{} needs TLS, which Rattle's std doesn't have; set ClientOptions::tls_bridge (see docs/TLS.md) or use an http:// URL",
                url
            ),
            Error::Io(text) => write!(f, "IO error: {}", text),
            Error::Timeout => write!(f, "the request timed out"),
            Error::Cancelled => write!(f, "the request was cancelled"),
            Error::Protocol(text) => write!(f, "protocol error: {}", text),
            Error::Json(text) => write!(f, "JSON error: {}", text),
            Error::Api(api) => {
                write!(f, "Supabase returned {}", api.status)?;
                if let Some(code) = &api.code {
                    write!(f, " ({})", code)?;
                }
                write!(f, ": {}", api.message)?;
                if let Some(details) = &api.details {
                    write!(f, "; details: {}", details)?;
                }
                if let Some(hint) = &api.hint {
                    write!(f, "; hint: {}", hint)?;
                }
                Ok(())
            }
            Error::Realtime(text) => write!(f, "Realtime error: {}", text),
            Error::InvalidInput(text) => write!(f, "invalid input: {}", text),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Error {
        match error.kind() {
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => Error::Timeout,
            _ => Error::Io(error.to_string()),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_postgrest_errors() {
        let body = b"{\"code\":\"23505\",\"details\":\"Key (id)=(1) already exists.\",\"hint\":null,\"message\":\"duplicate key value violates unique constraint\"}";
        let error = ApiError::from_body(409, "Conflict", body);
        assert_eq!(error.code.as_deref(), Some("23505"));
        assert_eq!(
            error.details.as_deref(),
            Some("Key (id)=(1) already exists.")
        );
        assert_eq!(error.hint, None);
        assert_eq!(
            Error::Api(Box::new(error)).to_string(),
            "Supabase returned 409 (23505): duplicate key value violates unique constraint; details: Key (id)=(1) already exists."
        );
    }

    #[test]
    fn reads_auth_and_storage_errors() {
        let auth = ApiError::from_body(
            400,
            "Bad Request",
            b"{\"code\":400,\"error_code\":\"invalid_credentials\",\"msg\":\"Invalid login credentials\"}",
        );
        assert_eq!(auth.code.as_deref(), Some("invalid_credentials"));
        assert_eq!(auth.message, "Invalid login credentials");

        let storage = ApiError::from_body(
            404,
            "Not Found",
            b"{\"statusCode\":\"404\",\"error\":\"not_found\",\"message\":\"Object not found\"}",
        );
        assert_eq!(storage.code.as_deref(), Some("not_found"));
        assert_eq!(storage.message, "Object not found");

        let plain = ApiError::from_body(502, "Bad Gateway", b"");
        assert_eq!(plain.message, "Bad Gateway");
        assert!(Error::Api(Box::new(plain)).is_retryable());
    }
}
