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
use crate::json::{FromJson, Json, ToJson};
use crate::url::{encode_component, encode_path, query_string};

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
    /// Your own data about the file, kept in its `user_metadata`.
    pub metadata: Option<Json>,
}

impl FileOptions {
    pub fn new(content_type: &str) -> FileOptions {
        FileOptions {
            content_type: content_type.to_string(),
            upsert: false,
            cache_control: None,
            metadata: None,
        }
    }

    pub fn metadata(mut self, metadata: Json) -> FileOptions {
        self.metadata = Some(metadata);
        self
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

/// A bucket's settings, for [`Storage::create_bucket_with`] and
/// [`Storage::update_bucket_with`]. Storage enforces the limits on every
/// upload, whoever makes it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BucketOptions {
    /// Anyone can read the files, without a key.
    pub public: bool,
    /// The largest file, in bytes. `None` leaves only the project's limit.
    pub file_size_limit: Option<u64>,
    /// The content types that files may have, as `"image/png"` or `"image/*"`.
    /// Empty allows any.
    pub allowed_mime_types: Vec<String>,
}

impl BucketOptions {
    pub fn new() -> BucketOptions {
        BucketOptions::default()
    }

    pub fn public(mut self, public: bool) -> BucketOptions {
        self.public = public;
        self
    }

    pub fn file_size_limit(mut self, bytes: u64) -> BucketOptions {
        self.file_size_limit = Some(bytes);
        self
    }

    pub fn allow_mime_type(mut self, content_type: &str) -> BucketOptions {
        self.allowed_mime_types.push(content_type.to_string());
        self
    }

    fn to_json(&self, id: &str) -> Json {
        let types = if self.allowed_mime_types.is_empty() {
            Json::Null
        } else {
            self.allowed_mime_types.to_json()
        };
        Json::object()
            .set("id", id)
            .set("name", id)
            .set("public", self.public)
            .set("file_size_limit", self.file_size_limit)
            .set("allowed_mime_types", types)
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

    /// Creates a bucket with limits on its files.
    pub fn create_bucket_with(&self, id: &str, options: &BucketOptions) -> Result<()> {
        let body = options.to_json(id);
        self.call(Method::Post, "/storage/v1/bucket", Some(&body))?;
        Ok(())
    }

    /// Replaces all of a bucket's settings.
    pub fn update_bucket_with(&self, id: &str, options: &BucketOptions) -> Result<()> {
        let path = format!("/storage/v1/bucket/{}", encode_component(id));
        self.call(Method::Put, path.as_str(), Some(&options.to_json(id)))?;
        Ok(())
    }

    /// Makes a bucket public or private, and keeps its other settings.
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

/// How to resize or re-encode an image on the way out. Needs image
/// transformations, which hosted Supabase offers on paid plans.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TransformOptions {
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// `"cover"` (the default), `"contain"` or `"fill"`.
    pub resize: Option<String>,
    /// 20 to 100.
    pub quality: Option<u32>,
    /// `"origin"` keeps the file's format; by default Storage may pick WebP.
    pub format: Option<String>,
}

impl TransformOptions {
    pub fn new() -> TransformOptions {
        TransformOptions::default()
    }

    pub fn width(mut self, width: u32) -> TransformOptions {
        self.width = Some(width);
        self
    }

    pub fn height(mut self, height: u32) -> TransformOptions {
        self.height = Some(height);
        self
    }

    pub fn resize(mut self, mode: &str) -> TransformOptions {
        self.resize = Some(mode.to_string());
        self
    }

    pub fn quality(mut self, quality: u32) -> TransformOptions {
        self.quality = Some(quality);
        self
    }

    pub fn format(mut self, format: &str) -> TransformOptions {
        self.format = Some(format.to_string());
        self
    }

    fn pairs(&self) -> Vec<(String, String)> {
        let mut pairs = Vec::new();
        if let Some(width) = self.width {
            pairs.push(("width".to_string(), width.to_string()));
        }
        if let Some(height) = self.height {
            pairs.push(("height".to_string(), height.to_string()));
        }
        if let Some(resize) = &self.resize {
            pairs.push(("resize".to_string(), resize.clone()));
        }
        if let Some(quality) = self.quality {
            pairs.push(("quality".to_string(), quality.to_string()));
        }
        if let Some(format) = &self.format {
            pairs.push(("format".to_string(), format.clone()));
        }
        pairs
    }

