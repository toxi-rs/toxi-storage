//! Named disks and the process-wide default.

use crate::{Result, Storage, StorageError, StoredFile};
use bytes::Bytes;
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
