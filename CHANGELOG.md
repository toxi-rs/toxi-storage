# Changelog: `toxi-storage`

Per-crate history extracted from the monolith changelog
([toxi-rs/toxi-storage](https://github.com/toxi-rs/toxi-storage/blob/main/CHANGELOG.md)),
which remains the full documentation hub.

## Unreleased

### Added

- `Storage::put_stream`, `get_stream` and `get_range`, to move big files a piece at a time and read part of a file. Your own backends get working defaults built on `put` and `get`.
- `LocalStorage` streams straight to and from disk and seeks for ranges.
- `S3Storage` uploads a big stream as a multipart upload, one part in memory at a time (`with_part_size`, 8 MiB by default), and aborts it if a part fails. Ranges use a `Range` request.
- `S3Storage::presigned_get` and `presigned_put`, for URLs a browser can download from or upload to directly.
- `Storage::copy`, `rename` and `list_recursive`. Local disk copies and renames files and walks the tree; S3 copies on the service, renames by copy and delete, and lists by directory prefix. Your own backends get defaults built on the required methods.
- `MemoryStorage`, a backend that keeps files in memory.

### Fixed

- `LocalStorage::put` waits for the write to finish before returning, so a read right after always sees the whole file.

## 4.0.0 - 2026-12-18

Local disk by default and S3 behind `s3`, with your own S3 client if you already have one.

### Added

- `Default` for `StorageManager`.
- `S3Storage::from_client`, to use an S3 client you configured yourself.

### Fixed

- `S3Storage::list` returns every key under the prefix, not just the first page.
- `S3Storage` reports a missing object as `NotFound` from `get` and `metadata`, and `exists` returns `Ok(false)`.
- `S3Storage::metadata` fills `created_at` with the object's last modified time.

### Changed

- **Breaking:** `s3` is no longer a default feature. Add `features = ["s3"]` to use S3.
- The minimum supported Rust version is now 1.89. The optional `s3` feature needs Rust 1.94.1, because the AWS SDK requires it.

## 3.1.1 - 2026-09-28

- **toxi-storage** (`3.1.1`): file reads preallocate from metadata
  instead of growing the buffer geometrically.