    fn to_json(&self) -> Json {
        let mut json = Json::object();
        for pair in self.pairs().into_iter() {
            json = match pair.0.as_str() {
                "width" | "height" | "quality" => {
                    json.set(pair.0.as_str(), Json::Number(pair.1.clone()))
                }
                _ => json.set(pair.0.as_str(), pair.1.as_str()),
            };
        }
        json
    }
}

/// The chunk size of resumable uploads. Supabase requires exactly 6 MiB
/// for every chunk but the last.
pub const RESUMABLE_CHUNK_BYTES: usize = 6 * 1024 * 1024;

/// A resumable (TUS) upload in progress. Keep `url` to resume it later,
/// even from another process, within 24 hours.
#[derive(Debug, Clone, PartialEq)]
pub struct ResumableUpload {
    /// The upload's path on the project, as `/storage/v1/upload/resumable/...`.
    pub url: String,
    /// Bytes the server has.
    pub offset: u64,
    pub total: u64,
    /// The file's key, as `"bucket/path"`.
    pub key: String,
}

impl ResumableUpload {
    pub fn is_complete(&self) -> bool {
        self.offset >= self.total
    }
}

/// Reads until `buffer` is full or the reader ends.
fn fill(reader: &mut dyn std::io::Read, buffer: &mut [u8]) -> Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(Error::from(error)),
        }
    }
    Ok(filled)
}

