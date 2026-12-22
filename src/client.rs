use crate::auth::Auth;
use crate::error::{Error, Result};
use crate::functions::Functions;
use crate::http::{Limits, Method, Request, Response};
use crate::json::Json;
use crate::postgrest::QueryBuilder;
use crate::realtime::Realtime;
use crate::storage::Storage;
use crate::transport::{HttpTransport, Transport};
use crate::url::{Url, trim_base};
use std::fmt;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

/// Which kind of project key the client holds. Supabase is retiring the
/// legacy JWT keys (`anon`, `service_role`) in early 2027, in favor of
/// `sb_publishable_...` and `sb_secret_...` keys.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum KeyKind {
    /// `sb_publishable_...`: safe to ship to users; acts as the `anon` role.
    Publishable,
    /// `sb_secret_...`: server only; acts as `service_role` and bypasses RLS.
    Secret,
    /// A legacy `anon` or `service_role` JWT.
    LegacyJwt,
    /// Anything else, sent like a legacy key.
    Unknown,
}

impl KeyKind {
    pub fn of(key: &str) -> KeyKind {
        if key.starts_with("sb_publishable_") {
            KeyKind::Publishable
        } else if key.starts_with("sb_secret_") {
            KeyKind::Secret
        } else if key.split('.').count() == 3 {
            KeyKind::LegacyJwt
        } else {
            KeyKind::Unknown
        }
    }

    /// The new keys aren't JWTs, so they go only in the `apikey` header and
    /// never as `Authorization: Bearer`.
    pub fn may_be_bearer(&self) -> bool {
        matches!(self, KeyKind::LegacyJwt | KeyKind::Unknown)
    }
}

/// When to try a request again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetryPolicy {
    /// Tries after the first. 0 turns retries off.
    pub max_retries: u32,
    /// The first wait, doubled after each try.
    pub base_delay_ms: u64,
    /// The longest wait, including a server's `Retry-After`.
    pub max_delay_ms: u64,
}

impl Default for RetryPolicy {
    /// Two retries, after 200 ms and 400 ms, of idempotent requests only.
    fn default() -> RetryPolicy {
        RetryPolicy {
            max_retries: 2,
            base_delay_ms: 200,
            max_delay_ms: 5_000,
        }
    }
}

impl RetryPolicy {
    pub fn none() -> RetryPolicy {
        RetryPolicy {
            max_retries: 0,
            base_delay_ms: 0,
            max_delay_ms: 0,
        }
    }

    /// The wait before retry number `attempt` (0 for the first retry).
    pub fn delay(&self, attempt: u32) -> Duration {
        let factor = if attempt >= 20 {
            1u64 << 20
        } else {
            1u64 << attempt
        };
        let delay = self.base_delay_ms.saturating_mul(factor);
        Duration::from_millis(if delay > self.max_delay_ms {
            self.max_delay_ms
        } else {
            delay
        })
    }
}

/// Settings for a [`Client`].
///
/// ```ignore
/// let options = ClientOptions::default()
///     .timeout_seconds(10)
///     .header("x-app", "todos")
///     .schema("api")
///     .tls_bridge("127.0.0.1:8443");
/// let client = Client::with_options("https://abc.supabase.co", "sb_publishable_...", options)?;
/// ```
#[derive(Clone)]
pub struct ClientOptions {
    /// Timeouts and the response-size cap for every request.
    pub limits: Limits,
    /// Headers sent with every request.
    pub headers: Vec<(String, String)>,
    /// The database schema that queries use, when a query names none.
    pub schema: Option<String>,
    /// `host:port` of a local TLS bridge, for `https://` projects.
    pub tls_bridge: Option<String>,
    /// Reuse connections between requests. On by default.
    pub keep_alive: bool,
    pub retry: RetryPolicy,
    /// Your own transport, in place of the default one. `tls_bridge` and
    /// `keep_alive` then don't apply.
    pub transport: Option<Arc<dyn Transport>>,
}

