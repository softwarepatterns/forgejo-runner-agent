//! Read an action's `action.yml` / `action.yaml` manifest.
//!
//! # Purpose
//!
//! This module owns the action metadata contract: the `name`, the declared
//! `inputs` (with defaults and `required`), and the `runs` block that selects
//! how the action executes. It is the only place that parses `action.yml` and
//! resolves `with:` inputs against declared defaults.
//!
//! # Design
//!
//! [`Manifest`], [`Input`], and [`Runs`] deserialize the YAML with serde;
//! unknown fields are ignored so action authors can add keys without breaking
//! the agent. [`load_manifest`] prefers `action.yml` and falls back to
//! `action.yaml`. [`resolve_inputs`] merges interpolated `with:` values over
//! declared defaults: a provided `with:` value wins, then the default, then an
//! empty string — unless the input is `required` and absent, which fails.
//!
//! # Requirements
//!
//! - The manifest MUST be read from `action.yml` or `action.yaml` in the action
//!   root.
//! - A missing manifest MUST fail clearly, never be treated as a no-op action.
//! - `required` inputs with no `with:` value and no default MUST fail the step.

use std::collections::HashMap;
use std::path::Path;

use serde::Deserialize;

use super::ActionError;
use crate::step::{scalar_string, Step};

/// An action's `action.yml` metadata.
#[derive(Debug, Deserialize)]
pub struct Manifest {
    /// Action display name. Parsed for completeness; not consumed by this
    /// slice's runner.
    #[serde(default)]
    #[allow(dead_code)]
    pub name: Option<String>,
    #[serde(default)]
    pub inputs: HashMap<String, Input>,
    pub runs: Runs,
}

/// One declared action input.
#[derive(Debug, Deserialize)]
pub struct Input {
    /// Human description. Parsed for completeness; not consumed by this slice.
    #[serde(default)]
    #[allow(dead_code)]
    pub description: Option<String>,
    #[serde(default)]
    pub default: Option<serde_yaml::Value>,
    #[serde(default)]
    pub required: bool,
}

/// The `runs` block: how the action executes.
#[derive(Debug, Deserialize)]
pub struct Runs {
    pub using: String,
    /// `node` actions: the JS entry point, relative to the action root.
    #[serde(default)]
    pub main: Option<String>,
    /// `docker` actions: a Dockerfile path (or `docker://image`).
    #[serde(default)]
    pub image: Option<String>,
    /// `composite` actions: nested steps run by the job engine.
    #[serde(default)]
    pub steps: Vec<Step>,
}

/// Load the manifest from an action directory.
pub fn load_manifest(dir: &Path) -> Result<Manifest, ActionError> {
    for name in ["action.yml", "action.yaml"] {
        let path = dir.join(name);
        if path.is_file() {
            let text = std::fs::read_to_string(&path).map_err(|err| ActionError::Manifest {
                path: path.clone(),
                message: err.to_string(),
            })?;
            return serde_yaml::from_str(&text).map_err(|err| ActionError::Manifest {
                path,
                message: err.to_string(),
            });
        }
    }
    Err(ActionError::Manifest {
        path: dir.to_path_buf(),
        message: "no action.yml or action.yaml".to_string(),
    })
}

/// Resolve declared inputs against interpolated `with:` values.
///
/// A `with:` value wins; otherwise the default; otherwise empty — unless the
/// input is `required`, in which case absence is an error.
pub fn resolve_inputs(
    inputs: &HashMap<String, Input>,
    with: &HashMap<String, String>,
) -> Result<HashMap<String, String>, ActionError> {
    let mut resolved = HashMap::new();
    for (name, spec) in inputs {
        let value = if let Some(value) = with.get(name) {
            value.clone()
        } else if let Some(default) = &spec.default {
            scalar_string(default)
        } else if spec.required {
            return Err(ActionError::MissingInput(name.clone()));
        } else {
            String::new()
        };
        resolved.insert(name.clone(), value);
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPOSITE: &str = "\
name: Composite fixture
inputs:
  ref:
    description: Which ref
    default: main
  token:
    required: true
runs:
  using: composite
  steps:
    - run: echo hello
      shell: bash
    - uses: ./nested
      with:
        ref: ${{ inputs.ref }}
";

    const NODE: &str = "\
name: Node fixture
runs:
  using: node20
  main: dist/index.js
";

    #[test]
    fn parses_composite_manifest_with_inputs_and_steps() {
        let manifest: Manifest = serde_yaml::from_str(COMPOSITE).expect("parse");
        assert_eq!(manifest.name.as_deref(), Some("Composite fixture"));
        assert_eq!(manifest.runs.using, "composite");
        assert_eq!(manifest.runs.steps.len(), 2);
        assert_eq!(manifest.runs.steps[0].run(), Some("echo hello"));
        assert_eq!(manifest.runs.steps[1].uses(), Some("./nested"));
        assert!(manifest.inputs.contains_key("ref"));
        assert!(manifest.inputs["token"].required);
    }

    #[test]
    fn parses_node_manifest_with_main() {
        let manifest: Manifest = serde_yaml::from_str(NODE).expect("parse");
        assert_eq!(manifest.runs.using, "node20");
        assert_eq!(manifest.runs.main.as_deref(), Some("dist/index.js"));
        assert!(manifest.runs.steps.is_empty());
    }

    #[test]
    fn resolve_inputs_prefers_with_then_default_then_empty() {
        let manifest: Manifest = serde_yaml::from_str(COMPOSITE).expect("parse");
        let mut with = HashMap::new();
        with.insert("ref".to_string(), "v2".to_string());
        with.insert("token".to_string(), "tok".to_string());

        let resolved = resolve_inputs(&manifest.inputs, &with).expect("resolve");
        assert_eq!(resolved.get("ref").map(String::as_str), Some("v2"));
        assert_eq!(resolved.get("token").map(String::as_str), Some("tok"));
    }

    #[test]
    fn resolve_inputs_applies_default_when_with_absent() {
        let manifest: Manifest = serde_yaml::from_str(COMPOSITE).expect("parse");
        let with = HashMap::from([("token".to_string(), "tok".to_string())]);
        let resolved = resolve_inputs(&manifest.inputs, &with).expect("resolve");
        assert_eq!(resolved.get("ref").map(String::as_str), Some("main"));
    }

    #[test]
    fn resolve_inputs_fails_on_missing_required() {
        let manifest: Manifest = serde_yaml::from_str(COMPOSITE).expect("parse");
        let with = HashMap::new();
        assert!(matches!(
            resolve_inputs(&manifest.inputs, &with),
            Err(ActionError::MissingInput(name)) if name == "token"
        ));
    }

    #[test]
    fn load_manifest_prefers_yml_then_yaml() {
        let dir = std::env::temp_dir().join(format!(
            "forgejo-runner-agent-manifest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");

        // `action.yaml` is found when `action.yml` is absent.
        std::fs::write(dir.join("action.yaml"), NODE).expect("write action.yaml");
        let manifest = load_manifest(&dir).expect("load");
        assert_eq!(manifest.runs.using, "node20");

        // `action.yml` wins when both are present.
        std::fs::write(dir.join("action.yml"), COMPOSITE).expect("write action.yml");
        let manifest = load_manifest(&dir).expect("load");
        assert_eq!(manifest.runs.using, "composite");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_manifest_fails_without_manifest() {
        let dir = std::env::temp_dir().join(format!(
            "forgejo-runner-agent-no-manifest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        assert!(matches!(load_manifest(&dir), Err(ActionError::Manifest { .. })));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
