//! The trait defaults for copy, rename and list_recursive, written against
//! the six required methods so any backend has them.

use std::collections::HashSet;

use crate::{validate_storage_path, Result, Storage, StoredFile};

pub(crate) async fn copy<S: Storage + ?Sized>(s: &S, from: &str, to: &str) -> Result<StoredFile> {
    validate_storage_path(from)?;
    validate_storage_path(to)?;
    let data = s.get(from).await?;
    s.put(to, data).await
}

pub(crate) async fn rename<S: Storage + ?Sized>(s: &S, from: &str, to: &str) -> Result<StoredFile> {
    validate_storage_path(from)?;
    validate_storage_path(to)?;
    let stored = s.copy(from, to).await?;
    if from != to {
        s.delete(from).await?;
    }
    Ok(stored)
}

/// Whether `path` sits under the directory `prefix` (an empty prefix is
/// the root).
pub(crate) fn under(prefix: &str, path: &str) -> bool {
    let prefix = prefix.trim_end_matches('/');
    prefix.is_empty()
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Walk with `list`, treating an entry `exists` says no to as a directory.
/// A backend whose `list` is already a key prefix returns files only, so
/// this costs one `exists` per file and no extra walking.
pub(crate) async fn list_recursive<S: Storage + ?Sized>(s: &S, prefix: &str) -> Result<Vec<String>> {
    if !prefix.is_empty() {
        validate_storage_path(prefix)?;
    }
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut pending = vec![prefix.trim_end_matches('/').to_string()];
    while let Some(dir) = pending.pop() {
        for entry in s.list(&dir).await? {
            if !under(prefix, &entry) || !seen.insert(entry.clone()) {
                continue;
            }
            if s.exists(&entry).await? {
                files.push(entry);
            } else {
                pending.push(entry);
            }
        }
    }
    files.sort();
    Ok(files)
}