impl Default for ClientOptions {
    fn default() -> ClientOptions {
        ClientOptions {
            limits: Limits::default(),
            headers: Vec::new(),
            schema: None,
            tls_bridge: None,
            keep_alive: true,
            retry: RetryPolicy::default(),
            transport: None,
        }
    }
}

impl fmt::Debug for ClientOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|pair| pair.0.as_str()).collect();
        f.debug_struct("ClientOptions")
            .field("limits", &self.limits)
            .field("header_names", &names)
            .field("schema", &self.schema)
            .field("tls_bridge", &self.tls_bridge)
            .field("keep_alive", &self.keep_alive)
            .field("retry", &self.retry)
            .field("custom_transport", &self.transport.is_some())
            .finish()
    }
}

impl ClientOptions {
    /// Seconds that a connect, read or write may wait. 0 means forever.
    pub fn timeout_seconds(mut self, seconds: u64) -> ClientOptions {
        self.limits.timeout_seconds = seconds;
        self
    }

    /// The most bytes that one buffered response may have.
    pub fn max_response_bytes(mut self, bytes: usize) -> ClientOptions {
        self.limits.max_response_bytes = bytes;
        self
    }

    pub fn header(mut self, name: &str, value: &str) -> ClientOptions {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn schema(mut self, name: &str) -> ClientOptions {
        self.schema = Some(name.to_string());
        self
    }

    /// Sends `https://` requests through a local TLS bridge at `address`,
    /// as `"127.0.0.1:8443"`. See `docs/TLS.md`.
    pub fn tls_bridge(mut self, address: &str) -> ClientOptions {
        self.tls_bridge = Some(address.to_string());
        self
    }

    pub fn keep_alive(mut self, on: bool) -> ClientOptions {
        self.keep_alive = on;
        self
    }

    pub fn retry(mut self, policy: RetryPolicy) -> ClientOptions {
        self.retry = policy;
        self
    }

    pub fn transport(mut self, transport: Arc<dyn Transport>) -> ClientOptions {
        self.transport = Some(transport);
        self
    }
}

/// A connection to one Supabase project. Cloning it is cheap and shares the
/// connection pool, so one `Client` can serve many threads.
#[derive(Clone)]
pub struct Client {
    url: String,
    key: String,
    bearer: Option<String>,
    options: ClientOptions,
    transport: Arc<dyn Transport>,
}

/// Prints the client with its key and token redacted.
impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("url", &self.url)
            .field("key", &redacted(self.key.as_str()))
            .field("signed_in", &self.bearer.is_some())
            .field("options", &self.options)
            .finish()
    }
}

/// A key or token as it is safe to print: its kind and nothing of its value.
pub fn redacted(secret: &str) -> String {
    match KeyKind::of(secret) {
        KeyKind::Publishable => "sb_publishable_[redacted]".to_string(),
        KeyKind::Secret => "sb_secret_[redacted]".to_string(),
        KeyKind::LegacyJwt => "[redacted JWT]".to_string(),
        KeyKind::Unknown => "[redacted]".to_string(),
    }
}

/// Waits before a retry, unless the request is cancelled meanwhile.
fn wait(request: &Request, delay: Duration) {
    match &request.cancel {
        Some(token) => token.sleep(delay),
        None => std::thread::sleep(delay),
    }
}

fn env_var(name: &str) -> Option<String> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => Some(value.trim().to_string()),
        _ => None,
    }
}

impl Client {
    /// `url` is the project URL, as `http://localhost:54321`, and `key` its
    /// publishable or secret key (or a legacy anon or service-role key).
    pub fn new(url: &str, key: &str) -> Result<Client> {
        Client::with_options(url, key, ClientOptions::default())
    }

