# toxi-storage

File storage for Toxi apps. One `Storage` trait with a local disk backend
and an S3 backend, so you can switch where files go without changing the
code that uploads them.

## Install

```toml
[dependencies]
toxi-storage = "4"

# With the S3 backend
toxi-storage = { version = "4", features = ["s3"] }
```

Through the `toxi` crate, use the `storage` feature for local disk or
`storage-s3` to add S3.

## Quick start

```rust
use bytes::Bytes;
use toxi_storage::{LocalStorage, Storage};

# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
# let dir = std::env::temp_dir().join(format!("toxi-doc-{}", uuid::Uuid::new_v4()));
# let root = dir.to_str().unwrap();
let storage = LocalStorage::new(root)?;

let stored = storage.put("avatars/1.png", Bytes::from_static(b"not really a png")).await?;
assert_eq!(stored.path, "avatars/1.png");
assert_eq!(stored.size, 16);
assert_eq!(stored.mime_type, "image/png");

let data = storage.get("avatars/1.png").await?;
assert_eq!(&data[..], b"not really a png");

assert!(storage.exists("avatars/1.png").await?);
assert_eq!(storage.metadata("avatars/1.png").await?.size, 16);
assert_eq!(storage.list("avatars").await?, vec!["avatars/1.png".to_string()]);

storage.delete("avatars/1.png").await?;
assert!(!storage.exists("avatars/1.png").await?);
# std::fs::remove_dir_all(&dir).ok();
# Ok(())
# }
```

## The methods

| Method     | Returns        | When the file is missing   |
|------------|----------------|----------------------------|
| `put`      | `StoredFile`   | creates it                 |
| `get`      | `Bytes`        | `StorageError::NotFound`   |
| `delete`   | `()`           | `StorageError::NotFound`   |
| `exists`   | `bool`         | `Ok(false)`                |
| `metadata` | `FileMetadata` | `StorageError::NotFound`   |
| `list`     | `Vec<String>`  | an empty `Vec`             |
| `put_stream` | `StoredFile` | creates it                 |
| `get_stream` | `ByteReader` | `StorageError::NotFound`   |
| `get_range`  | `Bytes`      | `StorageError::NotFound`   |
| `copy`       | `StoredFile` | `StorageError::NotFound`   |
| `rename`     | `StoredFile` | `StorageError::NotFound`   |
| `list_recursive` | `Vec<String>` | an empty `Vec`        |

`mime_type` is guessed from the file extension. `StoredFile::url` is set
only by S3 with a `public_url` configured.

`Storage` is object safe, so you can hold any backend as `Arc<dyn Storage>`.

## Copy, rename and listing a tree

```rust
use bytes::Bytes;
use toxi_storage::{MemoryStorage, Storage};

# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
let storage = MemoryStorage::new();
storage.put("uploads/tmp/1.png", Bytes::from_static(b"x")).await?;

// copy keeps the source, rename moves it; both replace the target
storage.copy("uploads/tmp/1.png", "avatars/1.png").await?;
storage.rename("uploads/tmp/1.png", "archive/2026/1.png").await?;

// every file under a directory, at any depth, sorted
assert_eq!(storage.list_recursive("archive").await?, vec!["archive/2026/1.png"]);
# Ok(())
# }
```

`list_recursive("docs")` covers `docs/a.txt` and `docs/x/b.txt` but not
`docsx/c.txt`. It returns files only. On S3, `copy` runs on the service
(one request copies up to 5 GB) and `rename` is a copy then a delete.

## In memory

`MemoryStorage` keeps files in memory, handy in tests. It behaves like
local disk: `list` reads one level, with subdirectories as entries.

## Local disk

```rust
use toxi_storage::{LocalStorage, Storage};

# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
# let dir = std::env::temp_dir().join(format!("toxi-doc-{}", uuid::Uuid::new_v4()));
// The root directory is created if it does not exist.
let storage = LocalStorage::new(&dir)?;

// So are parent directories on put.
storage.put("a/b/c.txt", bytes::Bytes::from_static(b"x")).await?;
assert!(storage.exists("a/b/c.txt").await?);

// list reads one directory, not the whole tree.
assert_eq!(storage.list("a").await?, vec!["a/b".to_string()]);
# std::fs::remove_dir_all(&dir).ok();
# Ok(())
# }
```

