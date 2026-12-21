//! Supabase Edge Functions (`/functions/v1`).
//!
//! ```ignore
//! let reply = client.functions().invoke("hello", &Json::object().set("name", "Ana"))?;
//! println!("{}", reply.json()?);
//! ```

use crate::client::Client;
use crate::error::{ApiError, Error, Result};
use crate::http::{Method, Response};
use crate::json::Json;
use crate::url::encode_path;

/// Where an Edge Function runs. `Any` lets Supabase choose (the nearest).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FunctionRegion {
    Any,
    ApNortheast1,
    ApNortheast2,
    ApSouth1,
    ApSoutheast1,
    ApSoutheast2,
    CaCentral1,
    EuCentral1,
    EuWest1,
    EuWest2,
    EuWest3,
    SaEast1,
    UsEast1,
    UsWest1,
    UsWest2,
}

impl FunctionRegion {
    pub fn as_str(&self) -> &'static str {
        match self {
            FunctionRegion::Any => "any",
            FunctionRegion::ApNortheast1 => "ap-northeast-1",
            FunctionRegion::ApNortheast2 => "ap-northeast-2",
            FunctionRegion::ApSouth1 => "ap-south-1",
            FunctionRegion::ApSoutheast1 => "ap-southeast-1",
            FunctionRegion::ApSoutheast2 => "ap-southeast-2",
            FunctionRegion::CaCentral1 => "ca-central-1",
            FunctionRegion::EuCentral1 => "eu-central-1",
            FunctionRegion::EuWest1 => "eu-west-1",
            FunctionRegion::EuWest2 => "eu-west-2",
            FunctionRegion::EuWest3 => "eu-west-3",
            FunctionRegion::SaEast1 => "sa-east-1",
            FunctionRegion::UsEast1 => "us-east-1",
            FunctionRegion::UsWest1 => "us-west-1",
            FunctionRegion::UsWest2 => "us-west-2",
        }
    }
}

/// What to send to a function.
#[derive(Debug, Clone, PartialEq)]
pub enum InvokeBody {
    None,
    Json(Json),
    Text(String),
    /// Bytes, with their content type.
    Bytes(Vec<u8>, String),
}

/// Everything about one call. Start from `InvokeOptions::default()`.
#[derive(Debug, Clone, PartialEq)]
pub struct InvokeOptions {
    pub method: Method,
    pub body: InvokeBody,
    pub headers: Vec<(String, String)>,
    pub region: FunctionRegion,
    /// Seconds to wait, in place of the client's timeout.
    pub timeout_seconds: Option<u64>,
    /// Query parameters.
    pub query: Vec<(String, String)>,
}

impl Default for InvokeOptions {
    fn default() -> InvokeOptions {
        InvokeOptions {
            method: Method::Post,
            body: InvokeBody::None,
            headers: Vec::new(),
            region: FunctionRegion::Any,
            timeout_seconds: None,
            query: Vec::new(),
        }
    }
}

impl InvokeOptions {
    pub fn method(mut self, method: Method) -> InvokeOptions {
        self.method = method;
        self
    }

    pub fn json(mut self, body: Json) -> InvokeOptions {
        self.body = InvokeBody::Json(body);
        self
    }

    pub fn text(mut self, body: &str) -> InvokeOptions {
        self.body = InvokeBody::Text(body.to_string());
        self
    }

    pub fn bytes(mut self, body: Vec<u8>, content_type: &str) -> InvokeOptions {
        self.body = InvokeBody::Bytes(body, content_type.to_string());
        self
    }

    pub fn header(mut self, name: &str, value: &str) -> InvokeOptions {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn region(mut self, region: FunctionRegion) -> InvokeOptions {
        self.region = region;
        self
    }

    pub fn timeout_seconds(mut self, seconds: u64) -> InvokeOptions {
        self.timeout_seconds = Some(seconds);
        self
    }

    pub fn query(mut self, name: &str, value: &str) -> InvokeOptions {
        self.query.push((name.to_string(), value.to_string()));
        self
    }
}

#[derive(Debug, Clone)]
pub struct Functions {
    client: Client,
}

impl Functions {
    pub(crate) fn new(client: Client) -> Functions {
        Functions { client }
    }

    fn path(name: &str) -> String {
        format!(
            "/functions/v1/{}",
            encode_path(name.trim_start_matches('/'))
        )
    }

    /// POSTs `body` as JSON to the function. The response is returned as is,
    /// since a function may answer with JSON, text or bytes; a status outside
    /// 200..=299 becomes [`crate::Error::Api`].
    pub fn invoke(&self, name: &str, body: &Json) -> Result<Response> {
        let request = self
            .client
            .request(Method::Post, Functions::path(name).as_str())
            .json(body)
            .header("Accept", "*/*");
        self.client.execute(request)?.error_for_status()
    }

    /// Calls a function with full control of the request. The answer may be
    /// JSON, text or bytes ([`Response::json`], [`Response::text`], or
    /// `body`). A relay failure (the function never ran) is an
    /// [`Error::Api`] with code `relay_error`.
    pub fn invoke_with_options(&self, name: &str, options: &InvokeOptions) -> Result<Response> {
        let mut query = options.query.clone();
        if options.region != FunctionRegion::Any {
            query.push((
                "forceFunctionRegion".to_string(),
                options.region.as_str().to_string(),
            ));
        }
        let mut path = Functions::path(name);
        if !query.is_empty() {
            path = format!("{}?{}", path, crate::url::query_string(&query));
        }
        let mut request = self
            .client
            .request(options.method, path.as_str())
            .header("Accept", "*/*");
        request = match &options.body {
            InvokeBody::None => request,
            InvokeBody::Json(json) => request.json(json),
            InvokeBody::Text(text) => request.bytes(text.as_bytes().to_vec(), "text/plain"),
            InvokeBody::Bytes(bytes, content_type) => {
                request.bytes(bytes.clone(), content_type.as_str())
            }
        };
        if options.region != FunctionRegion::Any {
            request.set_header("x-region", options.region.as_str());
        }
        for pair in options.headers.iter() {
            request.set_header(pair.0.as_str(), pair.1.as_str());
        }
        if let Some(seconds) = options.timeout_seconds {
            request.limits.timeout_seconds = seconds;
        }
        let response = self.client.execute(request)?;
        let relay = response
            .header("x-relay-error")
            .map(|value| value.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if relay {
            let mut error = ApiError::from_body(
                response.status,
                response.reason.as_str(),
                response.body.as_slice(),
            );
            error.code = Some("relay_error".to_string());
            return Err(Error::Api(Box::new(error)));
        }
        response.error_for_status()
    }

    /// Calls the function with any method, body and extra headers.
    pub fn invoke_with(
        &self,
        name: &str,
        method: Method,
        body: Vec<u8>,
        content_type: &str,
        headers: &[(&str, &str)],
    ) -> Result<Response> {
        let mut request = self
            .client
            .request(method, Functions::path(name).as_str())
            .header("Accept", "*/*");
        if !body.is_empty() {
            request = request.bytes(body, content_type);
        }
        for pair in headers.iter() {
            request.set_header(pair.0, pair.1);
        }
        self.client.execute(request)?.error_for_status()
    }
}