    pub fn with_options(url: &str, key: &str, options: ClientOptions) -> Result<Client> {
        let url = trim_base(url);
        Url::parse(url.as_str())?;
        // A key read from a file often ends with a line break.
        let key = key.trim();
        if key.is_empty() {
            return Err(Error::InvalidInput("the API key is empty".to_string()));
        }
        let transport: Arc<dyn Transport> = match &options.transport {
            Some(transport) => transport.clone(),
            None => {
                let mut transport = if options.keep_alive {
                    HttpTransport::pooled()
                } else {
                    HttpTransport::new()
                };
                if let Some(bridge) = &options.tls_bridge {
                    transport = transport.with_tls_bridge(bridge.as_str());
                }
                Arc::new(transport)
            }
        };
        Ok(Client {
            url,
            key: key.to_string(),
            bearer: None,
            options,
            transport,
        })
    }

    /// A client from environment variables:
    ///
    /// - `SUPABASE_URL` (required)
    /// - the key, from the first of `SUPABASE_KEY`, `SUPABASE_PUBLISHABLE_KEY`,
    ///   `SUPABASE_ANON_KEY`, `SUPABASE_SECRET_KEY`, `SUPABASE_SERVICE_ROLE_KEY`
    /// - optional: `SUPABASE_TLS_BRIDGE`, `SUPABASE_TIMEOUT_SECONDS`, `SUPABASE_SCHEMA`
    pub fn from_env() -> Result<Client> {
        let url = match env_var("SUPABASE_URL") {
            Some(url) => url,
            None => return Err(Error::InvalidInput("SUPABASE_URL isn't set".to_string())),
        };
        let mut key = None;
        for name in [
            "SUPABASE_KEY",
            "SUPABASE_PUBLISHABLE_KEY",
            "SUPABASE_ANON_KEY",
            "SUPABASE_SECRET_KEY",
            "SUPABASE_SERVICE_ROLE_KEY",
        ] {
            if let Some(found) = env_var(name) {
                key = Some(found);
                break;
            }
        }
        let key = match key {
            Some(key) => key,
            None => {
                return Err(Error::InvalidInput(
                    "no key: set SUPABASE_KEY or SUPABASE_PUBLISHABLE_KEY".to_string(),
                ));
            }
        };
        let mut options = ClientOptions::default();
        if let Some(bridge) = env_var("SUPABASE_TLS_BRIDGE") {
            options = options.tls_bridge(bridge.as_str());
        }
        if let Some(seconds) = env_var("SUPABASE_TIMEOUT_SECONDS") {
            match seconds.parse::<u64>() {
                Ok(seconds) => options = options.timeout_seconds(seconds),
                Err(_) => {
                    return Err(Error::InvalidInput(
                        "SUPABASE_TIMEOUT_SECONDS isn't a whole number".to_string(),
                    ));
                }
            }
        }
        if let Some(schema) = env_var("SUPABASE_SCHEMA") {
            options = options.schema(schema.as_str());
        }
        Client::with_options(url.as_str(), key.as_str(), options)
    }

    /// A copy of the client that acts as a signed-in user, so row level
    /// security applies to them. It shares the connection pool.
    pub fn with_auth(&self, access_token: &str) -> Client {
        let mut client = self.clone();
        client.bearer = Some(access_token.to_string());
        client
    }

    pub fn url(&self) -> &str {
        self.url.as_str()
    }

    pub fn key(&self) -> &str {
        self.key.as_str()
    }

    pub fn key_kind(&self) -> KeyKind {
        KeyKind::of(self.key.as_str())
    }

    /// The signed-in user's access token, after [`Client::with_auth`].
    pub fn access_token(&self) -> Option<&str> {
        self.bearer.as_deref()
    }

    pub fn options(&self) -> &ClientOptions {
        &self.options
    }

    /// Starts a query on a table or view.
    pub fn from(&self, table: &str) -> QueryBuilder {
        QueryBuilder::table(self.clone(), table)
    }

    /// Starts a typed query on `T`'s table. See [`crate::typed`].
    pub fn table<T: crate::typed::Table>(&self) -> crate::typed::TypedQuery<T> {
        crate::typed::TypedQuery::new(self)
    }

