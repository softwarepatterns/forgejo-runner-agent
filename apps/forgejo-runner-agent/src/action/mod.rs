//! Host actions (`uses:`): resolve, fetch, read `action.yml`, dispatch.
//!
//! # Purpose
//!
//! This module owns turning a workflow step's `uses:` value into a running
//! action on the trusted host: parse the reference, fetch action code into a
//! durable cache under `data_dir`, read the action's `action.yml`, and dispatch
//! by `runs.using` (composite | node | docker). It is the only place that
//! understands action references, the action cache layout, and the action
//! manifest format.
//!
//! # Design
//!
//! One pipeline, three public entry points plus the runner:
//!
//! - [`resolve`] — `uses:` string → [`ActionRef`] (repository, local path, or
//!   Docker image).
//! - [`prepare`] — [`ActionRef`] → [`Prepared`] (a local action directory after
//!   git fetch/cache, or a Docker image with no fetch).
//! - [`run_action`] — the full pipeline to an [`ActionOutcome`]: composite
//!   actions return their nested steps to the job engine; node/docker actions
//!   are executed on the host and return success/failure.
//!
//! Extension is a new match arm, not a new subsystem: a new action kind means a
//! new [`ActionRef`] variant, a new `runs.using` arm in [`classify`], and a
//! small runner function — never another product.
//!
//! # Requirements
//!
//! - Remote actions MUST be fetched with host git into `data_dir/actions/`
//!   (durable cache); local `./` actions MUST NOT fetch.
//! - A missing manifest, a failed fetch, an unsupported `runs.using`, or a
//!   missing required host tool MUST fail the step clearly, never silently
//!   skip.
//! - Composite action nesting MUST be finite: at most [`MAX_COMPOSITE_DEPTH`]
//!   enclosing composite actions.
//!
//! # Examples
//!
//! ```rust,no_run
//! # use std::collections::HashMap;
//! # use std::path::Path;
//! # use std::sync::atomic::AtomicBool;
//! # use crate::action::{run_action, ActionContext};
//! # fn example() {
//! let with = HashMap::new();
//! let env = HashMap::new();
//! let ctx = ActionContext {
//!     with: &with,
//!     env: &env,
//!     workspace: Path::new("/ws"),
//!     data_dir: Path::new("/var/lib/forgejo-runner-agent"),
//!     default_actions_url: "https://data.forgejo.org",
//! };
//! let shutdown = AtomicBool::new(false);
//! let _ = run_action("actions/checkout@v4", &ctx, &mut |_line| {}, &shutdown);
//! # }
//! ```

mod fetch;
mod manifest;
mod resolve;
mod runner;

// The module's public contract (LOCKED layout): `resolve`, `prepare`,
// `run_action`. `run_action` and its types are consumed by `job.rs`; the rest
// are the pipeline's public surface, exercised by sealed-file tests in their
// own modules, so the binary does not reference every re-export yet.
#[allow(unused_imports)]
pub use {
    fetch::{prepare, Prepared},
    manifest::{load_manifest, resolve_inputs, Manifest},
    resolve::{resolve, ActionRef},
    runner::{run_action, ActionContext, ActionError, ActionOutcome},
};

/// Maximum number of enclosing composite actions a step may run under. The
/// outermost `uses:` step runs at depth 0; each composite expansion increments
/// depth. `depth_exceeded` fails the step once this bound is reached.
pub const MAX_COMPOSITE_DEPTH: usize = 5;

/// Whether running a composite action at `depth` would exceed the nesting
/// bound. `depth` is the number of enclosing composite actions (0 at the top
/// level).
pub fn depth_exceeded(depth: usize) -> bool {
    depth >= MAX_COMPOSITE_DEPTH
}

/// Lowercase hex of a byte slice; the action cache key and Docker image tags
/// are hex SHA-256 digests.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_allows_up_to_the_bound() {
        assert!(!depth_exceeded(0));
        assert!(!depth_exceeded(4));
        assert!(depth_exceeded(MAX_COMPOSITE_DEPTH));
        assert!(depth_exceeded(MAX_COMPOSITE_DEPTH + 1));
    }

    #[test]
    fn hex_formats_lowercase() {
        assert_eq!(hex(&[0x00, 0x0a, 0xff]), "000aff");
    }
}
