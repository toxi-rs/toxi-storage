//! The S3 backend. Requires the `s3` feature, which is not in `default`.
//!
//! ```toml
//! toxi-storage = { version = "4", features = ["s3"] }
//! ```
//!
//! Credentials come from the AWS SDK's default chain: environment
//! variables, a profile, or the instance role. Nothing here takes a key
//! directly. [`S3Config::with_endpoint`] points the client at anything
//! else that speaks the S3 API, such as MinIO or Cloudflare R2.
//!
//! # Three differences from local disk
//!
//! - [`list`](S3Storage::list) follows the continuation token until the
//!   listing is complete, so it returns the whole prefix and costs one
//!   request per page the service pages it into, 1000 keys at a time on
//!   AWS. The whole listing is held in memory.
//! - `list` takes a true key prefix, not a directory, so `list("avatars")`
//!   matches `avatars/1.png` and `avatars-old.png` alike.
//! - [`metadata`](S3Storage::metadata) reports the same instant for
//!   `created_at` and `modified_at`. S3 keeps one timestamp, and a write
//!   replaces the whole object, so the object now there was created when
//!   it was last modified.
//!
//! # Big files and browsers
//!
//! [`put_stream`](S3Storage::put_stream) sends a stream as one request
//! when it fits in one part and as a multipart upload when it does not,
//! so only one part is in memory at a time. Parts are 8 MiB unless you
//! change it with [`S3Storage::with_part_size`]. An upload that fails
//! halfway is aborted, so no parts are left behind.
//!
//! [`presigned_get`](S3Storage::presigned_get) and
//! [`presigned_put`](S3Storage::presigned_put) give a URL a browser can
//! use directly for a limited time, so the file never passes through
//! your server.
//!
//! ```rust,no_run
//! use std::time::Duration;
//! use toxi_storage::s3::{S3Config, S3Storage};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let storage = S3Storage::new(S3Config::new("uploads", "us-east-1")).await?;
//!
//! // hand this to the browser, which PUTs the file to it
//! let upload_url = storage.presigned_put("avatars/42.png", Duration::from_secs(600)).await?;
//! // and this one lets it download for an hour
//! let download_url = storage.presigned_get("avatars/42.png", Duration::from_secs(3600)).await?;
//! # let _ = (upload_url, download_url);
//! # Ok(())
//! # }
//! ```

mod multipart;
mod tree;

use crate::{validate_storage_path, ByteReader, Storage, StoredFile, FileMetadata, Result, StorageError};
use async_trait::async_trait;
use bytes::Bytes;
use aws_sdk_s3::Client;
use aws_sdk_s3::presigning::PresigningConfig;
use aws_sdk_s3::primitives::ByteStream;
use std::ops::Range;
use std::time::Duration;

/// Default size of one part of a multipart upload.
const DEFAULT_PART_SIZE: usize = 8 * 1024 * 1024;

/// Bucket, region, and where to reach them.
///
/// ```rust
/// use toxi_storage::s3::S3Config;
///
/// # fn main() {
/// let aws = S3Config::new("my-bucket", "us-east-1")
///     .with_public_url("https://cdn.example.com");
///
/// let minio = S3Config::new("uploads", "us-east-1")
///     .with_endpoint("http://localhost:9000");
/// # let _ = (aws, minio);
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct S3Config {
    /// S3 bucket name
    pub bucket: String,
    /// AWS region
    pub region: String,
    /// Optional endpoint URL for S3-compatible services
    pub endpoint: Option<String>,
    /// Base URL for public access
    pub public_url: Option<String>,
}

impl S3Config {
    /// Create a new S3 config with the given bucket and region
    pub fn new(bucket: impl Into<String>, region: impl Into<String>) -> Self {
        Self {
            bucket: bucket.into(),
            region: region.into(),
            endpoint: None,
            public_url: None,
        }
    }

    /// Set a custom endpoint (for S3-compatible services like MinIO)
    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = Some(endpoint.into());
        self
    }

    /// The base a stored object is publicly reachable at.
    ///
    /// Sets [`StoredFile::url`](crate::StoredFile::url) to
    /// `<base>/<bucket>/<path>`. Without it that field stays `None`.
    pub fn with_public_url(mut self, url: impl Into<String>) -> Self {
        self.public_url = Some(url.into());
        self
    }
}

fn presigning(expires_in: Duration) -> Result<PresigningConfig> {
    PresigningConfig::expires_in(expires_in)
        .map_err(|e| StorageError::S3(format!("bad presign expiry: {e}")))
}

/// S3 storage backend
pub struct S3Storage {
    client: Client,
    config: S3Config,
    part_size: usize,
}

