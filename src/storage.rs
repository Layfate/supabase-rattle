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
use crate::json::{FromJson, Json};
use crate::url::{encode_component, encode_path};

#[derive(Debug, Clone, PartialEq)]
pub struct Bucket {
    pub id: String,
    pub name: String,
    pub public: bool,
    pub raw: Json,
}

impl FromJson for Bucket {
    fn from_json(json: &Json) -> Result<Bucket> {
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

impl FromJson for FileObject {
    fn from_json(json: &Json) -> Result<FileObject> {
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

#[derive(Debug, Clone)]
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
        self.client.execute(request)?.error_for_status()?.json()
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

/// How [`BucketApi::list_with`] pages, filters and sorts.
#[derive(Debug, Clone, PartialEq)]
pub struct ListOptions {
    pub limit: u64,
    pub offset: u64,
    /// Only names that contain this text.
    pub search: Option<String>,
    /// `"name"`, `"created_at"`, `"updated_at"` or `"last_accessed_at"`.
    pub sort_column: String,
    pub ascending: bool,
}

impl Default for ListOptions {
    fn default() -> ListOptions {
        ListOptions {
            limit: 100,
            offset: 0,
            search: None,
            sort_column: "name".to_string(),
            ascending: true,
        }
    }
}

impl ListOptions {
    pub fn limit(mut self, limit: u64) -> ListOptions {
        self.limit = limit;
        self
    }

    pub fn offset(mut self, offset: u64) -> ListOptions {
        self.offset = offset;
        self
    }

    pub fn search(mut self, text: &str) -> ListOptions {
        self.search = Some(text.to_string());
        self
    }

    pub fn sort_by(mut self, column: &str, ascending: bool) -> ListOptions {
        self.sort_column = column.to_string();
        self.ascending = ascending;
        self
    }
}

/// One answer of [`BucketApi::create_signed_urls`].
#[derive(Debug, Clone, PartialEq)]
pub struct SignedUrl {
    pub path: String,
    /// The full URL, or `None` if this path failed.
    pub url: Option<String>,
    pub error: Option<String>,
}

/// A place that a client without a key may upload one file to, from
/// [`BucketApi::create_signed_upload_url`].
#[derive(Debug, Clone, PartialEq)]
pub struct SignedUpload {
    /// The full URL to `PUT` the file to.
    pub url: String,
    pub token: String,
    pub path: String,
}

#[derive(Debug, Clone)]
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
        let json = self.client.execute(request)?.error_for_status()?.json()?;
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
        let response = self.client.execute(request)?.error_for_status()?;
        Ok(response.body)
    }

    fn prefixed(&self, kind: &str, path: &str) -> String {
        format!(
            "/storage/v1/object/{}/{}/{}",
            kind,
            encode_component(self.bucket.as_str()),
            encode_path(path.trim_start_matches('/'))
        )
    }

    /// Streams the file into `sink` as it arrives, so a large file needn't
    /// fit in memory.
    pub fn download_to(&self, path: &str, sink: &mut dyn std::io::Write) -> Result<()> {
        let request = self
            .client
            .request(Method::Get, self.object_path(path).as_str())
            .header("Accept", "*/*");
        self.client.execute_to(request, sink)?.error_for_status()?;
        Ok(())
    }

    /// The files and folders directly inside `prefix` (`""` for the root),
    /// sorted by name.
    pub fn list(&self, prefix: &str, limit: u64, offset: u64) -> Result<Vec<FileObject>> {
        let options = ListOptions::default().limit(limit).offset(offset);
        self.list_with(prefix, &options)
    }

    /// Like [`BucketApi::list`], with a search term and another order.
    pub fn list_with(&self, prefix: &str, options: &ListOptions) -> Result<Vec<FileObject>> {
        let path = format!(
            "/storage/v1/object/list/{}",
            encode_component(self.bucket.as_str())
        );
        let order = if options.ascending { "asc" } else { "desc" };
        let mut body = Json::object()
            .set("prefix", prefix)
            .set("limit", options.limit)
            .set("offset", options.offset)
            .set(
                "sortBy",
                Json::object()
                    .set("column", options.sort_column.as_str())
                    .set("order", order),
            );
        if let Some(search) = &options.search {
            body = body.set("search", search.as_str());
        }
        let request = self.client.request(Method::Post, path.as_str()).json(&body);
        let json = self.client.execute(request)?.error_for_status()?.json()?;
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
        let json = self.client.execute(request)?.error_for_status()?.json()?;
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
        self.client.execute(request)?.error_for_status()?;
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
        let json = self.client.execute(request)?.error_for_status()?.json()?;
        match json.str_field("signedURL") {
            Some(signed) => Ok(format!("{}/storage/v1{}", self.client.url(), signed)),
            None => Err(Error::Json("the answer has no \"signedURL\"".to_string())),
        }
    }

    /// Copies a file within the bucket, and returns the new key.
    pub fn copy_file(&self, from: &str, to: &str) -> Result<String> {
        let body = Json::object()
            .set("bucketId", self.bucket.as_str())
            .set("sourceKey", from)
            .set("destinationKey", to);
        let request = self
            .client
            .request(Method::Post, "/storage/v1/object/copy")
            .json(&body);
        let json = self.client.execute(request)?.error_for_status()?.json()?;
        Ok(json
            .str_field("Key")
            .unwrap_or_else(|| format!("{}/{}", self.bucket, to)))
    }

    /// A file's details, such as its size, content type and timestamps.
    pub fn file_info(&self, path: &str) -> Result<Json> {
        let request = self
            .client
            .request(Method::Get, self.prefixed("info", path).as_str());
        self.client.execute(request)?.error_for_status()?.json()
    }

    /// Whether a file is there.
    pub fn exists(&self, path: &str) -> Result<bool> {
        let request = self
            .client
            .request(Method::Head, self.object_path(path).as_str());
        let response = self.client.execute(request)?;
        if response.is_success() {
            Ok(true)
        } else if response.status == 400 || response.status == 404 {
            Ok(false)
        } else {
            response.error_for_status()?;
            Ok(false)
        }
    }

    /// Signed download URLs for several files at once.
    pub fn create_signed_urls(&self, paths: &[&str], expires_in: u64) -> Result<Vec<SignedUrl>> {
        let target = format!(
            "/storage/v1/object/sign/{}",
            encode_component(self.bucket.as_str())
        );
        let mut list = Json::array();
        for item in paths.iter() {
            list = list.push(*item);
        }
        let body = Json::object()
            .set("expiresIn", expires_in)
            .set("paths", list);
        let request = self
            .client
            .request(Method::Post, target.as_str())
            .json(&body);
        let json = self.client.execute(request)?.error_for_status()?.json()?;
        let mut out = Vec::new();
        for item in json_array(&json)?.iter() {
            out.push(SignedUrl {
                path: item.str_field("path").unwrap_or_default(),
                url: item
                    .str_field("signedURL")
                    .map(|signed| format!("{}/storage/v1{}", self.client.url(), signed)),
                error: item.str_field("error"),
            });
        }
        Ok(out)
    }

    /// A URL that someone without a key may upload this one file to, for two
    /// hours, with [`BucketApi::upload_to_signed_url`].
    pub fn create_signed_upload_url(&self, path: &str) -> Result<SignedUpload> {
        let request = self
            .client
            .request(Method::Post, self.prefixed("upload/sign", path).as_str());
        let json = self.client.execute(request)?.error_for_status()?.json()?;
        let relative = match json.str_field("url") {
            Some(url) => url,
            None => return Err(Error::Json("the answer has no \"url\"".to_string())),
        };
        let token = match json.str_field("token") {
            Some(token) => token,
            None => match relative.find("token=") {
                Some(at) => relative[at + 6..]
                    .split('&')
                    .next()
                    .unwrap_or("")
                    .to_string(),
                None => return Err(Error::Json("the answer has no token".to_string())),
            },
        };
        Ok(SignedUpload {
            url: format!("{}/storage/v1{}", self.client.url(), relative),
            token,
            path: path.trim_start_matches('/').to_string(),
        })
    }

    /// Uploads to a URL from [`BucketApi::create_signed_upload_url`].
    pub fn upload_to_signed_url(
        &self,
        path: &str,
        token: &str,
        bytes: &[u8],
        options: &FileOptions,
    ) -> Result<String> {
        let target = format!(
            "{}?token={}",
            self.prefixed("upload/sign", path),
            encode_component(token)
        );
        let mut request = self
            .client
            .request(Method::Put, target.as_str())
            .bytes(bytes.to_vec(), options.content_type.as_str());
        request.set_header("x-upsert", if options.upsert { "true" } else { "false" });
        let json = self.client.execute(request)?.error_for_status()?.json()?;
        Ok(json
            .str_field("Key")
            .unwrap_or_else(|| format!("{}/{}", self.bucket, path)))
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
