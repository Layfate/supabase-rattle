//! Supabase Edge Functions (`/functions/v1`).
//!
//! ```ignore
//! let reply = client.functions().invoke("hello", &Json::object().set("name", "Ana"))?;
//! println!("{}", reply.json()?);
//! ```

use crate::client::Client;
use crate::error::Result;
use crate::http::{Method, Response};
use crate::json::Json;
use crate::url::encode_path;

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