impl S3Storage {
    /// Create a new S3 storage with the given configuration
    pub async fn new(config: S3Config) -> Result<Self> {
        let mut aws_config_builder = aws_config::defaults(aws_config::BehaviorVersion::latest())
            .region(aws_config::Region::new(config.region.clone()));

        if let Some(endpoint) = &config.endpoint {
            aws_config_builder = aws_config_builder.endpoint_url(endpoint);
        }

        let aws_config = aws_config_builder.load().await;
        let client = Client::new(&aws_config);

        Ok(Self::from_client(client, config))
    }

    /// Wrap a client built elsewhere.
    ///
    /// [`new`](Self::new) is the usual way in. This one is for a client
    /// that needs something [`S3Config`] does not reach: a retry policy,
    /// a timeout, a credentials provider of your own.
    pub fn from_client(client: Client, config: S3Config) -> Self {
        Self { client, config, part_size: DEFAULT_PART_SIZE }
    }

    /// How much of a stream [`put_stream`](Storage::put_stream) sends per
    /// part, and so how much it holds in memory at once. 8 MiB unless set.
    ///
    /// AWS refuses parts under 5 MiB, except the last, so stay at or
    /// above that there. Zero is treated as one byte.
    pub fn with_part_size(mut self, bytes: usize) -> Self {
        self.part_size = bytes.max(1);
        self
    }

    /// A URL that downloads the object with a plain `GET`, good for
    /// `expires_in`.
    ///
    /// Anyone holding the URL can use it until it expires, so keep the
    /// time short. AWS allows at most seven days. The object does not
    /// have to exist yet, and nothing is sent to the service.
    pub async fn presigned_get(&self, path: &str, expires_in: Duration) -> Result<String> {
        validate_storage_path(path)?;
        let request = self
            .client
            .get_object()
            .bucket(&self.config.bucket)
            .key(path)
            .presigned(presigning(expires_in)?)
            .await
            .map_err(|e| StorageError::S3(format!("presign failed: {e}")))?;
        Ok(request.uri().to_string())
    }

    /// A URL that stores a file at `path` with a plain `PUT` of its bytes,
    /// good for `expires_in`.
    ///
    /// The object gets the `Content-Type` the uploader sends. Size and type
    /// are not checked by S3 here, so check the object after the upload
    /// if that matters.
    pub async fn presigned_put(&self, path: &str, expires_in: Duration) -> Result<String> {
        validate_storage_path(path)?;
        let request = self
            .client
            .put_object()
            .bucket(&self.config.bucket)
            .key(path)
            .presigned(presigning(expires_in)?)
            .await
            .map_err(|e| StorageError::S3(format!("presign failed: {e}")))?;
        Ok(request.uri().to_string())
    }

    /// Generate a public URL for the file
    fn public_url(&self, path: &str) -> Option<String> {
        self.config.public_url.as_ref().map(|base| {
            format!("{}/{}/{}", base, self.config.bucket, path)
        })
    }
}

impl S3Storage {
    async fn get_object(
        &self,
        path: &str,
        range: Option<String>,
    ) -> Result<aws_sdk_s3::operation::get_object::GetObjectOutput> {
        validate_storage_path(path)?;
        self.client
            .get_object()
            .bucket(&self.config.bucket)
            .key(path)
            .set_range(range)
            .send()
            .await
            .map_err(|e| {
                if e.as_service_error().is_some_and(|err| err.is_no_such_key()) {
                    StorageError::NotFound(path.to_string())
                } else if e.raw_response().is_some_and(|r| r.status().as_u16() == 416) {
                    // asked for a range starting past the end
                    StorageError::Other("range not satisfiable".to_string())
                } else {
                    StorageError::S3(format!("get failed: {e}"))
                }
            })
    }
}

#[async_trait]
impl Storage for S3Storage {
    async fn put_stream(&self, path: &str, reader: ByteReader) -> Result<StoredFile> {
        multipart::put_stream(self, path, reader).await
    }

    async fn get_stream(&self, path: &str) -> Result<ByteReader> {
        let response = self.get_object(path, None).await?;
        Ok(Box::pin(response.body.into_async_read()))
    }

    async fn get_range(&self, path: &str, range: Range<u64>) -> Result<Bytes> {
        if range.end <= range.start {
            // nothing to fetch, but a missing file is still NotFound
            self.metadata(path).await?;
            return Ok(Bytes::new());
        }
        let header = format!("bytes={}-{}", range.start, range.end - 1);
        match self.get_object(path, Some(header)).await {
            Ok(response) => Ok(response
                .body
                .collect()
                .await
                .map_err(|e| StorageError::S3(format!("failed to read response: {e}")))?
                .into_bytes()),
            Err(StorageError::Other(_)) => Ok(Bytes::new()),
            Err(e) => Err(e),
        }
    }

