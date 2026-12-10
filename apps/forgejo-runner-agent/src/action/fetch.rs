//! Fetch a remote action into the durable cache (or resolve a local path).
//!
//! # Purpose
//!
//! This module owns getting action code onto disk: remote actions are git
//! cloned into `data_dir/actions/<sha256(url + "\0" + ref)>` and reused across
//! jobs; local `./path` actions are just the workspace-joined path (no fetch);
//! Docker image references have nothing to fetch.
//!
//! # Design
//!
//! [`prepare`] maps an [`ActionRef`] to a [`Prepared`]: a local action
//! directory for repository/local actions, or a Docker image for
//! `docker://…`. The cache key is the SHA-256 hex of `url + "\0" + ref`, so the
//! same source at the same ref always lands in the same directory. When the
//! cache directory already holds `action.yml`/`action.yaml` it is reused; else
//! host git clones into a sibling temp directory (a shallow `--depth 1
//! --branch REF` clone, retried as a full clone plus `checkout` for commit
//! refs) and renames it into place. OS temp is only ever a staging area, never
//! the cache.
//!
//! # Requirements
//!
//! - The cache directory MUST be `{data_dir}/actions/{sha256(url + "\0" + ref)}`
//!   in lowercase hex.
//! - A cached directory with a manifest MUST be reused without re-cloning.
//! - Remote actions MUST require host `git`; a missing git MUST fail clearly.
//! - Local actions MUST NOT fetch: the path is `workspace.join(relative)`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha2::{Digest, Sha256};

use super::{hex, ActionError};
use crate::action::ActionRef;
use crate::shell;

/// A prepared action: a local directory holding `action.yml`, or a Docker
/// image reference that needs no fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prepared {
    /// A directory containing `action.yml`/`action.yaml` (repository or local).
    Action { dir: PathBuf },
    /// A Docker image reference (`docker://…`); no fetch and no manifest.
    DockerImage { image: String },
}

/// The cache key for a remote action: hex SHA-256 of `url + "\0" + ref`.
pub fn cache_key(url: &str, ref_name: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    hasher.update(b"\0");
    hasher.update(ref_name.as_bytes());
    hex(&hasher.finalize())
}

/// The cache directory for a remote action.
pub fn cache_dir(data_dir: &Path, url: &str, ref_name: &str) -> PathBuf {
    data_dir.join("actions").join(cache_key(url, ref_name))
}

/// Resolve an [`ActionRef`] to a [`Prepared`].
pub fn prepare(
    reference: &ActionRef,
    data_dir: &Path,
    workspace: &Path,
) -> Result<Prepared, ActionError> {
    match reference {
        ActionRef::Local { path } => Ok(Prepared::Action {
            dir: workspace.join(path),
        }),
        ActionRef::DockerImage { image } => Ok(Prepared::DockerImage {
            image: image.clone(),
        }),
        ActionRef::Repository { url, ref_name } => {
            let dir = cache_dir(data_dir, url, ref_name);
            if has_manifest(&dir) {
                return Ok(Prepared::Action { dir });
            }
            fetch_repo(url, ref_name, &dir)?;
            Ok(Prepared::Action { dir })
        }
    }
}

/// Whether `dir` already holds an `action.yml` or `action.yaml`.
fn has_manifest(dir: &Path) -> bool {
    dir.join("action.yml").is_file() || dir.join("action.yaml").is_file()
}

/// Clone a remote action into `dest` (via a sibling temp dir, then rename).
fn fetch_repo(url: &str, ref_name: &str, dest: &Path) -> Result<(), ActionError> {
    if !shell::on_path("git") {
        return Err(ActionError::GitMissing);
    }

    let parent = dest
        .parent()
        .ok_or_else(|| ActionError::Io(std::io::Error::other("action cache dir has no parent")))?;
    std::fs::create_dir_all(parent)?;

    // Stage the clone in a sibling temp dir, then rename into the cache so a
    // failed clone never leaves a half-populated cache directory behind.
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "action".to_string());
    let tmp = parent.join(format!(".tmp-{name}"));
    let _ = std::fs::remove_dir_all(&tmp);

    let fetch_result = shallow_clone(url, ref_name, &tmp).or_else(|shallow_err| {
        let _ = std::fs::remove_dir_all(&tmp);
        full_clone(url, ref_name, &tmp).map_err(|_full_err| {
            // Surface the shallow clone's stderr: it is the most useful
            // diagnostic for the common "bad ref" case.
            shallow_err
        })
    });

    if let Err(message) = fetch_result {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(ActionError::Fetch {
            url: url.to_string(),
            ref_name: ref_name.to_string(),
            message,
        });
    }

    // Replace any stale (manifest-less) cache directory, then promote the clone.
    let _ = std::fs::remove_dir_all(dest);
    std::fs::rename(&tmp, dest).map_err(|err| ActionError::Fetch {
        url: url.to_string(),
        ref_name: ref_name.to_string(),
        message: err.to_string(),
    })
}

