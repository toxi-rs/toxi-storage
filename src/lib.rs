//! # Toxi Storage
//!
//! One [`Storage`] trait over local disk and S3-compatible object stores:
//! put, get, delete, exists, metadata, list. Swap the backend without
//! touching the code that uploads.
//!
//! The [README] is the tutorial. This page is the map.
//!
//! [README]: https://github.com/toxi-rs/toxi-storage/blob/main/README.md
//!
//! ## S3 is opt in
//!
//! The `s3` feature is not in `default`, so the AWS SDK is not built
//! unless you ask for it:
//!
//! ```toml
//! toxi-storage = { version = "4", features = ["s3"] }
//! ```
//!
//! Without it, [`s3`](self) and `S3Storage` do not exist, so a missing
//! feature is a name resolution error where you use it rather than
//! something that fails at runtime.
//!
//! ## Backends
//!
//! | Backend | Module | Feature |
//! |---------|--------|---------|
//! | [`LocalStorage`] | [`local`] | always |
//! | `S3Storage` | `s3` | `s3` |
//!
//! ```rust
//! use bytes::Bytes;
//! use toxi_storage::{LocalStorage, Storage};
//!
//! # #[tokio::main]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let dir = std::env::temp_dir().join(format!("toxi-doc-{}", uuid::Uuid::new_v4()));
//! let storage = LocalStorage::new(&dir)?;
//!
//! let stored = storage.put("avatars/1.png", Bytes::from_static(b"x")).await?;
//! assert_eq!(stored.mime_type, "image/png");
//!
//! let data = storage.get("avatars/1.png").await?;
//! assert_eq!(&data[..], b"x");
//! # std::fs::remove_dir_all(&dir).ok();
//! # Ok(())
//! # }
//! ```
//!
//! ## Paths
//!
//! Every path on every method of every backend goes through the same
//! check: no empty string, no null byte, nothing absolute, and no `..`
//! component anywhere in it. Anything else is
//! [`StorageError::InvalidPath`].
//!
//! The check is lexical. It reads the string and never touches the
//! filesystem, so it cannot know that a component is a symlink out of the
//! root. Keep the storage root free of symlinks you did not put there.
//!
//! **Do not use a filename from a request as a storage path.** Generate
//! one with [`validation::generate_filename`] and keep the original as
//! metadata: a caller who picks the name picks the extension, and the
//! extension is what decides the stored MIME type and what passes
//! [`FileValidator`].
//!
//! ## What this crate does not do
//!
//! A whole file is read or written at once, in memory. No streaming, no
//! multipart upload, no presigned URL, no range read, no copy or rename,
//! and no recursive list. It is for avatars, attachments and documents
//! rather than for video.

use async_trait::async_trait;
use bytes::Bytes;
use std::path::{Component, Path};

/// Local filesystem storage backend.
pub mod local;

/// File validation utilities (size, type, name sanitization).
pub mod validation;

#[cfg(feature = "s3")]
/// S3-compatible storage backend
pub mod s3;

/// Re-export of [`LocalStorage`]
pub use local::LocalStorage;
/// Re-export of [`FileValidator`] and [`ValidationRules`]
pub use validation::{FileValidator, ValidationRules};

#[cfg(feature = "s3")]
/// Re-export of [`S3Storage`]
pub use s3::S3Storage;

use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;
use once_cell::sync::Lazy;

/// A process-wide [`StorageManager`], behind [`StorageFacade`].
pub static STORAGE: Lazy<StorageManager> = Lazy::new(StorageManager::new);

/// Free functions over [`STORAGE`]'s default disk.
///
/// No disk is registered until you register one, so a call before
/// `STORAGE.add_disk(..)` is [`StorageError::Other`] rather than a panic
/// or a silent write somewhere unexpected. Register your disks once at
/// startup.
///
/// ```rust
/// use toxi_storage::{StorageFacade, STORAGE};
///
/// # #[tokio::main]
/// # async fn main() {
/// // Nothing registered yet.
/// assert!(StorageFacade::default().await.is_err());
///
/// # let dir = std::env::temp_dir().join(format!("toxi-doc-{}", uuid::Uuid::new_v4()));
/// # let local = toxi_storage::LocalStorage::new(&dir).unwrap();
/// STORAGE.add_disk("local", std::sync::Arc::new(local)).await;
/// assert!(StorageFacade::default().await.is_ok());
/// # std::fs::remove_dir_all(&dir).ok();
/// # }
/// ```
pub struct StorageFacade;

