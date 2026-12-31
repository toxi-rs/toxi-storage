//! A backend that keeps files in memory, for tests and short-lived data.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use bytes::Bytes;

use crate::{validate_storage_path, FileMetadata, Result, Storage, StorageError, StoredFile};

/// Files held in memory, gone when the value is dropped.
///
/// Paths behave as on [`LocalStorage`](crate::LocalStorage): `list` reads
/// one directory level, with subdirectories as entries, and
/// `list_recursive` goes all the way down. Cheap to clone a file out,
/// since [`Bytes`] is reference counted.
///
/// ```rust
/// use bytes::Bytes;
/// use toxi_storage::{MemoryStorage, Storage};
///
/// # #[tokio::main]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let storage = MemoryStorage::new();
/// storage.put("a/b.txt", Bytes::from_static(b"hi")).await?;
/// assert_eq!(storage.list("a").await?, vec!["a/b.txt"]);
/// assert_eq!(storage.list("").await?, vec!["a"]);
/// # Ok(())
/// # }
/// ```
#[derive(Default)]
pub struct MemoryStorage {
    files: Mutex<BTreeMap<String, (Bytes, u64)>>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn mime(path: &str) -> String {
    mime_guess::from_path(path).first_or_octet_stream().to_string()
}

fn stored(path: &str, size: u64) -> StoredFile {
    StoredFile { path: path.to_string(), size, mime_type: mime(path), url: None }
}

impl MemoryStorage {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, (Bytes, u64)>> {
        // a panic while holding the lock leaves the map whole
        self.files.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[async_trait]
impl Storage for MemoryStorage {
    async fn put(&self, path: &str, data: Bytes) -> Result<StoredFile> {
        validate_storage_path(path)?;
        let size = data.len() as u64;
        self.lock().insert(path.to_string(), (data, now()));
        Ok(stored(path, size))
    }

    async fn get(&self, path: &str) -> Result<Bytes> {
        validate_storage_path(path)?;
        self.lock()
            .get(path)
            .map(|(data, _)| data.clone())
            .ok_or_else(|| StorageError::NotFound(path.to_string()))
    }

    async fn delete(&self, path: &str) -> Result<()> {
        validate_storage_path(path)?;
        self.lock()
            .remove(path)
            .map(|_| ())
            .ok_or_else(|| StorageError::NotFound(path.to_string()))
    }

    async fn exists(&self, path: &str) -> Result<bool> {
        validate_storage_path(path)?;
        Ok(self.lock().contains_key(path))
    }

    async fn metadata(&self, path: &str) -> Result<FileMetadata> {
        validate_storage_path(path)?;
        let files = self.lock();
        let (data, at) = files
            .get(path)
            .ok_or_else(|| StorageError::NotFound(path.to_string()))?;
        Ok(FileMetadata {
            size: data.len() as u64,
            mime_type: mime(path),
            created_at: Some(*at),
            modified_at: Some(*at),
        })
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>> {
        if !prefix.is_empty() {
            validate_storage_path(prefix)?;
        }
        let base = match prefix.trim_end_matches('/') {
            "" => String::new(),
            p => format!("{p}/"),
        };
        let mut out: Vec<String> = self
            .lock()
            .keys()
            .filter_map(|k| k.strip_prefix(&base))
            .map(|rest| match rest.split_once('/') {
                Some((dir, _)) => format!("{base}{dir}"),
                None => format!("{base}{rest}"),
            })
            .collect();
        out.dedup();
        Ok(out)
    }

    async fn copy(&self, from: &str, to: &str) -> Result<StoredFile> {
        validate_storage_path(from)?;
        validate_storage_path(to)?;
        let mut files = self.lock();
        let data = files
            .get(from)
            .map(|(data, _)| data.clone())
            .ok_or_else(|| StorageError::NotFound(from.to_string()))?;
        let size = data.len() as u64;
        files.insert(to.to_string(), (data, now()));
        Ok(stored(to, size))
    }

    async fn rename(&self, from: &str, to: &str) -> Result<StoredFile> {
        validate_storage_path(from)?;
        validate_storage_path(to)?;
        let mut files = self.lock();
        let (data, at) = files
            .remove(from)
            .ok_or_else(|| StorageError::NotFound(from.to_string()))?;
        let size = data.len() as u64;
        files.insert(to.to_string(), (data, at));
        Ok(stored(to, size))
    }

    async fn list_recursive(&self, prefix: &str) -> Result<Vec<String>> {
        if !prefix.is_empty() {
            validate_storage_path(prefix)?;
        }
        Ok(self
            .lock()
            .keys()
            .filter(|k| crate::tree::under(prefix, k))
            .cloned()
            .collect())
    }
}
