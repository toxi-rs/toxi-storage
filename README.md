# toxi-storage

One `Storage` trait over local disk and S3: put, get, delete, exists,
metadata, list. Swap the backend without touching the code that uploads.

```toml
[dependencies]
toxi-storage = "4"
```

## Contents

- [S3 is opt in](#s3-is-opt-in)
- [The trait](#the-trait)
- [Local disk](#local-disk)
- [S3 and S3-compatible services](#s3-and-s3-compatible-services)
- [Path safety](#path-safety)
- [Validating an upload](#validating-an-upload)
- [Named disks](#named-disks)
- [What this crate does not do](#what-this-crate-does-not-do)
- [Writing a backend of your own](#writing-a-backend-of-your-own), in full
  in [docs/writing-a-backend.md](docs/writing-a-backend.md)

## S3 is opt in

**`s3` left the default features in 4.0.0, so the AWS SDK is not built
unless you ask for it.** A project that only writes to local disk no longer
compiles `aws-sdk-s3` and `aws-config`, which is the largest thing this
crate could pull in.

```toml
# Local disk only. No AWS SDK anywhere in the build.
toxi-storage = "4"

# With the S3 backend.
toxi-storage = { version = "4", features = ["s3"] }
```

Through the facade, `storage` is local disk only and `storage-s3` adds the
S3 backend. Neither is in `default`:

```toml
toxi = { version = "4", features = ["storage-s3"] }
```

Without the feature, `toxi_storage::s3` and `toxi_storage::S3Storage` do
not exist, so a missing feature is a name resolution error at the point you
use it rather than something that fails at runtime.

## The trait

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

let meta = storage.metadata("avatars/1.png").await?;
assert_eq!(meta.size, 16);

assert_eq!(storage.list("avatars").await?, vec!["avatars/1.png".to_string()]);

storage.delete("avatars/1.png").await?;
assert!(!storage.exists("avatars/1.png").await?);
# std::fs::remove_dir_all(&dir).ok();
# Ok(())
# }
```

| Method     | Returns             | Missing file                      |
|------------|---------------------|-----------------------------------|
| `put`      | `StoredFile`        | n/a, it creates one                |
| `get`      | `Bytes`             | `StorageError::NotFound`           |
| `delete`   | `()`                | `StorageError::NotFound`           |
| `exists`   | `bool`              | `Ok(false)`                        |
| `metadata` | `FileMetadata`      | `StorageError::NotFound`           |
| `list`     | `Vec<String>`       | an empty `Vec`                     |

`delete` on a file that is not there is an error, not a no-op. If you want
delete-if-present, check `exists` first or match on `NotFound`.

The `mime_type` on both `StoredFile` and `FileMetadata` for local storage
is guessed from the path's extension, never from the bytes. See
[Validating an upload](#validating-an-upload).

`StoredFile::url` is `None` from local storage, and from S3 it is set only
when the config has a `public_url`.

`Storage` is object safe, so `Arc<dyn Storage>` works and is how
`StorageManager` holds backends.

## Local disk

```rust
use toxi_storage::{LocalStorage, Storage};

# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
# let dir = std::env::temp_dir().join(format!("toxi-doc-{}", uuid::Uuid::new_v4()));
// The root is created if it is not there.
let storage = LocalStorage::new(&dir)?;

// Parent directories are created on put.
storage.put("a/b/c.txt", bytes::Bytes::from_static(b"x")).await?;
assert!(storage.exists("a/b/c.txt").await?);
# std::fs::remove_dir_all(&dir).ok();
# Ok(())
# }
```

Two things about `list`.

**It is not recursive.** It reads one directory and returns its entries,
so `list("a")` above returns `a/b`, the directory, not `a/b/c.txt`. An
empty prefix lists the root. Walk the tree yourself if you need everything.

**Entries are root-relative, with separators normalised to `/`**, so the
strings it hands back are the same ones you pass to `get` and `delete`.

A `get` reads the whole file into memory in one allocation, sized from the
file's own metadata and capped at 256 MiB of preallocation so a wrong or
hostile size does not reserve the machine.

## S3 and S3-compatible services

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

Credentials come from the AWS SDK's default chain, so environment
variables, a profile, or the instance role, the same as any other AWS tool.
Nothing here takes a key directly.

`with_endpoint` points the client at anything that speaks the S3 API:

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

Three differences from local disk to plan for:

- **`list` returns the whole prefix**, following the continuation token
  until the service stops offering one. That is one request per page, 1000
  keys at a time on AWS, and the whole listing is held in memory, so a
  prefix with a million keys under it is a million strings and a thousand
  round trips. Narrow the prefix if that is the shape of your bucket.
- **`list` takes a true prefix, not a directory.** S3 has no directories,
  so `list("avatars")` matches `avatars/1.png` and `avatars-old.png` alike.
- **`metadata().created_at` is the last modified time**, because S3 keeps
  one timestamp and a write replaces the whole object.

A missing object is `StorageError::NotFound` from `get` and `metadata` and
`Ok(false)` from `exists`, taken from the SDK's typed error rather than
from the wording of a message, so an S3-compatible service that phrases it
its own way still comes back as missing. `S3Storage::from_client` takes a
client you configured yourself, for a retry policy or a timeout this
config does not reach.

## Path safety

**Every path, on every backend and every method, is checked before
anything happens to it.** Four things are refused with
`StorageError::InvalidPath`:

```rust
use toxi_storage::{LocalStorage, Storage};

# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
# let dir = std::env::temp_dir().join(format!("toxi-doc-{}", uuid::Uuid::new_v4()));
let storage = LocalStorage::new(&dir)?;
let data = bytes::Bytes::from_static(b"x");

assert!(storage.put("", data.clone()).await.is_err(), "empty");
assert!(storage.put("/etc/passwd", data.clone()).await.is_err(), "absolute");
assert!(storage.put("../escape", data.clone()).await.is_err(), "parent dir");
assert!(storage.put("a/../../escape", data.clone()).await.is_err(), "anywhere in it");
assert!(storage.put("a\0b", data.clone()).await.is_err(), "null byte");

// A plain relative path is fine, and so is a redundant ./
assert!(storage.put("images/logo.png", data.clone()).await.is_ok());
assert!(storage.put("./images/logo.png", data).await.is_ok());
# std::fs::remove_dir_all(&dir).ok();
# Ok(())
# }
```

That stops the obvious traversal. It does not make an arbitrary
user-supplied string safe to use as a path, and there are three reasons.

**The check is lexical.** It reads the string and never touches the
filesystem, so it cannot know that a component is a symlink pointing out of
the root. A root containing `uploads/link -> /etc` makes `link/passwd` a
perfectly valid relative path that lands outside. Keep the storage root
free of symlinks you did not put there, and do not let uploads create them.

**`put` creates parent directories.** A path a caller controls is a
directory tree a caller controls, inside your root. That is usually fine
and occasionally is not, on a filesystem with a limit on directory depth or
inode count.

**A caller who picks the name picks the extension**, and the extension is
what decides the stored MIME type and what passes
[validation](#validating-an-upload).

So: **do not use a filename from a request as a storage path.** Generate
one and keep the original as metadata:

```rust
use toxi_storage::validation::generate_filename;

# fn main() {
// Whatever the browser sent, this is what you store it as.
let name = generate_filename("../../etc/passwd.PNG");
assert!(name.ends_with(".png"), "extension kept, lowercased: {name}");
assert!(!name.contains('/'), "and nothing else survives: {name}");

let no_extension = generate_filename("passwd");
assert_eq!(no_extension.len(), 36, "a bare uuid");
# }
```

`generate_filename` keeps only the extension, lowercased, and puts a v4
uuid in front of it. Prefix it with a path segment you control, never one
the user supplies:

```rust
# use toxi_storage::validation::generate_filename;
# fn main() {
# let user_id = 42;
let key = format!("avatars/{user_id}/{}", generate_filename("photo.JPG"));
assert!(key.starts_with("avatars/42/"));
# }
```

## Validating an upload

`ValidationRules` caps the size and restricts extensions and MIME types;
`FileValidator` applies them:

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

// Case does not matter, on the rule or on the name.
assert!(validator.validate("photo.PNG", &small).is_ok());

// Wrong extension.
assert!(validator.validate("payload.exe", &small).is_err());

// Too big.
let big = Bytes::from(vec![0u8; 6 * 1024 * 1024]);
assert!(validator.validate("photo.png", &big).is_err());
# }
```

Three things to know, because each one is a way to think you have checked
something you have not.

**The MIME type is guessed from the name, not from the bytes.** A payload
of anything at all called `photo.png` is `image/png` as far as this is
concerned. The rule is worth keeping, because it stops an honest mistake
and a careless attacker, but it is not a content check. If what you store
will be served back or opened by something, sniff the real type with a
crate that reads magic bytes, or re-encode the image.

**MIME rules are prefix matches.** `"image/"` allows every image type,
which is usually what you want. `"text"` allows `text/html`, which is
usually not. Write the trailing slash.

**The size check runs on bytes you are already holding.** `validate` takes
a `&Bytes`, so the upload is in memory before the cap is applied. The cap
stops you storing it; it does not stop you receiving it. Limit the request
body at the HTTP layer as well.

A missing extension is the empty string, so a rule with
`allowed_extensions` refuses a file with no extension. Rules you do not
set are not checked at all: `ValidationRules::new()` permits everything.

## Named disks

`StorageManager` holds several backends by name with one default, so local
and S3 can live side by side:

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

assert!(manager.disk("local").await.is_some());
assert!(manager.disk("nowhere").await.is_none());
# std::fs::remove_dir_all(&dir).ok();
# Ok(())
# }
```

`STORAGE` is a process-wide `StorageManager`, and `StorageFacade` is a
set of free functions over its default disk. The default disk name is
`"local"` but **no disk is registered until you register one**, so
`StorageFacade::put` before an `add_disk` is `StorageError::Other`, not a
panic and not a silent write to the current directory. Register your disks
once at startup.

## What this crate does not do

A whole file is read or written at once, in memory. There is no streaming
API, no multipart upload, no presigned URL, no range read, no copy or
rename, and no recursive list. It is for avatars, attachments and
documents rather than for video.

Those are the limits to design around, not things to work around inside
this crate: for a presigned URL or a multipart upload, reach for the AWS
SDK directly alongside it.

## Writing a backend of your own

`Storage` is public and object safe, so a backend outside this crate drops
straight into a `StorageManager` alongside the built-in ones.

Five things to match, so a caller can swap yours in without changing
anything around it:

- **Validate the path on every method, before anything else.** Not just
  `put`: a traversal in a `get` or a `delete` is as bad as one in a write.
  Reject an empty path, a null byte, anything absolute, and any `..`
  component. This crate's own check is `pub(crate)`, so copy the rules.
- **Missing is `StorageError::NotFound`** from `get`, `delete` and
  `metadata`, `Ok(false)` from `exists`, and an empty `Vec` from `list`.
- **Return paths from `list` that you would accept back.** A caller will
  feed them straight to `get`.
- **Set `mime_type` from the path**, with
  `mime_guess::from_path(path).first_or_octet_stream()`, unless your
  storage records the real one.
- **Set `url` to `None`** unless the object really is reachable at one.

[docs/writing-a-backend.md](docs/writing-a-backend.md) has a complete
working backend, useful on its own as a test double.

[Docs](https://rust-toxi.dev/docs/toxi-storage) ·
[Repo](https://github.com/toxi-rs/toxi-storage) ·
[Changelog](https://github.com/toxi-rs/toxi-storage/blob/main/CHANGELOG.md)
