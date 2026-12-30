//! A backend that only writes the six required methods still gets
//! put_stream, get_stream and get_range.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use bytes::Bytes;
use tokio::io::AsyncReadExt;
use toxi_storage::{FileMetadata, Result, Storage, StorageError, StoredFile};

#[derive(Default)]
struct Memory(Mutex<HashMap<String, Bytes>>);

#[async_trait]
impl Storage for Memory {
    async fn put(&self, path: &str, data: Bytes) -> Result<StoredFile> {
        let size = data.len() as u64;
        self.0.lock().unwrap().insert(path.to_string(), data);
        Ok(StoredFile { path: path.into(), size, mime_type: "application/octet-stream".into(), url: None })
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
        Ok(FileMetadata { size, mime_type: "application/octet-stream".into(), created_at: None, modified_at: None })
    }
    async fn list(&self, prefix: &str) -> Result<Vec<String>> {
        Ok(self.0.lock().unwrap().keys().filter(|k| k.starts_with(prefix)).cloned().collect())
    }
}

#[tokio::test]
async fn the_defaults_work_on_any_backend() {
    let storage = Memory::default();

    let stored = storage
        .put_stream("a.bin", Box::pin(std::io::Cursor::new(b"0123456789".to_vec())))
        .await
        .expect("put_stream");
    assert_eq!(stored.size, 10);

    let mut back = Vec::new();
    storage.get_stream("a.bin").await.expect("stream").read_to_end(&mut back).await.unwrap();
    assert_eq!(back, b"0123456789");

    assert_eq!(&storage.get_range("a.bin", 3..6).await.unwrap()[..], b"345");
    assert_eq!(&storage.get_range("a.bin", 8..50).await.unwrap()[..], b"89");
    assert!(storage.get_range("a.bin", 20..30).await.unwrap().is_empty());
    assert!(matches!(storage.get_stream("none").await, Err(StorageError::NotFound(_))));
    assert!(storage.put_stream("../x", Box::pin(std::io::Cursor::new(vec![]))).await.is_err());
}
