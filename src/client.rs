use crate::auth::Auth;
use crate::error::Result;
use crate::functions::Functions;
use crate::http::{Limits, Method, Request};
use crate::json::Json;
use crate::postgrest::QueryBuilder;
use crate::storage::Storage;
use crate::url::{Url, trim_base};

/// Settings for a [`Client`], like supabase-go's `CreateClient` options.
///
/// ```ignore
/// let options = ClientOptions::default()
///     .timeout_seconds(10)
///     .header("x-app", "todos")
///     .schema("api");
/// let client = Client::with_options("http://localhost:54321", "anon", options)?;
/// ```
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClientOptions {
    /// Timeouts and the response-size cap for every request.
    pub limits: Limits,
    /// Headers sent with every request.
    pub headers: Vec<(String, String)>,
    /// The database schema that queries use, when a query names none.
    pub schema: Option<String>,
}

impl ClientOptions {
    /// Seconds that a connect, read or write may wait. 0 means forever.
    pub fn timeout_seconds(mut self, seconds: u64) -> ClientOptions {
        self.limits.timeout_seconds = seconds;
        self
    }

    /// The most bytes that one response may have.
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
}

/// A connection to one Supabase project. Cloning it is cheap, and every
/// builder it hands out owns its own copy, so a `Client` can be shared freely.
#[derive(Debug, Clone, PartialEq)]
pub struct Client {
    url: String,
    key: String,
    bearer: Option<String>,
    options: ClientOptions,
}

impl Client {
    /// `url` is the project URL, as `http://localhost:54321`, and `key` its
    /// anon or service-role key.
    pub fn new(url: &str, key: &str) -> Result<Client> {
        Client::with_options(url, key, ClientOptions::default())
    }

    pub fn with_options(url: &str, key: &str, options: ClientOptions) -> Result<Client> {
        let url = trim_base(url);
        Url::parse(url.as_str())?;
        Ok(Client {
            url,
            key: key.to_string(),
            bearer: None,
            options,
        })
    }

    /// A copy of the client that acts as a signed-in user, so row level
    /// security applies to them. Pass [`crate::Session::access_token`].
    pub fn with_auth(&self, access_token: &str) -> Client {
        let mut client = self.clone();
        client.bearer = Some(access_token.to_string());
        client
    }

    pub fn options(&self) -> &ClientOptions {
        &self.options
    }

    pub fn url(&self) -> &str {
        self.url.as_str()
    }

    pub fn key(&self) -> &str {
        self.key.as_str()
    }

    /// Starts a query on a table or view, like supabase-go's `DB.From`.
    pub fn from(&self, table: &str) -> QueryBuilder {
        QueryBuilder::table(self.clone(), table)
    }

    /// Calls a Postgres function, like supabase-go's `DB.Rpc`. The result can
    /// still be filtered and ordered before `execute`.
    pub fn rpc(&self, function: &str, params: Json) -> QueryBuilder {
        QueryBuilder::rpc(self.clone(), function, params)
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

    /// A request to `{url}{path}` with the project's key headers, acting as
    /// the signed-in user if there is one.
    pub(crate) fn request(&self, method: Method, path: &str) -> Request {
        let token = match &self.bearer {
            Some(token) => token.clone(),
            None => self.key.clone(),
        };
        self.request_as(method, path, token.as_str())
    }

    /// A request that authenticates with a given token.
    pub(crate) fn request_as(&self, method: Method, path: &str, token: &str) -> Request {
        let url = format!("{}{}", self.url, path);
        let mut request = Request::new(method, url.as_str());
        request.limits = self.options.limits;
        for pair in self.options.headers.iter() {
            request.set_header(pair.0.as_str(), pair.1.as_str());
        }
        request
            .header("apikey", self.key.as_str())
            .header("Authorization", format!("Bearer {}", token).as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_and_validates_the_url() {
        let client = Client::new("http://localhost:54321/", "anon").unwrap();
        assert_eq!(client.url(), "http://localhost:54321");
        assert!(Client::new("localhost:54321", "anon").is_err());
    }

    #[test]
    fn sends_the_key_or_the_users_token() {
        let client = Client::new("http://localhost:54321", "anon").unwrap();
        let request = client.request(Method::Get, "/rest/v1/todos");
        assert_eq!(request.url, "http://localhost:54321/rest/v1/todos");
        assert_eq!(request.header_value("apikey"), Some("anon"));
        assert_eq!(request.header_value("Authorization"), Some("Bearer anon"));

        let request = client
            .with_auth("user-jwt")
            .request(Method::Get, "/rest/v1/todos");
        assert_eq!(request.header_value("apikey"), Some("anon"));
        assert_eq!(
            request.header_value("Authorization"),
            Some("Bearer user-jwt")
        );
    }

    #[test]
    fn applies_options() {
        let options = ClientOptions::default()
            .timeout_seconds(5)
            .max_response_bytes(1000)
            .header("x-app", "todos");
        let client = Client::with_options("http://localhost:54321", "anon", options).unwrap();
        let request = client
            .with_auth("jwt")
            .request(Method::Get, "/rest/v1/todos");
        assert_eq!(request.limits.timeout_seconds, 5);
        assert_eq!(request.limits.max_response_bytes, 1000);
        assert_eq!(request.header_value("x-app"), Some("todos"));
        assert_eq!(request.header_value("Authorization"), Some("Bearer jwt"));
    }
}
