# Changelog: `toxi-storage`

Per-crate history extracted from the monolith changelog
([toxi-rs/toxi-storage](https://github.com/toxi-rs/toxi-storage/blob/main/CHANGELOG.md)),
which remains the full documentation hub.

## 4.0.0 - 2026-12-18

### Added

- `Default` for `StorageManager`.

### Changed

- **Breaking:** `s3` is no longer a default feature, so the AWS SDK is not built unless asked. Add `features = ["s3"]`.

## 3.1.1 - 2026-09-28

- **toxi-storage** (`3.1.1`): file reads preallocate from metadata
  instead of growing the buffer geometrically.
