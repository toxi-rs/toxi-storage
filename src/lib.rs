//! # Toxi Storage
//!
//! File storage for Toxi apps. One [`Storage`] trait with a local disk
//! backend and an S3 backend, so you can switch where files go without
//! changing the code that uploads them.
//!
//! ```toml
//! toxi-storage = "4"
//! # or, with S3:
//! toxi-storage = { version = "4", features = ["s3"] }
//! ```
//!
//! | Backend | Feature |
//! |---------|---------|
//! | [`LocalStorage`] | always |
//! | [`MemoryStorage`] | always |
//! | `S3Storage` | `s3` |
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
//! Every method refuses an empty path, a null byte, an absolute path and
//! any `..` part with [`StorageError::InvalidPath`]. The check does not
//! follow symlinks, so keep the storage root free of ones you did not
//! create.
//!
//! Do not use a filename from a request as the storage path. Make one
//! with [`validation::generate_filename`] and check uploads with
//! [`FileValidator`].
//!
//! ## Big files
//!
//! [`put`](Storage::put) and [`get`](Storage::get) hold the whole file in
//! memory. For big files use [`put_stream`](Storage::put_stream) and
//! [`get_stream`](Storage::get_stream), which move it a piece at a time,
//! and [`get_range`](Storage::get_range) to read part of one. On S3 a big
//! `put_stream` becomes a multipart upload, and `S3Storage` can hand out
//! presigned URLs so a browser uploads or downloads without going through
//! your server.
//!
//! ```rust
//! use toxi_storage::{LocalStorage, Storage};
//! use tokio::io::AsyncReadExt;
//!
//! # #[tokio::main]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let dir = std::env::temp_dir().join(format!("toxi-doc-{}", uuid::Uuid::new_v4()));
//! let storage = LocalStorage::new(&dir)?;
//!
//! // Any AsyncRead works: a file, a request body, a socket.
//! let upload = std::io::Cursor::new(b"hello, world".to_vec());
//! storage.put_stream("notes/a.txt", Box::pin(upload)).await?;
//!
//! let mut reader = storage.get_stream("notes/a.txt").await?;
//! let mut text = String::new();
//! reader.read_to_string(&mut text).await?;
//! assert_eq!(text, "hello, world");
//!
//! assert_eq!(&storage.get_range("notes/a.txt", 7..12).await?[..], b"world");
//! # std::fs::remove_dir_all(&dir).ok();
//! # Ok(())
//! # }
//! ```
//!
//! ## Copy, rename and listing a tree
//!
//! ```rust
//! use bytes::Bytes;
//! use toxi_storage::{MemoryStorage, Storage};
//!
//! # #[tokio::main]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let storage = MemoryStorage::new();
//! storage.put("drafts/a.txt", Bytes::from_static(b"a")).await?;
//! storage.put("drafts/old/b.txt", Bytes::from_static(b"b")).await?;
//!
//! storage.copy("drafts/a.txt", "published/a.txt").await?;
//! storage.rename("drafts/old/b.txt", "archive/b.txt").await?;
//!
//! assert_eq!(storage.list_recursive("drafts").await?, vec!["drafts/a.txt"]);
//! assert_eq!(storage.list_recursive("").await?.len(), 3);
//! # Ok(())
//! # }
//! ```
//!
//! See the [README](https://github.com/toxi-rs/toxi-storage/blob/main/README.md)
//! for more examples.

use async_trait::async_trait;
use bytes::Bytes;
use std::ops::Range;
use std::path::{Component, Path};
use std::pin::Pin;
use tokio::io::{AsyncRead, AsyncReadExt};

/// A file read a piece at a time, from [`Storage::get_stream`], or given
/// to [`Storage::put_stream`].
///
/// Box any [`AsyncRead`] with `Box::pin(reader)`.
pub type ByteReader = Pin<Box<dyn AsyncRead + Send>>;

/// Local filesystem storage backend.
pub mod local;

/// File validation utilities (size, type, name sanitization).
pub mod validation;

#[cfg(feature = "s3")]
pub mod s3;

/// Re-export of [`LocalStorage`]
pub use local::LocalStorage;
/// Re-export of [`FileValidator`] and [`ValidationRules`]
pub use validation::{FileValidator, ValidationRules};

#[cfg(feature = "s3")]
/// Re-export of [`S3Storage`]
pub use s3::S3Storage;