impl StorageFacade {
    /// Get a specific disk by name
    pub async fn disk(name: &str) -> Option<Arc<dyn Storage>> {
        STORAGE.disk(name).await
    }
    
    /// Get the default disk
    pub async fn default() -> Result<Arc<dyn Storage>> {
        STORAGE.default_disk().await.ok_or_else(|| StorageError::Other("Default disk not found".to_string()))
    }

    /// Store a file using the default disk
    pub async fn put(path: &str, data: Bytes) -> Result<StoredFile> {
        Self::default().await?.put(path, data).await
    }
    
    /// Retrieve a file using the default disk
    pub async fn get(path: &str) -> Result<Bytes> {
        Self::default().await?.get(path).await
    }
    
    /// Delete a file using the default disk
    pub async fn delete(path: &str) -> Result<()> {
        Self::default().await?.delete(path).await
    }
    
    /// Check if file exists on default disk
    pub async fn exists(path: &str) -> Result<bool> {
        Self::default().await?.exists(path).await
    }
}

/// Several backends by name, with one default.
///
/// ```rust
/// use std::sync::Arc;
/// use toxi_storage::{LocalStorage, StorageManager};
///
/// # #[tokio::main]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # let dir = std::env::temp_dir().join(format!("toxi-doc-{}", uuid::Uuid::new_v4()));
/// let manager = StorageManager::new();
/// manager.add_disk("local", Arc::new(LocalStorage::new(&dir)?)).await;
/// manager.set_default("local").await;
///
/// assert!(manager.default_disk().await.is_some());
/// assert!(manager.disk("nowhere").await.is_none());
/// # std::fs::remove_dir_all(&dir).ok();
/// # Ok(())
/// # }
/// ```
///
/// The default disk name starts as `"local"`, but no disk is registered
/// until you register one, so [`default_disk`](Self::default_disk) is
/// `None` on a fresh manager.
pub struct StorageManager {
    backends: RwLock<HashMap<String, Arc<dyn Storage>>>,
    default_disk: RwLock<String>,
}

impl Default for StorageManager {
    fn default() -> Self {
        Self::new()
    }
}

impl StorageManager {
    /// Create a new empty storage manager with a default "local" disk
    pub fn new() -> Self {
        Self {
            backends: RwLock::new(HashMap::new()),
            default_disk: RwLock::new("local".to_string()),
        }
    }
    
    /// Register a named storage backend
    pub async fn add_disk(&self, name: &str, backend: Arc<dyn Storage>) {
        self.backends.write().await.insert(name.to_string(), backend);
    }
    
    /// Set the default disk by name
    pub async fn set_default(&self, name: &str) {
        *self.default_disk.write().await = name.to_string();
    }
    
    /// Get a storage backend by name
    pub async fn disk(&self, name: &str) -> Option<Arc<dyn Storage>> {
        self.backends.read().await.get(name).cloned()
    }
    
    /// Get the currently configured default storage backend
    pub async fn default_disk(&self) -> Option<Arc<dyn Storage>> {
        let name = self.default_disk.read().await.clone();
        self.disk(&name).await
    }
}

/// What every storage backend can do.
///
/// Implemented here by [`LocalStorage`] and, behind the `s3` feature, by
/// `S3Storage`. Object safe, so `Arc<dyn Storage>` works and is how
/// [`StorageManager`] holds backends.
///
/// # What an implementation owes a caller
///
/// So that swapping backends changes nothing but the constructor:
///
/// - **Validate the path on every method, before anything else.** Not
///   just `put`: a traversal in a `get` or a `delete` is as bad as one in
///   a write. Reject an empty path, a null byte, anything absolute, and
///   any `..` component.
/// - **Missing is [`StorageError::NotFound`]** from `get`, `delete` and
///   `metadata`, `Ok(false)` from `exists`, and an empty `Vec` from
///   `list`.
/// - **Return paths from `list` that you would accept back.** A caller
///   will feed them straight to `get`.
/// - **Set `mime_type` from the path** unless your storage records the
///   real one, with `mime_guess::from_path(path).first_or_octet_stream()`,
///   so results match the built-in backends.
/// - **Set `url` to `None`** unless the object really is reachable at one.
///
/// The README has a complete worked implementation.
#[async_trait]
pub trait Storage: Send + Sync {
    /// Write a file, replacing whatever was at that path.
    async fn put(&self, path: &str, data: Bytes) -> Result<StoredFile>;

