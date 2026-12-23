# Changelog: `toxi-storage`

Per-crate history extracted from the monolith changelog
([toxi-rs/toxi-storage](https://github.com/toxi-rs/toxi-storage/blob/main/CHANGELOG.md)),
which remains the full documentation hub.

## 4.0.0 - 2026-12-18

### Added

- `Default` for `StorageManager`.
- `S3Storage::from_client`, for a client configured elsewhere: a retry policy, a timeout, a credentials provider of your own.

### Fixed

- `S3Storage::list` issued one `ListObjectsV2` with no continuation token and returned what fitted in a single response, with no error and nothing to say anything had been left out. A prefix of 1001 objects came back as 1000, so a caller iterating a bucket to delete, migrate or count silently missed everything past the first page. It now follows the token until the listing is complete: 1001 keys over two requests, 5 keys over three pages, one request still for a prefix that fits in one.
- `S3Storage` told a missing object from any other failure by looking for `NotFound` and `NoSuchKey` in the error text. `SdkError` renders as `service error` with the code nowhere in it, so the match could not fire: a `get` or `metadata` of a key that was not there came back as `StorageError::S3`, and `exists` returned an error rather than `Ok(false)`. All three now read the SDK's typed error, which also means an S3-compatible service that words its message differently is still recognised.
- `S3Storage::metadata` left `created_at` empty. It now carries the object's last modified time, the only timestamp S3 keeps, which is also when the object now at that key came into being.

### Changed

- **Breaking:** `s3` is no longer a default feature, so the AWS SDK is not built unless asked. Add `features = ["s3"]`.

## 3.1.1 - 2026-09-28

- **toxi-storage** (`3.1.1`): file reads preallocate from metadata
  instead of growing the buffer geometrically.
