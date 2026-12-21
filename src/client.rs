use crate::auth::Auth;
use crate::error::Result;
use crate::http::{Method, Request};
use crate::json::Json;
use crate::postgrest::QueryBuilder;
use crate::storage::Storage;
use crate::url::{Url, trim_base};

/// A connection to one Supabase project. Cloning it is cheap, and every
/// builder it hands out owns its own copy, so a `Client` can be shared freely.
#[derive(Debug, Clone, PartialEq)]
pub struct Client {
    url: String,
    key: String,
    bearer: Option<String>,
}

impl Client {
    /// `url` is the project URL, as `http://localhost:54321`, and `key` its
    /// anon or service-role key.
    pub fn new(url: &str, key: &str) -> Result<Client> {
        let url = trim_base(url);
        Url::parse(url.as_str())?;
        Ok(Client {
            url,
            key: key.to_string(),
            bearer: None,
        })
    }

    /// A copy of the client that acts as a signed-in user, so row level
    /// security applies to them. Pass [`crate::Session::access_token`].
    pub fn with_auth(&self, access_token: &str) -> Client {
        Client {
            url: self.url.clone(),
            key: self.key.clone(),
            bearer: Some(access_token.to_string()),
        }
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

    /// A request to `{url}{path}` with the project's key headers.
    pub(crate) fn request(&self, method: Method, path: &str) -> Request {
        let url = format!("{}{}", self.url, path);
        self.authorize(Request::new(method, url.as_str()))
    }

    /// A request that authenticates as a given user's token.
    pub(crate) fn request_as(&self, method: Method, path: &str, access_token: &str) -> Request {
        let url = format!("{}{}", self.url, path);
        Request::new(method, url.as_str())
            .header("apikey", self.key.as_str())
            .header("Authorization", format!("Bearer {}", access_token).as_str())
    }

    fn authorize(&self, request: Request) -> Request {
        let token = match &self.bearer {
            Some(token) => token.as_str(),
            None => self.key.as_str(),
        };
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
}