    /// Calls a Postgres function. The result can still be filtered and
    /// ordered before `execute`.
    pub fn rpc(&self, function: &str, params: Json) -> QueryBuilder {
        QueryBuilder::rpc(self.clone(), function, params)
    }

    /// Like [`Client::rpc`], for a function that only reads (`stable` or
    /// `immutable`). It is a `GET`, so it is retried like any other read, and
    /// caches may keep the answer. The arguments go into the URL: don't pass
    /// secrets.
    pub fn rpc_get(&self, function: &str, params: &Json) -> QueryBuilder {
        QueryBuilder::rpc_get(self.clone(), function, params)
    }

    /// Sign-up, sign-in and the rest of Supabase Auth.
    pub fn auth(&self) -> Auth {
        Auth::new(self.clone())
    }

    /// Buckets and files.
    pub fn storage(&self) -> Storage {
        Storage::new(self.clone())
    }

    /// Edge Functions.
    pub fn functions(&self) -> Functions {
        Functions::new(self.clone())
    }

    /// Broadcast, Presence and Postgres Changes over a WebSocket.
    pub fn realtime(&self) -> Realtime {
        Realtime::new(self.clone())
    }

    /// A request to `{url}{path}` with the project's key headers, acting as
    /// the signed-in user if there is one.
    pub fn request(&self, method: Method, path: &str) -> Request {
        let token = self.bearer.clone();
        self.request_with_token(method, path, token.as_deref())
    }

    /// A request that authenticates with a user's access token.
    pub fn request_as(&self, method: Method, path: &str, access_token: &str) -> Request {
        self.request_with_token(method, path, Some(access_token))
    }

    fn request_with_token(&self, method: Method, path: &str, token: Option<&str>) -> Request {
        let url = format!("{}{}", self.url, path);
        let mut request = Request::new(method, url.as_str());
        request.limits = self.options.limits;
        for pair in self.options.headers.iter() {
            request.set_header(pair.0.as_str(), pair.1.as_str());
        }
        request.set_header("apikey", self.key.as_str());
        let bearer = match token {
            Some(token) => Some(token),
            None if self.key_kind().may_be_bearer() => Some(self.key.as_str()),
            None => None,
        };
        if let Some(bearer) = bearer {
            request.set_header("Authorization", format!("Bearer {}", bearer).as_str());
        }
        request
    }

    /// Sends a request, retrying idempotent ones that fail in a way that may
    /// pass, with exponential backoff. The response is returned whatever its
    /// status; see [`Response::error_for_status`].
    pub fn execute(&self, request: Request) -> Result<Response> {
        request.check_headers()?;
        let policy = self.options.retry;
        let retryable = request.method.is_idempotent();
        let mut attempt: u32 = 0;
        loop {
            let result = self.transport.send(&request);
            let may_retry = retryable && attempt < policy.max_retries;
            match result {
                Ok(response) => {
                    let status_retryable = response.status == 408
                        || response.status == 429
                        || (502..=504).contains(&response.status)
                        || (520..=530).contains(&response.status);
                    if !(may_retry && status_retryable) {
                        return Ok(response);
                    }
                    let mut delay = policy.delay(attempt);
                    if let Some(after) = response.header("Retry-After") {
                        if let Ok(seconds) = after.trim().parse::<u64>() {
                            let wanted = Duration::from_secs(seconds);
                            let most = Duration::from_millis(policy.max_delay_ms);
                            delay = if wanted > most { most } else { wanted };
                        }
                    }
                    wait(&request, delay);
                }
                Err(error) => {
                    let transient = matches!(error, Error::Io(_) | Error::Timeout);
                    if !(may_retry && transient) {
                        return Err(error);
                    }
                    wait(&request, policy.delay(attempt));
                }
            }
            if let Some(token) = &request.cancel {
                if token.is_cancelled() {
                    return Err(Error::Cancelled);
                }
            }
            attempt += 1;
        }
    }

