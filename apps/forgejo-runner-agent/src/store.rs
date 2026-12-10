//! Registration credential store: the `RegistrationStore` trait and the `file`
//! backend.
//!
//! # Purpose
//!
//! This module owns how the agent persists and retrieves the registration
//! credential for a server. It is the only place that touches credential
//! material on disk, and the only place that derives the per-server storage
//! key.
//!
//! # Design
//!
//! `RegistrationStore` is the interface for all credential storage backends.
//! `FileStore` is the one backend implemented today; it writes one JSON file
//! per server under `<data_dir>/credentials/`, keyed by the SHA-256 hex digest
//! of the normalized server URL (trailing slashes trimmed). Saves are atomic:
//! the credential is written to a sibling temporary file (mode 0600 on Unix)
//! and renamed over the destination, so a failed save leaves any prior
//! credential intact. `keychain` is a valid `StoreKind` value but has no
//! backend yet; callers MUST fail rather than silently fall back to `file`.
//!
//! # Requirements
//!
//! - The file key MUST be `sha256(normalized server URL) + ".json"` where
//!   `normalized server URL` trims trailing slashes, so `https://x.com/` and
//!   `https://x.com` map to the same file.
//! - The stored JSON MUST be exactly `{"uuid":"<uuid>","token":"<token>"}`.
//! - The file MUST be mode 0600 on Unix after write.
//! - `save` MUST NOT leave a partially written credential file behind.
//! - The token MUST never be logged.
//!
//! # Examples
//!
//! ```rust,no_run
//! # use crate::credential::RegistrationCredential;
//! # use crate::store::{FileStore, RegistrationStore};
//! # use std::path::PathBuf;
//! let store = FileStore::new(PathBuf::from("/var/lib/forgejo-runner-agent"));
//! store.save(
//!     "https://forgejo.example.com",
//!     &RegistrationCredential { uuid: "u".into(), token: "t".into() },
//! ).expect("save credential");
//! assert!(store.is_present("https://forgejo.example.com").expect("query"));
//! ```

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use sha2::{Digest, Sha256};

use crate::credential::RegistrationCredential;

/// Normalize a server base URL by trimming trailing slashes.
///
/// `https://forgejo.example.com/` and `https://forgejo.example.com` describe
/// the same server and MUST share one credential key.
pub fn normalize_server(server: &str) -> String {
    server.trim_end_matches('/').to_string()
}

/// SHA-256 hex digest of the normalized server URL; the per-server file key.
fn server_file_key(server: &str) -> String {
    let digest = Sha256::digest(normalize_server(server).as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The credential store backend kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
    File,
    Keychain,
}

impl StoreKind {
    /// The canonical lowercase name of this store kind, as used in config and
    /// `status` output.
    pub fn as_str(self) -> &'static str {
        match self {
            StoreKind::File => "file",
            StoreKind::Keychain => "keychain",
        }
    }
}

impl FromStr for StoreKind {
    type Err = InvalidStoreKind;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "file" => Ok(StoreKind::File),
            "keychain" => Ok(StoreKind::Keychain),
            other => Err(InvalidStoreKind(other.to_string())),
        }
    }
}

/// An unrecognized store kind string.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown store kind {0:?}; expected \"file\" or \"keychain\"")]
pub struct InvalidStoreKind(pub String);

/// Errors produced by a credential store backend.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("credential store I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("credential JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Storage backend for the registration credential.
///
/// `keychain` is specified but has no implementation in this slice; callers
/// MUST fail with a clear error when it is selected.
pub trait RegistrationStore {
    fn kind(&self) -> StoreKind;

    /// Persist `credential` for `server`, replacing any prior credential for
    /// the same server. A failed save leaves the prior credential intact.
    fn save(&self, server: &str, credential: &RegistrationCredential)
        -> Result<(), StoreError>;

    /// Return the credential for `server`, or `None` when none is stored.
    fn load(&self, server: &str) -> Result<Option<RegistrationCredential>, StoreError>;

    /// Remove the credential for `server`. Returns `true` when a credential was
    /// removed and `false` when none was present.
    fn clear(&self, server: &str) -> Result<bool, StoreError>;

