# Writing a storage backend of your own

`Storage` is public and object safe, so a backend outside this crate drops
straight into a `StorageManager` alongside the built-in ones. Implement it
for GCS, for Azure Blob, for a content-addressed store, or for the
in-memory double below.

See the [README](../README.md) for the trait from the caller's side.

`Storage` is public and object safe, so a backend outside this crate drops
straight into a `StorageManager`. Here is a complete one, which is also
useful on its own as a test double:

```rust
use async_trait::async_trait;
use bytes::Bytes;
use std::collections::HashMap;
use std::sync::Mutex;
use toxi_storage::{
    FileMetadata, Result, Storage, StorageError, StoredFile,
};

#[derive(Default)]
pub struct MemoryStorage {
    files: Mutex<HashMap<String, Bytes>>,
}

impl MemoryStorage {
    /// Refuse the paths the built-in backends refuse, so a caller can
    /// swap this in without the rules changing underneath them.
    fn check(path: &str) -> Result<()> {
        use std::path::{Component, Path};
        if path.is_empty() || path.contains('\0') {
            return Err(StorageError::InvalidPath(path.to_string()));
        }
        if path.starts_with('/') || path.starts_with('\\') {
            return Err(StorageError::InvalidPath(path.to_string()));
        }
        for component in Path::new(path).components() {
            if !matches!(component, Component::Normal(_) | Component::CurDir) {
                return Err(StorageError::InvalidPath(path.to_string()));
            }
        }
        Ok(())
    }

    fn mime(path: &str) -> String {
        mime_guess::from_path(path).first_or_octet_stream().to_string()
    }

    fn read(&self, path: &str) -> Result<Bytes> {
        self.files
            .lock()
            .expect("not poisoned")
            .get(path)
            .cloned()
            .ok_or_else(|| StorageError::NotFound(path.to_string()))
    }
}

#[async_trait]
impl Storage for MemoryStorage {
    async fn put(&self, path: &str, data: Bytes) -> Result<StoredFile> {
        Self::check(path)?;
        let size = data.len() as u64;
        self.files
            .lock()
            .expect("not poisoned")
            .insert(path.to_string(), data);
        Ok(StoredFile {
            path: path.to_string(),
            size,
            mime_type: Self::mime(path),
            url: None,
        })
    }

    async fn get(&self, path: &str) -> Result<Bytes> {
        Self::check(path)?;
        self.read(path)
    }

    async fn delete(&self, path: &str) -> Result<()> {
        Self::check(path)?;
        // NotFound, not a silent success: the built-in backends agree.
        self.files
            .lock()
            .expect("not poisoned")
            .remove(path)
            .map(|_| ())
            .ok_or_else(|| StorageError::NotFound(path.to_string()))
    }

    async fn exists(&self, path: &str) -> Result<bool> {
        Self::check(path)?;
        Ok(self.files.lock().expect("not poisoned").contains_key(path))
    }

    async fn metadata(&self, path: &str) -> Result<FileMetadata> {
        Self::check(path)?;
        let data = self.read(path)?;
        Ok(FileMetadata {
            size: data.len() as u64,
            mime_type: Self::mime(path),
            created_at: None,
            modified_at: None,
        })
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>> {
        if !prefix.is_empty() {
            Self::check(prefix)?;
        }
        let files = self.files.lock().expect("not poisoned");
        let mut found: Vec<String> = files
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect();
        found.sort();
        Ok(found)
    }
}

# #[tokio::main]
# async fn main() -> Result<()> {
let storage = MemoryStorage::default();
storage.put("avatars/1.png", Bytes::from_static(b"x")).await?;

assert!(storage.exists("avatars/1.png").await?);
assert_eq!(storage.metadata("avatars/1.png").await?.mime_type, "image/png");
assert_eq!(storage.list("avatars").await?, vec!["avatars/1.png".to_string()]);
assert!(storage.put("../escape", Bytes::new()).await.is_err());
assert!(matches!(
    storage.get("absent").await,
    Err(StorageError::NotFound(_)),
));

// And it drops into a StorageManager like the built-in ones.
use std::sync::Arc;
let manager = toxi_storage::StorageManager::new();
manager.add_disk("mem", Arc::new(MemoryStorage::default())).await;
assert!(manager.disk("mem").await.is_some());
# Ok(())
# }
```

Five things to match, so a caller can swap backends without changing
anything around them:

- **Validate the path on every method, before anything else.** Not just
  `put`. A traversal in a `get` or a `delete` is as bad as one in a write.
  `toxi_storage`'s own check is `pub(crate)`, so copy the rules as above.
- **Missing is `StorageError::NotFound` for `get`, `delete` and
  `metadata`, `Ok(false)` for `exists`, and an empty `Vec` for `list`.**
- **Return paths from `list` that you would accept back.** A caller will
  feed them straight to `get`.
- **Set `mime_type` from the path**, unless your storage records the real
  one. `mime_guess::from_path(path).first_or_octet_stream()` is what the
  built-in backends use, so results match.
- **Set `url` to `None` unless the object really is reachable at one.**
