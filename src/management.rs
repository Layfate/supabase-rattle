//! The Supabase Management API (`https://api.supabase.com/v1`): projects,
//! API keys, SQL, secrets and Edge Functions, with a personal access token
//! or an OAuth token. Optional: most apps never need it.
//!
//! The API is HTTPS only, so this needs the TLS bridge pointed at
//! `api.supabase.com`:
//!
//! ```ignore
//! // tls-bridge --listen 127.0.0.1:8444 --target api.supabase.com
//! let options = ClientOptions::default().tls_bridge("127.0.0.1:8444");
//! let management = ManagementClient::new("sbp_...", options)?;
//! for project in management.list_projects()?.iter() { ... }
//! let rows = management.run_query("abcdefghijklmnop", "select count(*) from todos")?;
//! ```
//!
//! Only the documented v1 endpoints that an SDK commonly needs are here;
//! [`ManagementClient::call`] reaches any other.

use crate::client::ClientOptions;
use crate::error::{Error, Result};
use crate::http::{Method, Request};
use crate::json::Json;
use crate::transport::{HttpTransport, Transport};
use crate::url::encode_component;
use std::fmt;
use std::sync::Arc;

pub const MANAGEMENT_API_URL: &str = "https://api.supabase.com";

/// Which kind of key [`ManagementClient::create_api_key`] makes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ApiKeyType {
    Publishable,
    Secret,
}

impl ApiKeyType {
    pub fn as_str(&self) -> &'static str {
        match self {
            ApiKeyType::Publishable => "publishable",
            ApiKeyType::Secret => "secret",
        }
    }
}

/// A client for the Management API. `Debug` hides the token.
#[derive(Clone)]
pub struct ManagementClient {
    base: String,
    token: String,
    options: ClientOptions,
    transport: Arc<dyn Transport>,
}

impl fmt::Debug for ManagementClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagementClient")
            .field("base", &self.base)
            .field("token", &"[redacted]")
            .finish()
    }
}

impl ManagementClient {
    /// A client for `https://api.supabase.com` with `access_token`.
    pub fn new(access_token: &str, options: ClientOptions) -> Result<ManagementClient> {
        ManagementClient::with_base(MANAGEMENT_API_URL, access_token, options)
    }

    /// A client for another base URL, as a mock in tests.
    pub fn with_base(
        base: &str,
        access_token: &str,
        options: ClientOptions,
    ) -> Result<ManagementClient> {
        // A token read from a file often ends with a line break.
        let access_token = access_token.trim();
        if access_token.is_empty() {
            return Err(Error::InvalidInput("the access token is empty".to_string()));
        }
        let base = crate::url::trim_base(base);
        crate::url::Url::parse(base.as_str())?;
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
        Ok(ManagementClient {
            base,
            token: access_token.to_string(),
            options,
            transport,
        })
    }

    /// Calls any endpoint, as `call(Method::Get, "/v1/organizations", None)`.
    /// An empty answer is `Json::Null`.
    pub fn call(&self, method: Method, path: &str, body: Option<&Json>) -> Result<Json> {
        let url = format!("{}{}", self.base, path);
        let mut request = Request::new(method, url.as_str());
        request.limits = self.options.limits;
        for pair in self.options.headers.iter() {
            request.set_header(pair.0.as_str(), pair.1.as_str());
        }
        request.set_header("Authorization", format!("Bearer {}", self.token).as_str());
        request.set_header("Accept", "application/json");
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = self.transport.send(&request)?.error_for_status()?;
        if response.body.iter().all(|byte| byte.is_ascii_whitespace()) {
            Ok(Json::Null)
        } else {
            response.json()
        }
    }

    fn project_path(project_ref: &str, rest: &str) -> String {
        format!("/v1/projects/{}{}", encode_component(project_ref), rest)
    }

    pub fn list_organizations(&self) -> Result<Json> {
        self.call(Method::Get, "/v1/organizations", None)
    }

    pub fn list_projects(&self) -> Result<Json> {
        self.call(Method::Get, "/v1/projects", None)
    }