    /// Whether a credential is currently stored for `server`.
    fn is_present(&self, server: &str) -> Result<bool, StoreError>;
}

/// The `file` backend: one JSON file per server under
/// `<data_dir>/credentials/`.
#[derive(Debug, Clone)]
pub struct FileStore {
    data_dir: PathBuf,
}

impl FileStore {
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    fn credentials_dir(&self) -> PathBuf {
        self.data_dir.join("credentials")
    }

    fn path_for(&self, server: &str) -> PathBuf {
        self.credentials_dir()
            .join(format!("{}.json", server_file_key(server)))
    }
}

impl RegistrationStore for FileStore {
    fn kind(&self) -> StoreKind {
        StoreKind::File
    }

    fn save(
        &self,
        server: &str,
        credential: &RegistrationCredential,
    ) -> Result<(), StoreError> {
        let dir = self.credentials_dir();
        fs::create_dir_all(&dir)?;
        let key = server_file_key(server);
        let path = dir.join(format!("{key}.json"));
        let tmp = dir.join(format!("{key}.json.tmp"));
        let bytes = serde_json::to_vec(credential)?;
        fs::write(&tmp, &bytes)?;
        set_owner_only(&tmp)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    fn load(&self, server: &str) -> Result<Option<RegistrationCredential>, StoreError> {
        match fs::read(self.path_for(server)) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StoreError::Io(e)),
        }
    }

    fn clear(&self, server: &str) -> Result<bool, StoreError> {
        match fs::remove_file(self.path_for(server)) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(StoreError::Io(e)),
        }
    }

    fn is_present(&self, server: &str) -> Result<bool, StoreError> {
        match fs::metadata(self.path_for(server)) {
            Ok(meta) => Ok(meta.is_file()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(StoreError::Io(e)),
        }
    }
}

/// Restrict a file to owner read/write only (0600) on Unix; no-op elsewhere.
#[cfg(unix)]
fn set_owner_only(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn set_owner_only(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// A unique, empty temp directory removed at the end of the test.
    fn temp_dir() -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "forgejo-runner-agent-test-{}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn test_credential() -> RegistrationCredential {
        RegistrationCredential {
            uuid: "11111111-1111-1111-1111-111111111111".to_string(),
            token: "secrettoken".to_string(),
        }
    }

    #[test]
    fn write_and_read_roundtrip() {
        let dir = temp_dir();
        let store = FileStore::new(dir.clone());
        let credential = test_credential();

        store
            .save("https://forgejo.example.com", &credential)
            .expect("save");
        let loaded = store
            .load("https://forgejo.example.com")
            .expect("load")
            .expect("credential present");

        assert_eq!(loaded, credential);
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn clear_removes_file() {
        let dir = temp_dir();
        let store = FileStore::new(dir.clone());

        store
            .save("https://forgejo.example.com", &test_credential())
            .expect("save");
        assert!(store.is_present("https://forgejo.example.com").expect("present"));

        assert!(store.clear("https://forgejo.example.com").expect("clear"));
        assert!(!store.is_present("https://forgejo.example.com").expect("absent"));
        assert_eq!(store.load("https://forgejo.example.com").expect("load"), None);

        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn server_url_normalization_same_file_key() {
        assert_eq!(
            server_file_key("https://x.com/"),
            server_file_key("https://x.com")
        );
    }

    #[test]
    fn trailing_slash_variants_share_one_credential() {
        let dir = temp_dir();
        let store = FileStore::new(dir.clone());

        store
            .save("https://x.com/", &test_credential())
            .expect("save");
        assert!(store.is_present("https://x.com").expect("same file"));

        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[cfg(unix)]
    #[test]
    fn saved_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir();
        let store = FileStore::new(dir.clone());

        store
            .save("https://forgejo.example.com", &test_credential())
            .expect("save");
        let path = store.path_for("https://forgejo.example.com");
        let mode = fs::metadata(&path).expect("metadata").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        fs::remove_dir_all(&dir).expect("cleanup");
    }
}
