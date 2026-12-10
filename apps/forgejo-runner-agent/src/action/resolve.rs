//! Parse a `uses:` string into an [`ActionRef`].
//!
//! # Purpose
//!
//! This module owns the one place that turns the free-form `uses:` value into
//! a typed reference the rest of the pipeline can act on. Every other stage
//! (fetch, manifest, runner) works from an [`ActionRef`], never re-parses the
//! raw string.
//!
//! # Design
//!
//! [`resolve`] matches the four reference forms in order:
//!
//! - `docker://IMAGE` → [`ActionRef::DockerImage`] (no git fetch).
//! - `./path` or `.\path` → [`ActionRef::Local`] (relative to the workspace).
//! - `http(s)://...@ref` → [`ActionRef::Repository`] at that URL and ref.
//! - `owner/repo@ref` → [`ActionRef::Repository`] with the URL expanded against
//!   the configured `default_actions_url`.
//!
//! The ref is the part after the **last** `@`; when no `@` is present the ref
//! defaults to `main`. SSH git URLs and userinfo-bearing URLs are not part of
//! this slice's supported set.
//!
//! # Requirements
//!
//! - `owner/repo@ref` MUST expand to `{default_actions_url}/owner/repo` with
//!   the base URL's trailing slash trimmed.
//! - `./path` MUST be relative to the workspace, never resolved against the
//!   process cwd.
//! - A missing ref MUST default to `main`.
//! - An empty or unrecognized `uses:` value MUST fail with a clear error.

use std::path::PathBuf;

use super::ActionError;

/// A parsed action reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionRef {
    /// A remote git action: URL plus branch/tag/commit ref.
    Repository {
        url: String,
        ref_name: String,
    },
    /// A local action directory relative to the job workspace.
    Local { path: PathBuf },
    /// A Docker image reference (`docker://IMAGE`).
    DockerImage { image: String },
}

/// Parse a `uses:` value into an [`ActionRef`].
pub fn resolve(uses: &str, default_actions_url: &str) -> Result<ActionRef, ActionError> {
    let uses = uses.trim();
    if uses.is_empty() {
        return Err(ActionError::Resolve {
            uses: uses.to_string(),
            reason: "uses: value is empty".to_string(),
        });
    }

    if let Some(image) = uses.strip_prefix("docker://") {
        if image.is_empty() {
            return Err(ActionError::Resolve {
                uses: uses.to_string(),
                reason: "docker:// requires an image name".to_string(),
            });
        }
        return Ok(ActionRef::DockerImage {
            image: image.to_string(),
        });
    }

    if uses.starts_with("./") || uses.starts_with(".\\") {
        return Ok(ActionRef::Local {
            path: PathBuf::from(uses),
        });
    }

    if uses.starts_with("http://") || uses.starts_with("https://") {
        let (url, ref_name) = split_ref(uses);
        return Ok(ActionRef::Repository {
            url: url.to_string(),
            ref_name,
        });
    }

    if uses.contains('/') {
        let (repo, ref_name) = split_ref(uses);
        let base = default_actions_url.trim_end_matches('/');
        let url = format!("{base}/{repo}");
        return Ok(ActionRef::Repository { url, ref_name });
    }

    Err(ActionError::Resolve {
        uses: uses.to_string(),
        reason: "expected docker://, ./path, owner/repo@ref, or an http(s) git URL".to_string(),
    })
}

/// Split the ref off the last `@`; no `@` means ref `main`.
fn split_ref(uses: &str) -> (&str, String) {
    match uses.rfind('@') {
        Some(at) => {
            let (head, tail) = uses.split_at(at);
            let ref_name = &tail[1..];
            if ref_name.is_empty() {
                (head, "main".to_string())
            } else {
                (head, ref_name.to_string())
            }
        }
        None => (uses, "main".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_owner_repo_at_ref_against_default_url() {
        let resolved = resolve("owner/repo@v1", "https://data.example.com").expect("resolve");
        assert_eq!(
            resolved,
            ActionRef::Repository {
                url: "https://data.example.com/owner/repo".to_string(),
                ref_name: "v1".to_string(),
            }
        );
    }

    #[test]
    fn default_url_trailing_slash_is_trimmed() {
        let resolved = resolve("owner/repo@v1", "https://data.example.com/").expect("resolve");
        assert_eq!(
            resolved,
            ActionRef::Repository {
                url: "https://data.example.com/owner/repo".to_string(),
                ref_name: "v1".to_string(),
            }
        );
    }

    #[test]
    fn owner_repo_without_ref_defaults_to_main() {
        let resolved = resolve("owner/repo", "https://data.example.com").expect("resolve");
        assert_eq!(
            resolved,
            ActionRef::Repository {
                url: "https://data.example.com/owner/repo".to_string(),
                ref_name: "main".to_string(),
            }
        );
    }

    #[test]
    fn resolves_absolute_url_at_ref() {
        let resolved =
            resolve("https://code.example.com/owner/repo@v2", "https://data.example.com")
                .expect("resolve");
        assert_eq!(
            resolved,
            ActionRef::Repository {
                url: "https://code.example.com/owner/repo".to_string(),
                ref_name: "v2".to_string(),
            }
        );
    }

    #[test]
    fn url_without_ref_defaults_to_main() {
        let resolved = resolve("http://code.example.com/owner/repo", "ignored").expect("resolve");
        assert_eq!(
            resolved,
            ActionRef::Repository {
                url: "http://code.example.com/owner/repo".to_string(),
                ref_name: "main".to_string(),
            }
        );
    }

    #[test]
    fn resolves_local_path() {
        assert_eq!(
            resolve("./actions/checkout", "ignored").expect("resolve"),
            ActionRef::Local {
                path: PathBuf::from("./actions/checkout"),
            }
        );
        assert_eq!(
            resolve(".\\actions\\checkout", "ignored").expect("resolve"),
            ActionRef::Local {
                path: PathBuf::from(".\\actions\\checkout"),
            }
        );
    }

    #[test]
    fn resolves_docker_image() {
        assert_eq!(
            resolve("docker://alpine:3", "ignored").expect("resolve"),
            ActionRef::DockerImage {
                image: "alpine:3".to_string(),
            }
        );
    }

    #[test]
    fn rejects_empty_and_unrecognized() {
        assert!(resolve("", "ignored").is_err());
        assert!(resolve("   ", "ignored").is_err());
        assert!(resolve("docker://", "ignored").is_err());
        assert!(resolve("no-such-form", "ignored").is_err());
    }

    #[test]
    fn splits_ref_on_last_at() {
        assert_eq!(split_ref("a@b@c"), ("a@b", "c".to_string()));
        assert_eq!(split_ref("a@"), ("a", "main".to_string()));
        assert_eq!(split_ref("plain"), ("plain", "main".to_string()));
    }
}
