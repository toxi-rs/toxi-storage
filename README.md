# toxi-storage

One `Storage` trait over local disk and S3: put, get, delete, exists,
metadata, list. Swap the backend without touching the code that uploads.

```toml
[dependencies]
toxi-storage = "4"
```

S3 left the default features in 4.0.0, so the AWS SDK is only built if you
ask for it:

```toml
toxi-storage = { version = "4", features = ["s3"] }
```

Through the facade, `storage` is local disk only and `storage-s3` adds the
S3 backend. Neither is in `default`.

```rust
use bytes::Bytes;
use toxi_storage::{LocalStorage, Storage};

let storage = LocalStorage::new("uploads")?;
storage.put("a.png", Bytes::from_static(b"data")).await?;
let file = storage.get("a.png").await?;
```

Paths are relative to the storage root and are checked: an absolute path, a
`..` component or a null byte is refused rather than escaping the root.

`FileValidator` and `ValidationRules` cap size and restrict extensions and
MIME types before you store anything. `StorageManager` holds several named
disks with one default, so `local` and `s3` can live side by side.

A whole file is read or written at once. There is no streaming API, no
multipart upload, no presigned URL and no range read, so this is for avatars
and documents rather than for video.

[Docs](https://rust-toxi.dev/docs/toxi-storage) ·
[Repo](https://github.com/toxi-rs/toxi-storage) ·
[Changelog](https://github.com/toxi-rs/toxi-storage/blob/main/CHANGELOG.md)