Paths returned by `list` use `/` and are relative to the root, so you can
pass them straight back to `get` or `delete`. An empty prefix lists the
root.

## S3 and S3-compatible services

Needs the `s3` feature.

```rust,no_run
# #[cfg(feature = "s3")]
# mod example {
use toxi_storage::s3::{S3Config, S3Storage};
use toxi_storage::Storage;

pub async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let storage = S3Storage::new(
        S3Config::new("my-bucket", "us-east-1")
            .with_public_url("https://cdn.example.com"),
    ).await?;

    let stored = storage.put("a.png", bytes::Bytes::from_static(b"x")).await?;
    assert_eq!(stored.url.as_deref(), Some("https://cdn.example.com/my-bucket/a.png"));
    Ok(())
}
# }
# fn main() {}
```

Credentials come from the standard AWS chain: environment variables, a
profile, or an instance role.

Use `with_endpoint` for MinIO, Cloudflare R2 or any other S3-compatible
service:

```rust,no_run
# #[cfg(feature = "s3")]
# fn example() {
use toxi_storage::s3::S3Config;

let minio = S3Config::new("uploads", "us-east-1")
    .with_endpoint("http://localhost:9000");

let r2 = S3Config::new("uploads", "auto")
    .with_endpoint("https://<account>.r2.cloudflarestorage.com");
# let _ = (minio, r2);
# }
# fn main() {}
```

To set your own retry policy or timeout, build an `aws_sdk_s3::Client`
yourself and pass it to `S3Storage::from_client`.

Things that differ from local disk:

- `list` matches a key prefix, not a directory, and returns every match.
  `list("avatars")` finds both `avatars/1.png` and `avatars-old.png`.
- `list` loads all matching keys into memory. Keep prefixes narrow on big
  buckets.
- `metadata().created_at` is the object's last modified time.
- `list_recursive` asks for the directory prefix (`docs/`), so it does
  match by directory.

## Safe paths

Every method on every backend refuses an empty path, a null byte, an
absolute path, or any `..` part, with `StorageError::InvalidPath`.

```rust
use toxi_storage::{LocalStorage, Storage};

# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
# let dir = std::env::temp_dir().join(format!("toxi-doc-{}", uuid::Uuid::new_v4()));
let storage = LocalStorage::new(&dir)?;
let data = bytes::Bytes::from_static(b"x");

assert!(storage.put("", data.clone()).await.is_err());
assert!(storage.put("/etc/passwd", data.clone()).await.is_err());
assert!(storage.put("../escape", data.clone()).await.is_err());
assert!(storage.put("a/../../escape", data.clone()).await.is_err());
assert!(storage.put("a\0b", data.clone()).await.is_err());

assert!(storage.put("images/logo.png", data.clone()).await.is_ok());
assert!(storage.put("./images/logo.png", data).await.is_ok());
# std::fs::remove_dir_all(&dir).ok();
# Ok(())
# }
```

The check reads the string only and does not follow symlinks, so keep the
storage root free of symlinks you did not create.

Do not use a filename from a request as the storage path. Generate one:

```rust
use toxi_storage::validation::generate_filename;

# fn main() {
# let user_id = 42;
// A random uuid plus the original extension, lowercased.
let name = generate_filename("../../etc/passwd.PNG");
assert!(name.ends_with(".png"));
assert!(!name.contains('/'));

let key = format!("avatars/{user_id}/{}", generate_filename("photo.JPG"));
assert!(key.starts_with("avatars/42/"));
# }
```

## Validating uploads

```rust
use bytes::Bytes;
use toxi_storage::{FileValidator, ValidationRules};

# fn main() {
let validator = FileValidator::new(
    ValidationRules::new()
        .max_size(5 * 1024 * 1024)
        .allowed_extensions(vec!["jpg".into(), "png".into()])
        .allowed_mime_types(vec!["image/".into()]),
);

let small = Bytes::from_static(b"pretend this is a png");
assert!(validator.validate("photo.png", &small).is_ok());
assert!(validator.validate("photo.PNG", &small).is_ok()); // case does not matter
assert!(validator.validate("payload.exe", &small).is_err());

let big = Bytes::from(vec![0u8; 6 * 1024 * 1024]);
assert!(validator.validate("photo.png", &big).is_err());
# }
```

