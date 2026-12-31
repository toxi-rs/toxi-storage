//! copy, rename and list_recursive on S3. Copy happens on the service, so
//! the bytes never pass through the app.

use super::S3Storage;
use crate::{validate_storage_path, Result, Storage, StorageError, StoredFile};

/// Percent-encode a key for `x-amz-copy-source`, keeping `/`.
fn encode_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for byte in key.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

pub(super) async fn copy(s3: &S3Storage, from: &str, to: &str) -> Result<StoredFile> {
    validate_storage_path(from)?;
    validate_storage_path(to)?;
    // a missing source is NotFound, and the size goes in the result
    let source = s3.metadata(from).await?;
    s3.client
        .copy_object()
        .bucket(&s3.config.bucket)
        .key(to)
        .copy_source(format!("{}/{}", encode_key(&s3.config.bucket), encode_key(from)))
        .send()
        .await
        .map_err(|e| StorageError::S3(format!("copy failed: {e}")))?;
    Ok(StoredFile {
        path: to.to_string(),
        size: source.size,
        mime_type: source.mime_type,
        url: s3.public_url(to),
    })
}

pub(super) async fn list_recursive(s3: &S3Storage, prefix: &str) -> Result<Vec<String>> {
    let dir = match prefix.trim_end_matches('/') {
        "" => String::new(),
        p => {
            validate_storage_path(p)?;
            format!("{p}/")
        }
    };
    let mut keys = s3.list_keys(&dir).await?;
    keys.retain(|k| !k.ends_with('/'));
    keys.sort();
    Ok(keys)
}
