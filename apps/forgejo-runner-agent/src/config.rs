//! Install configuration loading (TOML).
//!
//! # Purpose
//!
//! This module owns reading and interpreting the operator's install
//! configuration file: the Forgejo server base URL, the data directory for the
//! `file` credential store, the credential store kind, the runner labels the
//! agent declares, and the agent version it reports.
//!
//! # Design
//!
//! The config file is TOML deserialized with serde. `data_dir` is required for
//! every credential command; `server` is required for `clear`, `status`,
//! `reveal-token`, and `one-job` (which use the configured server), and
//! optional for `bind` (which takes the server from its `--server` flag).
//! `store` is optional and defaults to `file`. `labels` is optional at the
//! schema level but required and non-empty for `one-job`; `version` is optional
//! and defaults to the compiled-in crate version (`env!("CARGO_PKG_VERSION")`).
//! The server URL is normalized by trimming trailing slashes before use. Store
//! kind parsing is delegated to the store module so there is one canonical set
//! of kind names.
//!
//! # Requirements
//!
//! - The schema MUST be `server`, `data_dir`, optional `store`, optional
//!   `labels` (a list of strings), and optional `version`.
//! - `data_dir` MUST be a string path; `server` MUST be a string URL; `store`
//!   MUST be `"file"` or `"keychain"` when present; `labels` MUST be a list of
//!   strings when present; `version` MUST be a string when present.
//! - `one-job` MUST reject a config whose `labels` are missing or empty.
//! - Loading a missing or unparsable file MUST produce an error the caller maps
//!   to exit code 2 (usage).
//!
//! # Examples
//!
//! ```toml
//! server = "https://forgejo.example.com"
//! data_dir = "/path/to/data"
//! store = "file"
//! labels = ["windows", "amd64"]
//! # version = "0.1.0"
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::store::{normalize_server, StoreKind};

/// The parsed install configuration.
#[derive(Debug, Deserialize)]
pub struct Config {
    /// Forgejo server base URL. Required for `clear`/`status`/`reveal-token`
    /// and `one-job`.
    #[serde(default)]
    server: Option<String>,

    /// Directory for the `file` credential store.
    data_dir: PathBuf,

    /// Credential store kind: `"file"` (default) or `"keychain"`.
    #[serde(default)]
    store: Option<String>,

    /// Runner labels the agent declares. Required and non-empty for `one-job`.
    #[serde(default)]
    labels: Option<Vec<String>>,

    /// Agent version reported in `Declare`. Defaults to the crate version.
    #[serde(default)]
    version: Option<String>,
}

/// Errors reading or interpreting the install configuration.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read config file {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid config file {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("config file is missing required key `server`")]
    MissingServer,
    #[error("config file is missing required key `labels`")]
    MissingLabels,
    #[error("invalid store kind: {0}")]
    InvalidStore(#[from] crate::store::InvalidStoreKind),
}

impl Config {
    /// The server base URL, normalized by trimming trailing slashes.
    ///
    /// Errors when the config omits `server`.
    pub fn server(&self) -> Result<String, ConfigError> {
        match &self.server {
            Some(server) => Ok(normalize_server(server)),
            None => Err(ConfigError::MissingServer),
        }
    }

    /// The credential store kind, defaulting to `file`.
    pub fn store_kind(&self) -> Result<StoreKind, ConfigError> {
        match &self.store {
            None => Ok(StoreKind::File),
            Some(kind) => Ok(kind.parse()?),
        }
    }

    /// The runner labels the agent declares to Forgejo.
    ///
    /// Errors when the config omits `labels`; callers validate that the
    /// returned slice is non-empty for modes that require labels.
    pub fn labels(&self) -> Result<&[String], ConfigError> {
        match &self.labels {
            Some(labels) => Ok(labels),
            None => Err(ConfigError::MissingLabels),
        }
    }

    /// The agent version reported in `Declare`, defaulting to the crate
    /// version.
    pub fn version(&self) -> &str {
        self.version
            .as_deref()
            .unwrap_or(env!("CARGO_PKG_VERSION"))
    }

    /// The data directory for the `file` credential store.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}

/// Load and interpret the install configuration at `path`.
pub fn load(path: &Path) -> Result<Config, ConfigError> {
    let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    toml::from_str(&text).map_err(|source| ConfigError::Parse {
        path: path.to_path_buf(),
        source,
    })
}
