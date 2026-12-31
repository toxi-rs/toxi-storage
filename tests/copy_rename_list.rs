//! copy, rename and list_recursive on local disk, in memory, and through
//! the trait defaults a backend of your own gets.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use bytes::Bytes;
use toxi_storage::{FileMetadata, LocalStorage, MemoryStorage, Result, Storage, StorageError, StoredFile};

/// Six methods only, with list one level deep like local disk.
#[derive(Default)]
struct Bare(Mutex<HashMap<String, Bytes>>);

#[async_trait]
impl Storage for Bare {
    async fn put(&self, path: &str, data: Bytes) -> Result<StoredFile> {
        let size = data.len() as u64;
        self.0.lock().unwrap().insert(path.to_string(), data);
        Ok(StoredFile { path: path.into(), size, mime_type: "text/plain".into(), url: None })
    }
    async fn get(&self, path: &str) -> Result<Bytes> {
        self.0.lock().unwrap().get(path).cloned().ok_or_else(|| StorageError::NotFound(path.into()))
    }
    async fn delete(&self, path: &str) -> Result<()> {
        self.0.lock().unwrap().remove(path).map(|_| ()).ok_or_else(|| StorageError::NotFound(path.into()))
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        Ok(self.0.lock().unwrap().contains_key(path))
    }
    async fn metadata(&self, path: &str) -> Result<FileMetadata> {
        let size = self.get(path).await?.len() as u64;
        Ok(FileMetadata { size, mime_type: "text/plain".into(), created_at: None, modified_at: None })
    }
    async fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let base = if prefix.is_empty() { String::new() } else { format!("{prefix}/") };
        let mut out: Vec<String> = self
            .0
            .lock()
            .unwrap()
            .keys()
            .filter_map(|k| k.strip_prefix(&base).map(|rest| (k, rest)))
            .map(|(_, rest)| match rest.split_once('/') {
                Some((dir, _)) => format!("{base}{dir}"),
                None => format!("{base}{rest}"),
            })
            .collect();
        out.sort();
        out.dedup();
        Ok(out)
    }
}

async fn exercise(storage: &dyn Storage) {
    storage.put("docs/a.txt", Bytes::from_static(b"alpha")).await.unwrap();
    storage.put("docs/sub/b.txt", Bytes::from_static(b"beta")).await.unwrap();
    storage.put("docs/sub/deeper/c.txt", Bytes::from_static(b"gamma")).await.unwrap();
    storage.put("docsx/no.txt", Bytes::from_static(b"no")).await.unwrap();

    let copied = storage.copy("docs/a.txt", "backup/a.txt").await.unwrap();
    assert_eq!(copied.path, "backup/a.txt");
    assert_eq!(copied.size, 5);
    assert_eq!(&storage.get("backup/a.txt").await.unwrap()[..], b"alpha");
    assert!(storage.exists("docs/a.txt").await.unwrap(), "copy keeps the source");

    let moved = storage.rename("docs/sub/b.txt", "docs/moved/b.txt").await.unwrap();
    assert_eq!(moved.path, "docs/moved/b.txt");
    assert!(!storage.exists("docs/sub/b.txt").await.unwrap(), "rename removes the source");
    assert_eq!(&storage.get("docs/moved/b.txt").await.unwrap()[..], b"beta");

    let mut all = storage.list_recursive("docs").await.unwrap();
    all.sort();
    assert_eq!(all, vec!["docs/a.txt", "docs/moved/b.txt", "docs/sub/deeper/c.txt"]);

    let everything = storage.list_recursive("").await.unwrap();
    assert_eq!(everything.len(), 5, "{everything:?}");
    assert!(storage.list_recursive("nothing/here").await.unwrap().is_empty());

    assert!(matches!(
        storage.copy("docs/missing.txt", "x.txt").await,
        Err(StorageError::NotFound(_))
    ));
    assert!(matches!(
        storage.rename("docs/missing.txt", "x.txt").await,
        Err(StorageError::NotFound(_))
    ));
    assert!(matches!(
        storage.copy("docs/a.txt", "../out.txt").await,
        Err(StorageError::InvalidPath(_))
    ));
    assert!(matches!(
        storage.rename("../in.txt", "x.txt").await,
        Err(StorageError::InvalidPath(_))
    ));
    assert!(storage.list_recursive("../up").await.is_err());
}

#[tokio::test]
async fn local_disk() {
    let dir = std::env::temp_dir().join(format!("toxi-tree-{}", uuid::Uuid::new_v4()));
    exercise(&LocalStorage::new(&dir).unwrap()).await;
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn memory() {
    exercise(&MemoryStorage::new()).await;
}

#[tokio::test]
async fn trait_defaults() {
    exercise(&Bare::default()).await;
}
