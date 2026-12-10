//! Registration credential: the runner `uuid` and `token` from Forgejo
//! registration.
//!
//! # Purpose
//!
//! This module owns the single durable Forgejo authentication material the
//! agent stores: the runner registration credential. Every other kind of
//! Forgejo identity (user PAT, job token, OS account) is deliberately absent
//! here because none of them is the agent's registration auth.
//!
//! # Design
//!
//! `RegistrationCredential` is a plain, serializable value object with exactly
//! two fields: `uuid` and `token`. It is JSON-serialized by the credential
//! store as `{"uuid":"<uuid>","token":"<token>"}` and never printed to logs.
//! There is no validation of uuid or token format here: the operator supplies
//! the exact values Forgejo issued.
//!
//! # Requirements
//!
//! - Stored material MUST include both `uuid` and `token`; a bare token without
//!   its uuid is not a valid credential.
//! - The token MUST never be written to stdout except by the explicit
//!   `reveal-token` command, and MUST never be logged.
//!
//! # Examples
//!
//! ```rust
//! # use crate::credential::RegistrationCredential;
//! let credential = RegistrationCredential {
//!     uuid: "11111111-1111-1111-1111-111111111111".to_string(),
//!     token: "secrettoken".to_string(),
//! };
//! assert_eq!(credential.uuid, "11111111-1111-1111-1111-111111111111");
//! ```

use serde::{Deserialize, Serialize};

/// The runner registration credential bound into an install: the `uuid` and
/// `token` Forgejo issued when the runner was registered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistrationCredential {
    pub uuid: String,
    pub token: String,
}