    pub fn get_project(&self, project_ref: &str) -> Result<Json> {
        self.call(
            Method::Get,
            ManagementClient::project_path(project_ref, "").as_str(),
            None,
        )
    }

    /// The health of a project's services, as `&["auth", "db", "rest"]`.
    pub fn project_health(&self, project_ref: &str, services: &[&str]) -> Result<Json> {
        let path = ManagementClient::project_path(
            project_ref,
            format!(
                "/health?services={}",
                encode_component(services.join(",").as_str())
            )
            .as_str(),
        );
        self.call(Method::Get, path.as_str(), None)
    }

    pub fn pause_project(&self, project_ref: &str) -> Result<Json> {
        self.call(
            Method::Post,
            ManagementClient::project_path(project_ref, "/pause").as_str(),
            None,
        )
    }

    pub fn restore_project(&self, project_ref: &str) -> Result<Json> {
        self.call(
            Method::Post,
            ManagementClient::project_path(project_ref, "/restore").as_str(),
            None,
        )
    }

    /// The project's API keys. With `reveal`, secret keys come back whole.
    pub fn list_api_keys(&self, project_ref: &str, reveal: bool) -> Result<Json> {
        let rest = if reveal {
            "/api-keys?reveal=true"
        } else {
            "/api-keys"
        };
        self.call(
            Method::Get,
            ManagementClient::project_path(project_ref, rest).as_str(),
            None,
        )
    }

    /// Makes a new publishable or secret key.
    pub fn create_api_key(
        &self,
        project_ref: &str,
        kind: ApiKeyType,
        name: &str,
        description: Option<&str>,
    ) -> Result<Json> {
        let mut body = Json::object().set("type", kind.as_str()).set("name", name);
        if let Some(description) = description {
            body = body.set("description", description);
        }
        self.call(
            Method::Post,
            ManagementClient::project_path(project_ref, "/api-keys").as_str(),
            Some(&body),
        )
    }

    /// Revokes a key at once: anything still using it stops working.
    pub fn delete_api_key(&self, project_ref: &str, key_id: &str) -> Result<Json> {
        let rest = format!("/api-keys/{}", encode_component(key_id));
        self.call(
            Method::Delete,
            ManagementClient::project_path(project_ref, rest.as_str()).as_str(),
            None,
        )
    }

    /// Runs SQL on the project's database as `postgres`, and returns the rows.
    pub fn run_query(&self, project_ref: &str, sql: &str) -> Result<Json> {
        let body = Json::object().set("query", sql);
        self.call(
            Method::Post,
            ManagementClient::project_path(project_ref, "/database/query").as_str(),
            Some(&body),
        )
    }

    pub fn list_backups(&self, project_ref: &str) -> Result<Json> {
        self.call(
            Method::Get,
            ManagementClient::project_path(project_ref, "/database/backups").as_str(),
            None,
        )
    }

    pub fn list_functions(&self, project_ref: &str) -> Result<Json> {
        self.call(
            Method::Get,
            ManagementClient::project_path(project_ref, "/functions").as_str(),
            None,
        )
    }

    /// The names of the project's Edge Function secrets (values are hidden).
    pub fn list_secrets(&self, project_ref: &str) -> Result<Json> {
        self.call(
            Method::Get,
            ManagementClient::project_path(project_ref, "/secrets").as_str(),
            None,
        )
    }

    /// Sets Edge Function secrets, as `&[("STRIPE_KEY", "...")]`.
    pub fn set_secrets(&self, project_ref: &str, secrets: &[(&str, &str)]) -> Result<Json> {
        let mut list = Json::array();
        for pair in secrets.iter() {
            list = list.push(Json::object().set("name", pair.0).set("value", pair.1));
        }
        self.call(
            Method::Post,
            ManagementClient::project_path(project_ref, "/secrets").as_str(),
            Some(&list),
        )
    }

    pub fn delete_secrets(&self, project_ref: &str, names: &[&str]) -> Result<Json> {
        let mut list = Json::array();
        for name in names.iter() {
            list = list.push(*name);
        }
        self.call(
            Method::Delete,
            ManagementClient::project_path(project_ref, "/secrets").as_str(),
            Some(&list),
        )
    }
}
