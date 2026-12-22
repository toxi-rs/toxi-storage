//! Size, extension and MIME checks, and safe filenames.
//!
//! # The MIME check reads the name, not the bytes
//!
//! [`FileValidator`] guesses the type from the filename's extension, so a
//! payload of anything at all called `photo.png` is `image/png` as far as
//! it is concerned. The rule is worth keeping, because it stops an honest
//! mistake and a careless attacker, but it is not a content check. If what
//! you store will be served back or opened by something, sniff the real
//! type with a crate that reads magic bytes, or re-encode the image.
//!
//! # And the size check runs on bytes you already hold
//!
//! [`FileValidator::validate`] takes a `&Bytes`, so the upload is in
//! memory before the cap applies. The cap stops you storing it; it does
//! not stop you receiving it. Limit the request body at the HTTP layer
//! too.

use crate::{StorageError, Result};
use bytes::Bytes;

/// What an upload has to satisfy. Rules you do not set are not checked.
///
/// ```rust
/// use bytes::Bytes;
/// use toxi_storage::{FileValidator, ValidationRules};
///
/// # fn main() {
/// let validator = FileValidator::new(
///     ValidationRules::new()
///         .max_size(5 * 1024 * 1024)
///         .allowed_extensions(vec!["jpg".into(), "png".into()])
///         .allowed_mime_types(vec!["image/".into()]),
/// );
///
/// let data = Bytes::from_static(b"pretend this is a png");
/// assert!(validator.validate("photo.png", &data).is_ok());
/// assert!(validator.validate("photo.PNG", &data).is_ok(), "case insensitive");
/// assert!(validator.validate("payload.exe", &data).is_err());
///
/// // Nothing set, nothing checked.
/// assert!(FileValidator::new(ValidationRules::new())
///     .validate("payload.exe", &data)
///     .is_ok());
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct ValidationRules {
    /// Maximum allowed file size in bytes
    pub max_size: Option<u64>,
    /// List of allowed MIME type prefixes
    pub allowed_mime_types: Option<Vec<String>>,
    /// List of allowed file extensions (without leading dot)
    pub allowed_extensions: Option<Vec<String>>,
}

impl ValidationRules {
    /// Create empty validation rules (no restrictions)
    pub fn new() -> Self {
        Self {
            max_size: None,
            allowed_mime_types: None,
            allowed_extensions: None,
        }
    }

    /// Set the maximum allowed file size in bytes
    pub fn max_size(mut self, max_size: u64) -> Self {
        self.max_size = Some(max_size);
        self
    }

    /// Allowed MIME types, matched as **prefixes**, lowercased.
    ///
    /// `"image/"` allows every image type, which is usually what you
    /// want. `"text"` allows `text/html`, which is usually not. Write the
    /// trailing slash.
    pub fn allowed_mime_types(mut self, types: Vec<String>) -> Self {
        self.allowed_mime_types = Some(
            types
                .into_iter()
                .map(|t| t.trim().to_ascii_lowercase())
                .collect(),
        );
        self
    }

    /// Allowed extensions, lowercased, with or without a leading dot.
    ///
    /// A file with no extension is matched as the empty string, so
    /// setting this at all refuses one.
    pub fn allowed_extensions(mut self, extensions: Vec<String>) -> Self {
        self.allowed_extensions = Some(
            extensions
                .into_iter()
                .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
                .collect(),
        );
        self
    }
}

impl Default for ValidationRules {
    fn default() -> Self {
        Self::new()
    }
}

/// File validator
pub struct FileValidator {
    rules: ValidationRules,
}

impl FileValidator {
    /// Create a new file validator with the given rules
    pub fn new(rules: ValidationRules) -> Self {
        Self { rules }
    }

    /// Validate a file by filename and data against the configured rules
    pub fn validate(&self, filename: &str, data: &Bytes) -> Result<()> {
        // Validate file size
        if let Some(max_size) = self.rules.max_size {
            if data.len() as u64 > max_size {
                return Err(StorageError::Validation(
                    format!("File size {} exceeds maximum {}", data.len(), max_size)
                ));
            }
        }

        // Validate extension
        if let Some(allowed_extensions) = &self.rules.allowed_extensions {
            let extension = std::path::Path::new(filename)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");
            let extension = extension.to_ascii_lowercase();

            if !allowed_extensions.iter().any(|allowed| allowed == &extension) {
                return Err(StorageError::Validation(
                    format!("File extension '{}' not allowed", extension)
                ));
            }
        }

        // Validate MIME type
        if let Some(allowed_mime_types) = &self.rules.allowed_mime_types {
            let mime_type = mime_guess::from_path(filename)
                .first_or_octet_stream()
                .to_string()
                .to_ascii_lowercase();

            if !allowed_mime_types.iter().any(|m| mime_type.starts_with(m)) {
                return Err(StorageError::Validation(
                    format!("MIME type '{}' not allowed", mime_type)
                ));
            }
        }

        Ok(())
    }
}

/// A storage-safe filename: a v4 uuid, plus the original's extension.
///
/// **Use this rather than a filename from a request.** Only the
/// extension survives, lowercased, so nothing a caller wrote reaches a
/// path. Prefix it with a segment you control, never one they supply.
///
/// ```rust
/// use toxi_storage::validation::generate_filename;
///
/// # fn main() {
/// let name = generate_filename("../../etc/passwd.PNG");
/// assert!(name.ends_with(".png"));
/// assert!(!name.contains('/'));
///
/// assert_eq!(generate_filename("passwd").len(), 36, "a bare uuid");
///
/// # let user_id = 42;
/// let key = format!("avatars/{user_id}/{}", generate_filename("photo.JPG"));
/// assert!(key.starts_with("avatars/42/"));
/// # }
/// ```
///
/// Keep the name the caller sent as metadata if you want to show it back
/// to them; just do not let it decide where bytes land.
pub fn generate_filename(original: &str) -> String {
    let extension = std::path::Path::new(original)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");

    let uuid = uuid::Uuid::new_v4();
    
    if extension.is_empty() {
        uuid.to_string()
    } else {
        format!("{}.{}", uuid, extension.to_ascii_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::{generate_filename, FileValidator, ValidationRules};
    use bytes::Bytes;

    #[test]
    fn validator_accepts_case_insensitive_extension_and_mime() {
        let rules = ValidationRules::new()
            .allowed_extensions(vec!["JPG".to_string()])
            .allowed_mime_types(vec!["IMAGE/".to_string()]);
        let validator = FileValidator::new(rules);
        let data = Bytes::from_static(b"fake");
        assert!(validator.validate("photo.JPG", &data).is_ok());
    }

    #[test]
    fn generate_filename_preserves_extension_lowercased() {
        let name = generate_filename("avatar.PNG");
        assert!(name.ends_with(".png"));
    }
}
