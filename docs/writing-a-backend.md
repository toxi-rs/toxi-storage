# Writing your own storage backend

Implement `Storage` to store files anywhere: Google Cloud Storage, Azure
Blob, a database, or memory. Your backend then works with
`StorageManager` and any code that takes `Arc<dyn Storage>`.

Here is a complete in-memory backend. It is also handy as a test double.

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
    /// Refuse the same paths the built-in backends refuse.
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
        // A missing file is NotFound, as in the built-in backends.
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

## Rules to follow

Match these so your backend can replace a built-in one with no other
code changes:

- Check the path on every method first. Refuse an empty path, a null
  byte, an absolute path and any `..` part, as `check` does above.
- A missing file is `StorageError::NotFound` from `get`, `delete` and
  `metadata`, `Ok(false)` from `exists`, and an empty `Vec` from `list`.
- Paths returned by `list` should be accepted by `get`.
- Set `mime_type` with `mime_guess::from_path(path).first_or_octet_stream()`
  unless you store the real type.
- Set `url` to `None` unless the file is really reachable at a URL.

## Streams and ranges

`put_stream`, `get_stream` and `get_range` have default versions built on
`put` and `get`, so the backend above already has them. They hold the
whole file in memory. If your store can stream or read part of an object,
override them to avoid that, and keep the same rules: a missing file is
`NotFound`, and a range past the end is cut short or empty.

## Copy, rename and recursive listing

`copy`, `rename` and `list_recursive` have defaults too. `copy` reads with
`get` and writes with `put`, `rename` copies then deletes the source, and
`list_recursive` walks with `list`, taking an entry that `exists` says no
to as a directory. If your `list` returns every key under a prefix, as S3
does, that works as it is. If your store can copy or rename on its own,
override them, keeping a missing source as `NotFound`.