    /// Sends a request and streams a successful body into `sink`, with no
    /// retries (the sink may already have bytes).
    pub fn execute_to(&self, request: Request, sink: &mut dyn Write) -> Result<Response> {
        request.check_headers()?;
        self.transport.send_to(&request, sink)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_and_validates() {
        let client = Client::new("http://localhost:54321/", "anon.jwt.key").unwrap();
        assert_eq!(client.url(), "http://localhost:54321");
        assert!(Client::new("localhost:54321", "k").is_err());
        assert!(Client::new("http://localhost:54321", " ").is_err());
    }

    #[test]
    fn sends_legacy_keys_as_bearer() {
        let client = Client::new("http://localhost:54321", "a.b.c").unwrap();
        let request = client.request(Method::Get, "/rest/v1/todos");
        assert_eq!(request.url, "http://localhost:54321/rest/v1/todos");
        assert_eq!(request.header_value("apikey"), Some("a.b.c"));
        assert_eq!(request.header_value("Authorization"), Some("Bearer a.b.c"));
    }

    #[test]
    fn keeps_new_keys_out_of_authorization() {
        for key in ["sb_publishable_abc", "sb_secret_abc"] {
            let client = Client::new("http://localhost:54321", key).unwrap();
            let request = client.request(Method::Get, "/rest/v1/todos");
            assert_eq!(request.header_value("apikey"), Some(key));
            assert_eq!(request.header_value("Authorization"), None);

            let request = client
                .with_auth("user-jwt")
                .request(Method::Get, "/rest/v1/todos");
            assert_eq!(request.header_value("apikey"), Some(key));
            assert_eq!(
                request.header_value("Authorization"),
                Some("Bearer user-jwt")
            );
        }
    }

    #[test]
    fn redacts_keys_in_debug() {
        let client = Client::new("http://localhost:54321", "sb_secret_supersecret")
            .unwrap()
            .with_auth("eyJhbGciOi.payload.signature");
        let printed = format!("{:?}", client);
        assert!(!printed.contains("supersecret"));
        assert!(!printed.contains("payload"));
        assert!(printed.contains("sb_secret_[redacted]"));
    }

    #[test]
    fn applies_options() {
        let options = ClientOptions::default()
            .timeout_seconds(5)
            .max_response_bytes(1000)
            .header("x-app", "todos");
        let client = Client::with_options("http://localhost:54321", "a.b.c", options).unwrap();
        let request = client
            .with_auth("jwt")
            .request(Method::Get, "/rest/v1/todos");
        assert_eq!(request.limits.timeout_seconds, 5);
        assert_eq!(request.limits.max_response_bytes, 1000);
        assert_eq!(request.header_value("x-app"), Some("todos"));
        assert_eq!(request.header_value("Authorization"), Some("Bearer jwt"));
    }

    #[test]
    fn backs_off_exponentially() {
        let policy = RetryPolicy {
            max_retries: 5,
            base_delay_ms: 100,
            max_delay_ms: 1000,
        };
        assert_eq!(policy.delay(0), Duration::from_millis(100));
        assert_eq!(policy.delay(1), Duration::from_millis(200));
        assert_eq!(policy.delay(3), Duration::from_millis(800));
        assert_eq!(policy.delay(4), Duration::from_millis(1000));
        assert_eq!(policy.delay(60), Duration::from_millis(1000));
    }

    #[test]
    fn tells_key_kinds_apart() {
        assert_eq!(KeyKind::of("sb_publishable_x"), KeyKind::Publishable);
        assert_eq!(KeyKind::of("sb_secret_x"), KeyKind::Secret);
        assert_eq!(KeyKind::of("aaa.bbb.ccc"), KeyKind::LegacyJwt);
        assert_eq!(KeyKind::of("plain"), KeyKind::Unknown);
    }
}
