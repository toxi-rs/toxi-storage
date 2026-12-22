//! The local filesystem backend.
//!
//! Paths are joined onto a root directory after the usual check, so
//! nothing a caller passes can reach outside it by spelling. The check is
//! lexical, so it cannot see through a symlink: keep the root free of
//! symlinks you did not put there.

use crate::{validate_storage_path, Storage, StoredFile, FileMetadata, Result, StorageError};
use async_trait::async_trait;
use bytes::Bytes;
use std::path::PathBuf;
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Files under a root directory.
///
/// ```rust
/// use bytes::Bytes;
/// use toxi_storage::{LocalStorage, Storage};
///
/// # #[tokio::main]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # let dir = std::env::temp_dir().join(format!("toxi-doc-{}", uuid::Uuid::new_v4()));
/// let storage = LocalStorage::new(&dir)?;
///
/// // Parent directories are created on put.
/// storage.put("a/b/c.txt", Bytes::from_static(b"x")).await?;
/// assert!(storage.exists("a/b/c.txt").await?);
///
/// // Nothing escapes the root.
/// assert!(storage.put("../escape", Bytes::new()).await.is_err());
/// # std::fs::remove_dir_all(&dir).ok();
/// # Ok(())
/// # }
/// ```
pub struct LocalStorage {
    root: PathBuf,
}

impl LocalStorage {
    /// Root the backend at a directory, creating it if it is not there.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        
        // Create root directory if it doesn't exist
        std::fs::create_dir_all(&root)?;
        
        Ok(Self { root })
    }

    fn resolve_path(&self, path: &str) -> Result<PathBuf> {
        validate_storage_path(path)?;
        let full_path = self.root.join(path);

        Ok(full_path)
    }
}

#[async_trait]
impl Storage for LocalStorage {
    async fn put(&self, path: &str, data: Bytes) -> Result<StoredFile> {
        let full_path = self.resolve_path(path)?;
        
        // Create parent directories
        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent).await?;
        }
        
        // Write file
        let mut file = fs::File::create(&full_path).await?;
        file.write_all(&data).await?;
        
        let size = data.len() as u64;
        let mime_type = mime_guess::from_path(&full_path)
            .first_or_octet_stream()
            .to_string();
        
        Ok(StoredFile {
            path: path.to_string(),
            size,
            mime_type,
            url: None,
        })
    }

    async fn get(&self, path: &str) -> Result<Bytes> {
        let full_path = self.resolve_path(path)?;
        
        if !fs::try_exists(&full_path).await? {
            return Err(StorageError::NotFound(path.to_string()));
        }
        
        let mut file = fs::File::open(&full_path).await?;
        // Preallocate from metadata so large files grow the buffer once
        // instead of reallocating through geometric growth.
        let capacity = file.metadata().await.map(|m| m.len()).unwrap_or(0);
        let mut buffer = Vec::with_capacity(capacity.min(256 * 1024 * 1024) as usize);
        file.read_to_end(&mut buffer).await?;

        Ok(Bytes::from(buffer))
    }

    async fn delete(&self, path: &str) -> Result<()> {
        let full_path = self.resolve_path(path)?;
        
        if !fs::try_exists(&full_path).await? {
            return Err(StorageError::NotFound(path.to_string()));
        }
        
        fs::remove_file(&full_path).await?;
        Ok(())
    }

    async fn exists(&self, path: &str) -> Result<bool> {
        let full_path = self.resolve_path(path)?;
        Ok(fs::try_exists(full_path).await?)
    }

    async fn metadata(&self, path: &str) -> Result<FileMetadata> {
        let full_path = self.resolve_path(path)?;
        
        if !fs::try_exists(&full_path).await? {
            return Err(StorageError::NotFound(path.to_string()));
        }
        
        let metadata = fs::metadata(&full_path).await?;
        let mime_type = mime_guess::from_path(&full_path)
            .first_or_octet_stream()
            .to_string();
        
        Ok(FileMetadata {
            size: metadata.len(),
            mime_type,
            created_at: metadata.created().ok().map(|t| {
                t.duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
            }),
            modified_at: metadata.modified().ok().map(|t| {
                t.duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
            }),
        })
    }

    /// One directory's entries, root-relative, with separators as `/`.
    ///
    /// Not recursive, and directories are entries too: listing a tree
    /// means walking it yourself. An empty prefix lists the root, and a
    /// prefix that does not exist is an empty `Vec` rather than an error.
    async fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let dir_path = if prefix.is_empty() {
            self.root.clone()
        } else {
            self.resolve_path(prefix)?
        };
        
        if !fs::try_exists(&dir_path).await? {
            return Ok(Vec::new());
        }
        
        let mut entries = Vec::new();
        let mut read_dir = fs::read_dir(&dir_path).await?;
        
        while let Some(entry) = read_dir.next_entry().await? {
            let entry_path = entry.path();
            if let Ok(relative) = entry_path.strip_prefix(&self.root) {
                if let Some(name) = relative.to_str() {
                    entries.push(name.replace('\\', "/"));
                }
            }
        }
        
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::{LocalStorage, Storage};
    use bytes::Bytes;

    #[tokio::test]
    async fn local_storage_rejects_parent_dir_paths() {
        let root = std::env::temp_dir().join(format!("toxi-storage-{}", uuid::Uuid::new_v4()));
        let storage = LocalStorage::new(&root).expect("storage init");
        let err = storage.put("../escape.txt", Bytes::from_static(b"x")).await;
        assert!(err.is_err());
    }

    #[tokio::test]
    async fn local_storage_list_returns_root_relative_paths() {
        let root = std::env::temp_dir().join(format!("toxi-storage-{}", uuid::Uuid::new_v4()));
        let storage = LocalStorage::new(&root).expect("storage init");

        storage
            .put("images/logo.txt", Bytes::from_static(b"logo"))
            .await
            .expect("put");
        let files = storage.list("images").await.expect("list");
        assert_eq!(files, vec!["images/logo.txt".to_string()]);
    }
}