    async fn put(&self, path: &str, data: Bytes) -> Result<StoredFile> {
        validate_storage_path(path)?;
        let size = data.len() as u64;
        
        // Guess content type from path
        let content_type = mime_guess::from_path(path)
            .first_or_octet_stream()
            .to_string();

        self.client
            .put_object()
            .bucket(&self.config.bucket)
            .key(path)
            .body(ByteStream::from(data))
            .content_type(&content_type)
            .send()
            .await
            .map_err(|e| StorageError::S3(format!("put failed: {e}")))?;

        Ok(StoredFile {
            path: path.to_string(),
            size,
            mime_type: content_type,
            url: self.public_url(path),
        })
    }

    async fn get(&self, path: &str) -> Result<Bytes> {
        let response = self.get_object(path, None).await?;
        let data = response
            .body
            .collect()
            .await
            .map_err(|e| StorageError::S3(format!("failed to read response: {e}")))?
            .into_bytes();

        Ok(data)
    }

    async fn delete(&self, path: &str) -> Result<()> {
        validate_storage_path(path)?;
        self.client
            .delete_object()
            .bucket(&self.config.bucket)
            .key(path)
            .send()
            .await
            .map_err(|e| StorageError::S3(format!("delete failed: {e}")))?;

        Ok(())
    }

    async fn exists(&self, path: &str) -> Result<bool> {
        validate_storage_path(path)?;
        let result = self.client
            .head_object()
            .bucket(&self.config.bucket)
            .key(path)
            .send()
            .await;

        match result {
            Ok(_) => Ok(true),
            Err(e) if e.as_service_error().is_some_and(|err| err.is_not_found()) => Ok(false),
            Err(e) => Err(StorageError::S3(format!("exists check failed: {e}"))),
        }
    }

    async fn metadata(&self, path: &str) -> Result<FileMetadata> {
        validate_storage_path(path)?;
        let response = self.client
            .head_object()
            .bucket(&self.config.bucket)
            .key(path)
            .send()
            .await
            .map_err(|e| {
                if e.as_service_error().is_some_and(|err| err.is_not_found()) {
                    StorageError::NotFound(path.to_string())
                } else {
                    StorageError::S3(format!("metadata failed: {e}"))
                }
            })?;

        let mime_type = response
            .content_type()
            .map(|s| s.to_string())
            .unwrap_or_else(|| "application/octet-stream".to_string());

        // One timestamp, two fields: writing an object replaces it, so
        // the object now there came into being when it was last written.
        let modified_at = response.last_modified().map(|t| t.secs() as u64);

        Ok(FileMetadata {
            size: response.content_length().unwrap_or(0) as u64,
            mime_type,
            created_at: modified_at,
            modified_at,
        })
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>> {
        if !prefix.is_empty() {
            validate_storage_path(prefix)?;
        }
        self.list_keys(prefix).await
    }

    /// A server-side `CopyObject`. One request copies up to 5 GB.
    async fn copy(&self, from: &str, to: &str) -> Result<StoredFile> {
        tree::copy(self, from, to).await
    }

    /// Every key under `prefix/`, all pages.
    async fn list_recursive(&self, prefix: &str) -> Result<Vec<String>> {
        tree::list_recursive(self, prefix).await
    }
}

impl S3Storage {
    /// Every key that starts with `prefix`, following continuation tokens.
    async fn list_keys(&self, prefix: &str) -> Result<Vec<String>> {
        let mut files = Vec::new();
        let mut token = None;

        loop {
            let response = self.client
                .list_objects_v2()
                .bucket(&self.config.bucket)
                .prefix(prefix)
                .set_continuation_token(token)
                .send()
                .await
                .map_err(|e| StorageError::S3(format!("list failed: {e}")))?;

            files.extend(
                response
                    .contents()
                    .iter()
                    .filter_map(|obj| obj.key().map(|k| k.to_string())),
            );

            // is_truncated is advisory. The token is what says there is
            // another page.
            token = response.next_continuation_token().map(|t| t.to_string());
            if token.is_none() {
                return Ok(files);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_s3_config() {
        let config = S3Config::new("my-bucket", "us-east-1")
            .with_endpoint("http://localhost:9000")
            .with_public_url("https://cdn.example.com");

        assert_eq!(config.bucket, "my-bucket");
        assert_eq!(config.region, "us-east-1");
        assert_eq!(config.endpoint, Some("http://localhost:9000".to_string()));
        assert_eq!(config.public_url, Some("https://cdn.example.com".to_string()));
    }
}