/// `git clone --depth 1 --branch REF URL DEST` (ref as branch/tag).
fn shallow_clone(url: &str, ref_name: &str, dest: &Path) -> Result<(), String> {
    let output = Command::new("git")
        .arg("clone")
        .arg("--depth")
        .arg("1")
        .arg("--branch")
        .arg(ref_name)
        .arg(url)
        .arg(dest)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| err.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

/// Full clone then `checkout REF` (handles commit-SHA refs).
fn full_clone(url: &str, ref_name: &str, dest: &Path) -> Result<(), String> {
    let clone = Command::new("git")
        .arg("clone")
        .arg(url)
        .arg(dest)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| err.to_string())?;
    if !clone.status.success() {
        return Err(String::from_utf8_lossy(&clone.stderr).trim().to_string());
    }
    let checkout = Command::new("git")
        .arg("-C")
        .arg(dest)
        .arg("checkout")
        .arg(ref_name)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| err.to_string())?;
    if checkout.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&checkout.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_key_is_stable() {
        assert_eq!(cache_key("a", "b"), cache_key("a", "b"));
    }

    #[test]
    fn cache_key_differs_by_url_and_ref() {
        assert_ne!(cache_key("a", "b"), cache_key("a", "c"));
        assert_ne!(cache_key("a", "b"), cache_key("x", "b"));
    }

    #[test]
    fn cache_key_is_hex_sha256_of_url_nul_ref() {
        let mut hasher = Sha256::new();
        hasher.update(b"https://x/owner/repo");
        hasher.update(b"\0");
        hasher.update(b"v1");
        assert_eq!(cache_key("https://x/owner/repo", "v1"), hex(&hasher.finalize()));
    }

    #[test]
    fn cache_dir_is_under_actions() {
        let dir = cache_dir(Path::new("/data"), "https://x/o/r", "v1");
        assert_eq!(dir.parent(), Some(Path::new("/data/actions")));
    }

    #[test]
    fn prepare_local_joins_workspace() {
        let prepared = prepare(
            &ActionRef::Local {
                path: PathBuf::from("./actions/checkout"),
            },
            Path::new("/data"),
            Path::new("/ws"),
        )
        .expect("prepare");
        assert_eq!(
            prepared,
            Prepared::Action {
                dir: PathBuf::from("/ws/actions/checkout"),
            }
        );
    }

    #[test]
    fn prepare_docker_image_needs_no_fetch() {
        let prepared = prepare(
            &ActionRef::DockerImage {
                image: "alpine:3".to_string(),
            },
            Path::new("/data"),
            Path::new("/ws"),
        )
        .expect("prepare");
        assert_eq!(
            prepared,
            Prepared::DockerImage {
                image: "alpine:3".to_string(),
            }
        );
    }

    /// Fetch a real local git repository via `file://` and assert the cache is
    /// populated. Requires git on PATH and is opt-in (`FORGEJO_RUNNER_AGENT_ACTION_FETCH_TEST=1`),
    /// mirroring the keychain-store test gating: the default gate must not
    /// depend on host git.
    #[test]
    fn fetch_local_git_repository_when_enabled() {
        if std::env::var("FORGEJO_RUNNER_AGENT_ACTION_FETCH_TEST").as_deref() != Ok("1") {
            return;
        }

        let base = std::env::temp_dir().join(format!(
            "forgejo-runner-agent-fetch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).expect("temp dir");

        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        std::fs::write(repo.join("action.yml"), "name: local\nruns:\n  using: composite\n  steps: []\n")
            .expect("action.yml");
        let steps: &[&[&str]] = &[
            &["init", "-q", "-b", "main"],
            &["config", "user.email", "a@b.c"],
            &["config", "user.name", "test"],
            &["add", "action.yml"],
            &["commit", "-q", "-m", "init"],
        ];
        for args in steps {
            let status = Command::new("git")
                .args(*args)
                .current_dir(&repo)
                .status()
                .expect("run git");
            assert!(status.success(), "git {args:?} failed");
        }

        let url = format!("file://{}", repo.display());
        let prepared = prepare(
            &ActionRef::Repository {
                url: url.clone(),
                ref_name: "main".to_string(),
            },
            &base.join("data"),
            &base.join("ws"),
        )
        .expect("prepare");

        let Prepared::Action { dir } = prepared else {
            panic!("expected a prepared action directory");
        };
        assert!(dir.join("action.yml").is_file(), "manifest cached");

        let _ = std::fs::remove_dir_all(&base);
    }
}