/// Removes the bytes that the server took when its offset went from `before`
/// to `after`. Any other offset than one inside `pending` means that the
/// reader is at the wrong place, and going on would corrupt the file.
fn drop_accepted(pending: &mut Vec<u8>, before: u64, after: u64) -> Result<()> {
    let most = before.saturating_add(pending.len() as u64);
    if after < before || after > most {
        return Err(Error::Protocol(format!(
            "the server is at byte {} of the upload, not between {} and {}",
            after, before, most
        )));
    }
    pending.drain(..(after - before) as usize);
    Ok(())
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
        if let Some(metadata) = &options.metadata {
            let encoded = crate::base64::encode(metadata.to_json_string().as_bytes());
            request.set_header("x-metadata", encoded.as_str());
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
        self.transfer("move", from, None, to)?;
        Ok(())
    }

    /// Moves a file to another bucket.
    pub fn move_to_bucket(&self, from: &str, bucket: &str, to: &str) -> Result<()> {
        self.transfer("move", from, Some(bucket), to)?;
        Ok(())
    }

    fn transfer(&self, action: &str, from: &str, bucket: Option<&str>, to: &str) -> Result<Json> {
        let mut body = Json::object()
            .set("bucketId", self.bucket.as_str())
            .set("sourceKey", from)
            .set("destinationKey", to);
        if let Some(bucket) = bucket {
            body = body.set("destinationBucket", bucket);
        }
        let path = format!("/storage/v1/object/{}", action);
        let request = self.client.request(Method::Post, path.as_str()).json(&body);
        self.client.execute(request)?.error_for_status()?.json()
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
        let json = self.transfer("copy", from, None, to)?;
        Ok(json
            .str_field("Key")
            .unwrap_or_else(|| format!("{}/{}", self.bucket, to)))
    }

    /// Copies a file to another bucket, and returns the new key.
    pub fn copy_to_bucket(&self, from: &str, bucket: &str, to: &str) -> Result<String> {
        let json = self.transfer("copy", from, Some(bucket), to)?;
        Ok(json
            .str_field("Key")
            .unwrap_or_else(|| format!("{}/{}", bucket, to)))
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
        self.create_signed_upload_url_with(path, false)
    }

    /// Like [`BucketApi::create_signed_upload_url`]. With `upsert` the upload
    /// may replace a file that is already there.
    pub fn create_signed_upload_url_with(&self, path: &str, upsert: bool) -> Result<SignedUpload> {
        let mut request = self
            .client
            .request(Method::Post, self.prefixed("upload/sign", path).as_str());
        if upsert {
            request.set_header("x-upsert", "true");
        }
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

    /// The URL of an image in a public bucket, transformed. No request.
    pub fn public_url_with(&self, path: &str, transform: &TransformOptions) -> String {
        let base = format!(
            "{}/storage/v1/render/image/public/{}/{}",
            self.client.url(),
            encode_component(self.bucket.as_str()),
            encode_path(path.trim_start_matches('/'))
        );
        let pairs = transform.pairs();
        if pairs.is_empty() {
            base
        } else {
            format!("{}?{}", base, query_string(&pairs))
        }
    }

    /// Downloads an image, transformed.
    pub fn download_with(&self, path: &str, transform: &TransformOptions) -> Result<Vec<u8>> {
        let mut target = format!(
            "/storage/v1/render/image/authenticated/{}/{}",
            encode_component(self.bucket.as_str()),
            encode_path(path.trim_start_matches('/'))
        );
        let pairs = transform.pairs();
        if !pairs.is_empty() {
            target = format!("{}?{}", target, query_string(&pairs));
        }
        let request = self
            .client
            .request(Method::Get, target.as_str())
            .header("Accept", "*/*");
        Ok(self.client.execute(request)?.error_for_status()?.body)
    }

    /// Like [`BucketApi::create_signed_url`], with an image transform, and
    /// `download` to make browsers save the file (as that name, if given).
    pub fn create_signed_url_with(
        &self,
        path: &str,
        expires_in: u64,
        transform: Option<&TransformOptions>,
        download: Option<&str>,
    ) -> Result<String> {
        let target = format!(
            "/storage/v1/object/sign/{}/{}",
            encode_component(self.bucket.as_str()),
            encode_path(path.trim_start_matches('/'))
        );
        let mut body = Json::object().set("expiresIn", expires_in);
        if let Some(transform) = transform {
            body = body.set("transform", transform.to_json());
        }
        let request = self
            .client
            .request(Method::Post, target.as_str())
            .json(&body);
        let json = self.client.execute(request)?.error_for_status()?.json()?;
        let signed = match json.str_field("signedURL") {
            Some(signed) => format!("{}/storage/v1{}", self.client.url(), signed),
            None => return Err(Error::Json("the answer has no \"signedURL\"".to_string())),
        };
        Ok(match download {
            Some(name) => format!("{}&download={}", signed, encode_component(name)),
            None => signed,
        })
    }

    fn tus_request(&self, method: Method, path: &str) -> crate::http::Request {
        self.client
            .request(method, path)
            .header("Tus-Resumable", "1.0.0")
    }

    /// Starts a resumable upload of `total` bytes. Send the bytes with
    /// [`BucketApi::upload_chunks`].
    pub fn start_resumable(
        &self,
        path: &str,
        total: u64,
        options: &FileOptions,
    ) -> Result<ResumableUpload> {
        let object = path.trim_start_matches('/');
        let mut metadata = vec![
            format!(
                "bucketName {}",
                crate::base64::encode(self.bucket.as_bytes())
            ),
            format!("objectName {}", crate::base64::encode(object.as_bytes())),
            format!(
                "contentType {}",
                crate::base64::encode(options.content_type.as_bytes())
            ),
        ];
        if let Some(seconds) = &options.cache_control {
            metadata.push(format!(
                "cacheControl {}",
                crate::base64::encode(seconds.as_bytes())
            ));
        }
        if let Some(extra) = &options.metadata {
            metadata.push(format!(
                "metadata {}",
                crate::base64::encode(extra.to_json_string().as_bytes())
            ));
        }
        let mut request = self.tus_request(Method::Post, "/storage/v1/upload/resumable");
        request.set_header("Upload-Length", total.to_string().as_str());
        request.set_header("Upload-Metadata", metadata.join(",").as_str());
        request.set_header("x-upsert", if options.upsert { "true" } else { "false" });
        let response = self.client.execute(request)?.error_for_status()?;
        let location = match response.header("Location") {
            Some(location) => location.to_string(),
            None => {
                return Err(Error::Protocol(
                    "the resumable upload has no Location".to_string(),
                ));
            }
        };
        Ok(ResumableUpload {
            url: self.rebase(location.as_str())?,
            offset: 0,
            total,
            key: format!("{}/{}", self.bucket, object),
        })
    }

    /// The path of an upload URL on this client's project. The server may
    /// name itself by an internal host, so only the path is kept.
    fn rebase(&self, location: &str) -> Result<String> {
        let target = if location.starts_with("http://") || location.starts_with("https://") {
            crate::url::Url::parse(location)?.target
        } else {
            location.to_string()
        };
        if target.starts_with("/storage/v1/") {
            Ok(target)
        } else if target.starts_with("/upload/resumable") {
            Ok(format!("/storage/v1{}", target))
        } else {
            Err(Error::Protocol(format!(
                "unexpected resumable upload location {}",
                location
            )))
        }
    }

    /// Asks the server how many bytes of an upload it has, as after a crash.
    pub fn resumable_offset(&self, upload: &mut ResumableUpload) -> Result<u64> {
        let request = self.tus_request(Method::Head, upload.url.as_str());
        let response = self.client.execute(request)?.error_for_status()?;
        let offset = match response
            .header("Upload-Offset")
            .map(|value| value.trim().parse::<u64>())
        {
            Some(Ok(offset)) => offset,
            _ => {
                return Err(Error::Protocol(
                    "no Upload-Offset in the answer".to_string(),
                ));
            }
        };
        upload.offset = offset;
        Ok(offset)
    }

    /// Sends the rest of an upload from `reader`, which must be positioned
    /// at `upload.offset`, in 6 MiB chunks, so the file never has to fit in
    /// memory. A failed chunk is retried from the server's offset, up to
    /// three times. `progress` hears `(sent, total)` after each chunk.
    pub fn upload_chunks(
        &self,
        upload: &mut ResumableUpload,
        reader: &mut dyn std::io::Read,
        mut progress: Option<&mut dyn FnMut(u64, u64)>,
    ) -> Result<()> {
        // Bytes from `upload.offset` on that the server hasn't accepted yet.
        let mut pending: Vec<u8> = Vec::new();
        let mut failures: u32 = 0;
        while upload.offset < upload.total {
            // Fill the chunk up, even after the server took only part of one:
            // it wants every chunk but the last to be whole.
            let left = upload.total - upload.offset;
            let want = if left < RESUMABLE_CHUNK_BYTES as u64 {
                left as usize
            } else {
                RESUMABLE_CHUNK_BYTES
            };
            let have = pending.len();
            if have < want {
                pending.resize(want, 0);
                let count = fill(reader, &mut pending[have..])?;
                if have + count < want {
                    return Err(Error::InvalidInput(format!(
                        "the reader ended at {} of {} bytes",
                        upload.offset.saturating_add((have + count) as u64),
                        upload.total
                    )));
                }
            }
            let mut request = self
                .tus_request(Method::Patch, upload.url.as_str())
                .bytes(pending.clone(), "application/offset+octet-stream");
            request.set_header("Upload-Offset", upload.offset.to_string().as_str());
            let sent = self
                .client
                .execute(request)
                .and_then(|response| response.error_for_status());
            let before = upload.offset;
            match sent {
                Ok(response) => {
                    let next = match response
                        .header("Upload-Offset")
                        .map(|value| value.trim().parse::<u64>())
                    {
                        Some(Ok(next)) => next,
                        _ => before.saturating_add(pending.len() as u64),
                    };
                    if next == before {
                        return Err(Error::Protocol(
                            "the server accepted none of an upload's chunk".to_string(),
                        ));
                    }
                    drop_accepted(&mut pending, before, next)?;
                    upload.offset = next;
                    failures = 0;
                    if let Some(callback) = progress.as_mut() {
                        callback(upload.offset, upload.total);
                    }
                }
                Err(error) => {
                    // 409 means that the server is at another offset than ours.
                    if failures >= 3 || !(error.is_retryable() || error.status() == Some(409)) {
                        return Err(error);
                    }
                    std::thread::sleep(self.client.options().retry.delay(failures));
                    failures += 1;
                    // Learn how much arrived, and send what is missing.
                    let after = self.resumable_offset(upload)?;
                    drop_accepted(&mut pending, before, after)?;
                }
            }
        }
        Ok(())
    }

    /// Uploads `total` bytes from `reader` resumably, and returns the key.
    /// For files over 6 MiB this is the sturdier choice.
    pub fn upload_resumable(
        &self,
        path: &str,
        reader: &mut dyn std::io::Read,
        total: u64,
        options: &FileOptions,
    ) -> Result<String> {
        let mut upload = self.start_resumable(path, total, options)?;
        self.upload_chunks(&mut upload, reader, None)?;
        Ok(upload.key)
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
