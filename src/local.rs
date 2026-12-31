//! The local filesystem backend.
//!
//! Paths are joined onto a root directory after the usual check, so
//! nothing a caller passes can reach outside it by spelling. The check is
//! lexical, so it cannot see through a symlink: keep the root free of
//! symlinks you did not put there.

use crate::{validate_storage_path, ByteReader, Storage, StoredFile, FileMetadata, Result, StorageError};
use async_trait::async_trait;
use bytes::Bytes;
use std::ops::Range;
use std::path::{Path, PathBuf};
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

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

    fn stored(path: &str, full_path: &Path, size: u64) -> StoredFile {
        StoredFile {
            path: path.to_string(),
            size,
            mime_type: mime_guess::from_path(full_path)
                .first_or_octet_stream()
                .to_string(),
            url: None,
        }
    }

    async fn open_existing(&self, path: &str) -> Result<fs::File> {
        let full_path = self.resolve_path(path)?;
        match fs::File::open(&full_path).await {
            Ok(file) => Ok(file),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(StorageError::NotFound(path.to_string()))
            }
            Err(e) => Err(e.into()),
        }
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
        
        let mut file = fs::File::create(&full_path).await?;
        file.write_all(&data).await?;
        // tokio finishes the write in the background; wait for it so a
        // read right after sees the whole file.
        file.flush().await?;

        Ok(Self::stored(path, &full_path, data.len() as u64))
    }

    async fn put_stream(&self, path: &str, mut reader: ByteReader) -> Result<StoredFile> {
        let full_path = self.resolve_path(path)?;
        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent).await?;
        }

        let mut file = fs::File::create(&full_path).await?;
        let size = tokio::io::copy(&mut reader, &mut file).await?;
        file.flush().await?;

        Ok(Self::stored(path, &full_path, size))
    }

    async fn get_stream(&self, path: &str) -> Result<ByteReader> {
        Ok(Box::pin(self.open_existing(path).await?))
    }

    async fn get_range(&self, path: &str, range: Range<u64>) -> Result<Bytes> {
        let mut file = self.open_existing(path).await?;
        if range.end <= range.start {
            return Ok(Bytes::new());
        }
        file.seek(std::io::SeekFrom::Start(range.start)).await?;
        let mut buffer = Vec::new();
        file.take(range.end - range.start).read_to_end(&mut buffer).await?;
        Ok(Bytes::from(buffer))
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

    /// Copies the file on disk, creating the target's directories.
    async fn copy(&self, from: &str, to: &str) -> Result<StoredFile> {
        let source = self.resolve_path(from)?;
        let target = self.resolve_path(to)?;
        if !fs::metadata(&source).await.map(|m| m.is_file()).unwrap_or(false) {
            return Err(StorageError::NotFound(from.to_string()));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).await?;
        }
        let size = fs::copy(&source, &target).await?;
        Ok(Self::stored(to, &target, size))
    }

    /// Renames the file on disk, creating the target's directories.
    async fn rename(&self, from: &str, to: &str) -> Result<StoredFile> {
        let source = self.resolve_path(from)?;
        let target = self.resolve_path(to)?;
        let size = match fs::metadata(&source).await {
            Ok(m) if m.is_file() => m.len(),
            _ => return Err(StorageError::NotFound(from.to_string())),
        };
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).await?;
        }
        fs::rename(&source, &target).await?;
        Ok(Self::stored(to, &target, size))
    }

    /// Walks the directory tree. Files only, root-relative, sorted.
    async fn list_recursive(&self, prefix: &str) -> Result<Vec<String>> {
        let start = if prefix.is_empty() {
            self.root.clone()
        } else {
            self.resolve_path(prefix)?
        };
        let mut files = Vec::new();
        let mut pending = vec![start];
        while let Some(dir) = pending.pop() {
            let mut read_dir = match fs::read_dir(&dir).await {
                Ok(read_dir) => read_dir,
                // missing, or a file rather than a directory
                Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => continue,
                Err(e) => return Err(e.into()),
            };
            while let Some(entry) = read_dir.next_entry().await? {
                let kind = entry.file_type().await?;
                if kind.is_dir() {
                    pending.push(entry.path());
                } else if kind.is_file() {
                    if let Some(name) = entry.path().strip_prefix(&self.root).ok().and_then(|p| p.to_str()) {
                        files.push(name.replace('\\', "/"));
                    }
                }
            }
        }
        files.sort();
        Ok(files)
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

    #[tokio::test]
    async fn streams_and_ranges_on_local_disk() {
        use tokio::io::AsyncReadExt;
        let root = std::env::temp_dir().join(format!("toxi-storage-{}", uuid::Uuid::new_v4()));
        let storage = LocalStorage::new(&root).expect("storage init");

        // bigger than any copy buffer, so it goes through in several pieces
        let data: Vec<u8> = (0..3_000_000u32).map(|n| (n % 251) as u8).collect();
        let stored = storage
            .put_stream("big/file.bin", Box::pin(std::io::Cursor::new(data.clone())))
            .await
            .expect("put_stream");
        assert_eq!(stored.size, data.len() as u64);

        let mut back = Vec::new();
        let mut reader = storage.get_stream("big/file.bin").await.expect("get_stream");
        reader.read_to_end(&mut back).await.expect("read");
        assert!(back == data);

        let part = storage.get_range("big/file.bin", 1000..1010).await.expect("range");
        assert_eq!(&part[..], &data[1000..1010]);
        let tail = storage.get_range("big/file.bin", 2_999_995..4_000_000).await.expect("tail");
        assert_eq!(&tail[..], &data[2_999_995..]);
        assert!(storage.get_range("big/file.bin", 5_000_000..5_000_010).await.expect("past").is_empty());

        assert!(matches!(
            storage.get_stream("big/missing.bin").await,
            Err(crate::StorageError::NotFound(_))
        ));
        assert!(matches!(
            storage.get_range("big/missing.bin", 0..1).await,
            Err(crate::StorageError::NotFound(_))
        ));
        assert!(storage.put_stream("../x", Box::pin(std::io::Cursor::new(vec![]))).await.is_err());
        std::fs::remove_dir_all(&root).ok();
    }
}