mod manager;
pub use manager::{StorageFacade, StorageManager, STORAGE};

mod memory;
pub use memory::MemoryStorage;

mod tree;


/// What every storage backend can do.
///
/// Implemented here by [`LocalStorage`] and, behind the `s3` feature, by
/// `S3Storage`. Object safe, so `Arc<dyn Storage>` works and is how
/// [`StorageManager`] holds backends.
///
/// # Implementing it
///
/// So your backend can replace a built-in one:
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
/// `docs/writing-a-backend.md` has a complete example.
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

    /// Write a file from a reader, without holding it all in memory.
    ///
    /// Local disk copies it straight into the file. S3 sends it in parts
    /// once it is bigger than one part (see `S3Config::with_part_size`).
    /// The default reads the whole stream and calls [`put`](Self::put),
    /// so a backend of your own works unchanged.
    async fn put_stream(&self, path: &str, mut reader: ByteReader) -> Result<StoredFile> {
        validate_storage_path(path)?;
        let mut buffer = Vec::new();
        reader.read_to_end(&mut buffer).await?;
        self.put(path, Bytes::from(buffer)).await
    }

    /// Read a file as a stream instead of all at once.
    ///
    /// [`StorageError::NotFound`] if it is not there. The default calls
    /// [`get`](Self::get) and reads from the bytes.
    async fn get_stream(&self, path: &str) -> Result<ByteReader> {
        let data = self.get(path).await?;
        Ok(Box::pin(std::io::Cursor::new(data)))
    }

    /// Read the bytes in `range` only, such as `0..1024` for the first
    /// kilobyte.
    ///
    /// A range running past the end stops at the end, and one starting
    /// at or past it is empty. [`StorageError::NotFound`] if the file is
    /// not there. The default reads the whole file and slices it.
    async fn get_range(&self, path: &str, range: Range<u64>) -> Result<Bytes> {
        let data = self.get(path).await?;
        Ok(slice_range(&data, range))
    }

    /// Copy a file to another path, replacing whatever is there. The
    /// source stays.
    ///
    /// [`StorageError::NotFound`] if the source is not there. Local disk
    /// copies the file, S3 copies on the service side, and the default
    /// reads the file with `get` and writes it with `put`.
    async fn copy(&self, from: &str, to: &str) -> Result<StoredFile> {
        tree::copy(self, from, to).await
    }

    /// Move a file to another path, replacing whatever is there.
    ///
    /// [`StorageError::NotFound`] if the source is not there. Local disk
    /// renames the file. S3 has no rename, so it copies and then deletes
    /// the source, as the default does.
    async fn rename(&self, from: &str, to: &str) -> Result<StoredFile> {
        tree::rename(self, from, to).await
    }

    /// Every file under a directory, at any depth, sorted. Directories
    /// are not entries. An empty prefix lists everything.
    ///
    /// `"docs"` covers `docs/a.txt` and `docs/x/b.txt`, not `docsx/c.txt`.
    /// The default walks with [`list`](Self::list) and takes an entry that
    /// [`exists`](Self::exists) says no to as a directory.
    async fn list_recursive(&self, prefix: &str) -> Result<Vec<String>> {
        tree::list_recursive(self, prefix).await
    }
}

/// The part of `data` inside `range`, clamped to its length.
pub(crate) fn slice_range(data: &Bytes, range: Range<u64>) -> Bytes {
    let len = data.len() as u64;
    let start = range.start.min(len) as usize;
    let end = range.end.clamp(range.start.min(len), len) as usize;
    data.slice(start..end)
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
    use super::{slice_range, validate_storage_path};
    use bytes::Bytes;

    #[test]
    fn slice_range_clamps_to_the_data() {
        let data = Bytes::from_static(b"0123456789");
        assert_eq!(&slice_range(&data, 2..5)[..], b"234");
        assert_eq!(&slice_range(&data, 8..100)[..], b"89");
        assert!(slice_range(&data, 10..20).is_empty());
        assert!(slice_range(&data, 50..60).is_empty());
        let (start, end) = (5, 2);
        assert!(slice_range(&data, start..end).is_empty());
    }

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

/// The README and docs pages are compiled as doctests.
#[cfg(doctest)]
mod prose {
    #[doc = include_str!("../README.md")]
    pub struct Readme;

    #[doc = include_str!("../docs/writing-a-backend.md")]
    pub struct WritingABackend;
}
