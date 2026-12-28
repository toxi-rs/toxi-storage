# Changelog: `toxi-storage`

Per-crate history extracted from the monolith changelog
([toxi-rs/toxi-storage](https://github.com/toxi-rs/toxi-storage/blob/main/CHANGELOG.md)),
which remains the full documentation hub.

## 4.0.0 - 2026-12-18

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
