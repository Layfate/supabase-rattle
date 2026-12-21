//! Supabase Storage (`/storage/v1`), like supabase-go's `Storage` field.
//!
//! ```ignore
//! let avatars = client.storage().from("avatars");
//! avatars.upload("ana/face.png", bytes.as_slice(), &FileOptions::new("image/png"))?;
//! let url = avatars.public_url("ana/face.png");
//! ```

use crate::client::Client;
use crate::error::{Error, Result};
use crate::http::Method;
use crate::json::Json;
use crate::url::{encode_component, encode_path};

#[derive(Debug, Clone, PartialEq)]
pub struct Bucket {
    pub id: String,
    pub name: String,
    pub public: bool,
    pub raw: Json,
}

impl Bucket {
    pub fn from_json(json: &Json) -> Result<Bucket> {
        let id = match json.str_field("id") {
            Some(id) => id,
            None => return Err(Error::Json("the bucket has no \"id\"".to_string())),
        };
        Ok(Bucket {
            name: json.str_field("name").unwrap_or_else(|| id.clone()),
            id,
            public: json
                .get("public")
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
            raw: json.clone(),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileObject {
    /// The name within the listed folder, or the full path after a remove.
    pub name: String,
    /// `None` for a folder.
    pub id: Option<String>,
    pub raw: Json,
}

impl FileObject {
    pub fn from_json(json: &Json) -> Result<FileObject> {
        match json.str_field("name") {
            Some(name) => Ok(FileObject {
                name,
                id: json.str_field("id"),
                raw: json.clone(),
            }),
            None => Err(Error::Json("the file has no \"name\"".to_string())),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileOptions {
    pub content_type: String,
    /// Replace a file that is already at the path.
    pub upsert: bool,
    /// The `Cache-Control` max-age, in seconds, as `"3600"`.
    pub cache_control: Option<String>,
}

impl FileOptions {
    pub fn new(content_type: &str) -> FileOptions {
        FileOptions {
            content_type: content_type.to_string(),
            upsert: false,
            cache_control: None,
        }
    }

    pub fn upsert(mut self, upsert: bool) -> FileOptions {
        self.upsert = upsert;
        self
    }

    pub fn cache_control(mut self, seconds: u64) -> FileOptions {
        self.cache_control = Some(seconds.to_string());
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Storage {
    client: Client,
}

fn json_array(json: &Json) -> Result<&Vec<Json>> {
    match json.as_array() {
        Some(items) => Ok(items),
        None => Err(Error::Json("expected an array".to_string())),
    }
}

impl Storage {
    pub(crate) fn new(client: Client) -> Storage {
        Storage { client }
    }

    fn call(&self, method: Method, path: &str, body: Option<&Json>) -> Result<Json> {
        let request = self.client.request(method, path);
        let request = match body {
            Some(body) => request.json(body),
            None => request,
        };
        request.send()?.error_for_status()?.json()
    }

    pub fn list_buckets(&self) -> Result<Vec<Bucket>> {
        let json = self.call(Method::Get, "/storage/v1/bucket", None)?;
        let mut buckets = Vec::new();
        for item in json_array(&json)?.iter() {
            buckets.push(Bucket::from_json(item)?);
        }
        Ok(buckets)
    }

    pub fn get_bucket(&self, id: &str) -> Result<Bucket> {
        let path = format!("/storage/v1/bucket/{}", encode_component(id));
        Bucket::from_json(&self.call(Method::Get, path.as_str(), None)?)
    }

    /// Creates a bucket. Anyone can read files in a public one.
    pub fn create_bucket(&self, id: &str, public: bool) -> Result<()> {
        let body = Json::object()
            .set("id", id)
            .set("name", id)
            .set("public", public);
        self.call(Method::Post, "/storage/v1/bucket", Some(&body))?;
        Ok(())
    }

    pub fn update_bucket(&self, id: &str, public: bool) -> Result<()> {
        let path = format!("/storage/v1/bucket/{}", encode_component(id));
        let body = Json::object()
            .set("id", id)
            .set("name", id)
            .set("public", public);
        self.call(Method::Put, path.as_str(), Some(&body))?;
        Ok(())
    }

    /// Deletes every file in a bucket.
    pub fn empty_bucket(&self, id: &str) -> Result<()> {
        let path = format!("/storage/v1/bucket/{}/empty", encode_component(id));
        self.call(Method::Post, path.as_str(), None)?;
        Ok(())
    }

    /// Deletes a bucket, which must be empty.
    pub fn delete_bucket(&self, id: &str) -> Result<()> {
        let path = format!("/storage/v1/bucket/{}", encode_component(id));
        self.call(Method::Delete, path.as_str(), None)?;
        Ok(())
    }

    /// The files in one bucket.
    pub fn from(&self, bucket: &str) -> BucketApi {
        BucketApi {
            client: self.client.clone(),
            bucket: bucket.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BucketApi {
    client: Client,
    bucket: String,
}

impl BucketApi {
    fn object_path(&self, path: &str) -> String {
        format!(
            "/storage/v1/object/{}/{}",
            encode_component(self.bucket.as_str()),
            encode_path(path.trim_start_matches('/'))
        )
    }

    fn send_file(
        &self,
        method: Method,
        path: &str,
        bytes: &[u8],
        options: &FileOptions,
    ) -> Result<String> {
        let mut request = self
            .client
            .request(method, self.object_path(path).as_str())
            .bytes(bytes.to_vec(), options.content_type.as_str());
        request.set_header("x-upsert", if options.upsert { "true" } else { "false" });
        if let Some(seconds) = &options.cache_control {
            request.set_header("Cache-Control", format!("max-age={}", seconds).as_str());
        }
        let json = request.send()?.error_for_status()?.json()?;
        // The answer is {"Key": "bucket/path"}.
        Ok(json
            .str_field("Key")
            .unwrap_or_else(|| format!("{}/{}", self.bucket, path)))
    }

    /// Uploads a file, and returns its key, as `"avatars/ana/face.png"`.
    pub fn upload(&self, path: &str, bytes: &[u8], options: &FileOptions) -> Result<String> {
        self.send_file(Method::Post, path, bytes, options)
    }

    /// Replaces a file that is already there.
    pub fn update(&self, path: &str, bytes: &[u8], options: &FileOptions) -> Result<String> {
        self.send_file(Method::Put, path, bytes, options)
    }

    /// The file's bytes. Private buckets need a key or a user's token that may
    /// read it.
    pub fn download(&self, path: &str) -> Result<Vec<u8>> {
        let request = self
            .client
            .request(Method::Get, self.object_path(path).as_str())
            .header("Accept", "*/*");
        let response = request.send()?.error_for_status()?;
        Ok(response.body)
    }

    /// The files and folders directly inside `prefix` (`""` for the root).
    pub fn list(&self, prefix: &str, limit: u64, offset: u64) -> Result<Vec<FileObject>> {
        let path = format!(
            "/storage/v1/object/list/{}",
            encode_component(self.bucket.as_str())
        );
        let body = Json::object()
            .set("prefix", prefix)
            .set("limit", limit)
            .set("offset", offset)
            .set(
                "sortBy",
                Json::object().set("column", "name").set("order", "asc"),
            );
        let request = self.client.request(Method::Post, path.as_str()).json(&body);
        let json = request.send()?.error_for_status()?.json()?;
        let mut files = Vec::new();
        for item in json_array(&json)?.iter() {
            files.push(FileObject::from_json(item)?);
        }
        Ok(files)
    }

    /// Deletes files, and returns the ones that were deleted.
    pub fn remove(&self, paths: &[&str]) -> Result<Vec<FileObject>> {
        let path = format!(
            "/storage/v1/object/{}",
            encode_component(self.bucket.as_str())
        );
        let mut prefixes = Json::array();
        for item in paths.iter() {
            prefixes = prefixes.push(*item);
        }
        let body = Json::object().set("prefixes", prefixes);
        let request = self
            .client
            .request(Method::Delete, path.as_str())
            .json(&body);
        let json = request.send()?.error_for_status()?.json()?;
        let mut files = Vec::new();
        for item in json_array(&json)?.iter() {
            files.push(FileObject::from_json(item)?);
        }
        Ok(files)
    }

    /// Moves a file within the bucket.
    pub fn move_file(&self, from: &str, to: &str) -> Result<()> {
        let body = Json::object()
            .set("bucketId", self.bucket.as_str())
            .set("sourceKey", from)
            .set("destinationKey", to);
        let request = self
            .client
            .request(Method::Post, "/storage/v1/object/move")
            .json(&body);
        request.send()?.error_for_status()?;
        Ok(())
    }

    /// A URL that anyone can use to download the file for `expires_in` seconds.
    pub fn create_signed_url(&self, path: &str, expires_in: u64) -> Result<String> {
        let target = format!(
            "/storage/v1/object/sign/{}/{}",
            encode_component(self.bucket.as_str()),
            encode_path(path.trim_start_matches('/'))
        );
        let body = Json::object().set("expiresIn", expires_in);
        let request = self
            .client
            .request(Method::Post, target.as_str())
            .json(&body);
        let json = request.send()?.error_for_status()?.json()?;
        match json.str_field("signedURL") {
            Some(signed) => Ok(format!("{}/storage/v1{}", self.client.url(), signed)),
            None => Err(Error::Json("the answer has no \"signedURL\"".to_string())),
        }
    }

    /// The URL of a file in a public bucket. It makes no request.
    pub fn public_url(&self, path: &str) -> String {
        format!(
            "{}/storage/v1/object/public/{}/{}",
            self.client.url(),
            encode_component(self.bucket.as_str()),
            encode_path(path.trim_start_matches('/'))
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_public_urls() {
        let client = Client::new("http://localhost:54321", "anon").unwrap();
        let avatars = client.storage().from("avatars");
        assert_eq!(
            avatars.public_url("/ana/my face.png"),
            "http://localhost:54321/storage/v1/object/public/avatars/ana/my%20face.png"
        );
    }

    #[test]
    fn reads_buckets_and_files() {
        let bucket = Bucket::from_json(
            &Json::parse("{\"id\":\"avatars\",\"name\":\"avatars\",\"public\":true}").unwrap(),
        )
        .unwrap();
        assert_eq!(bucket.id, "avatars");
        assert!(bucket.public);
        let folder =
            FileObject::from_json(&Json::parse("{\"name\":\"ana\",\"id\":null}").unwrap()).unwrap();
        assert_eq!(folder.id, None);
    }
}