    /// Read a whole file into memory.
    ///
    /// [`StorageError::NotFound`] if it is not there.
    async fn get(&self, path: &str) -> Result<Bytes>;

    /// Remove a file.
    ///
    /// [`StorageError::NotFound`] if it is not there, rather than a
    /// silent success. Check [`exists`](Self::exists) first if you want
    /// delete-if-present.
    async fn delete(&self, path: &str) -> Result<()>;

    /// Whether a file is at that path.
    async fn exists(&self, path: &str) -> Result<bool>;

    /// Size, MIME type and timestamps.
    ///
    /// [`StorageError::NotFound`] if it is not there.
    async fn metadata(&self, path: &str) -> Result<FileMetadata>;

    /// The entries under a prefix, as paths you can pass back to `get`.
    ///
    /// Not recursive on local disk, where it reads one directory. On S3
    /// it is a true key prefix, and the whole prefix comes back however
    /// many pages the service splits it into.
    /// An empty `Vec` rather than an error when there is nothing there.
    async fn list(&self, prefix: &str) -> Result<Vec<String>>;
}

/// What [`Storage::put`] reports about the file it just wrote.
#[derive(Debug, Clone)]
pub struct StoredFile {
    /// The path as it was passed in, relative to the storage root.
    pub path: String,
    /// Size in bytes.
    pub size: u64,
    /// Guessed from the path's extension, never from the bytes.
    pub mime_type: String,
    /// `None` from local storage, and from S3 unless the config has a
    /// `public_url`.
    pub url: Option<String>,
}

/// What [`Storage::metadata`] knows about a file.
#[derive(Debug, Clone)]
pub struct FileMetadata {
    /// Size in bytes.
    pub size: u64,
    /// Guessed from the path's extension on local disk; reported by the
    /// service on S3.
    pub mime_type: String,
    /// Unix seconds, where the platform records it. On S3 it is the same
    /// instant as `modified_at`: one write replaces the whole object, so
    /// the object now there was created when it was last written.
    pub created_at: Option<u64>,
    /// Unix seconds of the last write, where it is available.
    pub modified_at: Option<u64>,
}

/// What can go wrong.
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// No file at that path. From `get`, `delete` and `metadata`.
    #[error("File not found: {0}")]
    NotFound(String),

    /// The filesystem said no.
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    /// The path was empty, absolute, held a null byte, or had a `..`
    /// component. See the crate docs on paths.
    #[error("Invalid path: {0}")]
    InvalidPath(String),

    /// A [`FileValidator`] rule refused the file.
    #[error("Validation error: {0}")]
    Validation(String),

    /// The object store said no.
    ///
    /// A missing object is [`NotFound`](Self::NotFound) instead, off the
    /// SDK's own typed error rather than the wording of a message.
    #[error("S3 error: {0}")]
    S3(String),

    /// Anything else, including a [`StorageFacade`] call with no default
    /// disk registered.
    #[error("Storage error: {0}")]
    Other(String),
}

/// Storage result type alias
pub type Result<T> = std::result::Result<T, StorageError>;

pub(crate) fn validate_storage_path(path: &str) -> Result<()> {
    if path.is_empty() {
        return Err(StorageError::InvalidPath("path cannot be empty".to_string()));
    }
    if path.contains('\0') {
        return Err(StorageError::InvalidPath(
            "path cannot contain null bytes".to_string(),
        ));
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err(StorageError::InvalidPath(
            "path must be relative to storage root".to_string(),
        ));
    }

    for component in Path::new(path).components() {
        match component {
            Component::Normal(_) => {}
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(StorageError::InvalidPath(path.to_string()));
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_storage_path;

    #[test]
    fn validate_storage_path_rejects_parent_dir() {
        assert!(validate_storage_path("../secret").is_err());
        assert!(validate_storage_path("a/../b").is_err());
    }

    #[test]
    fn validate_storage_path_accepts_relative_path() {
        assert!(validate_storage_path("images/logo.png").is_ok());
    }
}

/// The README is compiled by `cargo test --doc`, so an example that stops
/// compiling fails the build rather than the reader.
#[cfg(doctest)]
mod prose {
    #[doc = include_str!("../README.md")]
    pub struct Readme;

    #[doc = include_str!("../docs/writing-a-backend.md")]
    pub struct WritingABackend;
}