Good to know:

- The MIME type comes from the file name, not the contents. If you serve
  uploads back, check the real type or re-encode images.
- MIME rules match by prefix, so write `"image/"` with the slash.
- Validation runs on bytes already in memory. Also limit request body size
  in your HTTP layer.
- A rule you do not set is not checked. With `allowed_extensions` set, a
  file with no extension is refused.

## Several disks

`StorageManager` keeps backends by name, with one default:

```rust
use std::sync::Arc;
use toxi_storage::{LocalStorage, StorageManager};

# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
# let dir = std::env::temp_dir().join(format!("toxi-doc-{}", uuid::Uuid::new_v4()));
let manager = StorageManager::new();
manager.add_disk("local", Arc::new(LocalStorage::new(&dir)?)).await;
manager.set_default("local").await;

let disk = manager.default_disk().await.expect("registered above");
disk.put("a.txt", bytes::Bytes::from_static(b"x")).await?;

assert!(manager.disk("nowhere").await.is_none());
# std::fs::remove_dir_all(&dir).ok();
# Ok(())
# }
```

For a global, register disks on `STORAGE` at startup and call
`StorageFacade::put`, `get`, `delete` and `exists`. Until a disk is
registered they return an error.

## Big files

`put` and `get` hold the whole file in memory. For big files, stream
instead: `put_stream` takes any `AsyncRead`, `get_stream` gives one back,
and `get_range` reads only part of a file.

```rust
use toxi_storage::{LocalStorage, Storage};
use tokio::io::AsyncReadExt;

# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
# let dir = std::env::temp_dir().join(format!("toxi-doc-{}", uuid::Uuid::new_v4()));
let storage = LocalStorage::new(&dir)?;

let upload = std::io::Cursor::new(vec![7u8; 1_000_000]);
let stored = storage.put_stream("videos/clip.bin", Box::pin(upload)).await?;
assert_eq!(stored.size, 1_000_000);

let mut reader = storage.get_stream("videos/clip.bin").await?;
let mut first = [0u8; 4];
reader.read_exact(&mut first).await?;

// Past the end is cut short, not an error.
let tail = storage.get_range("videos/clip.bin", 999_990..2_000_000).await?;
assert_eq!(tail.len(), 10);
# std::fs::remove_dir_all(&dir).ok();
# Ok(())
# }
```

On S3, `put_stream` uploads in parts once the stream is bigger than one
part (8 MiB, change it with `S3Storage::with_part_size`), so only one
part is in memory at a time. A failed upload is aborted so no parts are
left behind.

S3 can also hand out presigned URLs, so a browser uploads or downloads
straight from the bucket without the file passing through your server:

```rust,no_run
# #[cfg(feature = "s3")]
# mod example {
use std::time::Duration;
use toxi_storage::s3::{S3Config, S3Storage};

pub async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let storage = S3Storage::new(S3Config::new("uploads", "us-east-1")).await?;
    let put_url = storage.presigned_put("avatars/42.png", Duration::from_secs(600)).await?;
    let get_url = storage.presigned_get("avatars/42.png", Duration::from_secs(3600)).await?;
    # let _ = (put_url, get_url);
    Ok(())
}
# }
# fn main() {}
```

Anyone with a presigned URL can use it until it expires, so keep the time
short. AWS allows at most seven days.

## Your own backend

Implement `Storage` and add it to a `StorageManager` like the built-in
ones. [docs/writing-a-backend.md](https://github.com/toxi-rs/toxi-storage/blob/main/docs/writing-a-backend.md) has a full
in-memory example that also works as a test double.

## Feature flags

| Feature | Default | Adds |
|---------|---------|------|
| `s3`    | no      | `S3Storage` and `S3Config` (pulls in the AWS SDK) |

[Docs](https://rust-toxi.dev/docs/toxi-storage) ·
[Repo](https://github.com/toxi-rs/toxi-storage) ·
[Changelog](https://github.com/toxi-rs/toxi-storage/blob/main/CHANGELOG.md)
