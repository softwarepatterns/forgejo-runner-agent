//! One workflow step: the shared shape for `run:` and `uses:` steps.
//!
//! # Purpose
//!
//! This module owns the single step value object both the job engine and the
//! action engine read. A workflow step (`run:` or `uses:`) and a composite
//! action's nested steps (`runs.steps`) share every field this slice honors, so
//! there is exactly one [`Step`] type instead of two near-identical shapes.
//!
//! # Design
//!
//! [`Step`] deserializes from the workflow YAML and from `action.yml`
//! `runs.steps` with the same serde field names (`continue-on-error`,
//! `working-directory`, `if`). `with:` values are kept as [`serde_yaml::Value`]
//! because workflow authors write them as YAML scalars (numbers, booleans) that
//! are not valid Rust strings; [`scalar_string`] converts them to their string
//! form at the point the action engine interpolates them. [`Step::uses`] and
//! [`Step::run`] return the non-empty form only, so a step that declares neither
//! (or both) is easy for the job loop to classify.
//!
//! # Requirements
//!
//! - A step MUST be one of: `run:` only, `uses:` only, or neither (skipped); a
//!   step with both non-empty `run:` and `uses:` MUST be rejected by the job
//!   loop, not silently preferred.
//! - `with:` values MUST accept YAML scalars (string, number, boolean) and be
//!   stringified without losing their textual value.
//!
//! # Examples
//!
//! ```rust
//! # use crate::step::Step;
//! # let yaml = "run: echo hi\nwith:\n  fetch-depth: 0\n";
//! let step: Step = serde_yaml::from_str(yaml).unwrap();
//! assert_eq!(step.run(), Some("echo hi"));
//! assert_eq!(crate::step::scalar_string(&step.with["fetch-depth"]), "0");
//! ```

use std::collections::HashMap;

use serde::Deserialize;

/// One step from a workflow or from a composite action's `runs.steps`.
#[derive(Debug, Clone, Deserialize)]
pub struct Step {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub run: Option<String>,
    #[serde(default)]
    pub uses: Option<String>,
    /// `with:` inputs. Values stay as YAML scalars (numbers, booleans) until
    /// the action engine stringifies and interpolates them.
    #[serde(default)]
    pub with: HashMap<String, serde_yaml::Value>,
    #[serde(default, rename = "continue-on-error")]
    pub continue_on_error: Option<bool>,
    #[serde(default)]
    pub shell: Option<String>,
    #[serde(default, rename = "working-directory")]
    pub working_directory: Option<String>,
    #[serde(default, rename = "if")]
    pub if_: Option<String>,
    #[serde(default)]
    pub env: Option<HashMap<String, String>>,
}

impl Step {
    /// The non-empty `uses:` value, or `None` when this step is not an action
    /// step.
    pub fn uses(&self) -> Option<&str> {
        self.uses.as_deref().filter(|u| !u.trim().is_empty())
    }

    /// The non-empty `run:` value, or `None` when this step is not a run step.
    pub fn run(&self) -> Option<&str> {
        self.run.as_deref().filter(|r| !r.trim().is_empty())
    }

    /// A human label for this step: its name, or a positional fallback.
    pub fn label(&self, number: usize) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| format!("step {number}"))
    }
}

/// Convert a YAML scalar to its string form.
///
/// Strings, numbers, and booleans map to their textual value; null maps to the
/// empty string; sequences and mappings map to their YAML representation
/// (rare for action inputs, but not an error).
pub fn scalar_string(value: &serde_yaml::Value) -> String {
    match value {
        serde_yaml::Value::Null => String::new(),
        serde_yaml::Value::Bool(b) => b.to_string(),
        serde_yaml::Value::Number(n) => n.to_string(),
        serde_yaml::Value::String(s) => s.clone(),
        serde_yaml::Value::Sequence(_) | serde_yaml::Value::Mapping(_) => serde_yaml::to_string(value)
            .map(|s| s.trim_end().to_string())
            .unwrap_or_default(),
        serde_yaml::Value::Tagged(tagged) => scalar_string(&tagged.value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_and_uses_filter_empty() {
        let empty: Step = serde_yaml::from_str("run: ''\nuses: ''\n").expect("parse");
        assert_eq!(empty.run(), None);
        assert_eq!(empty.uses(), None);
    }

    #[test]
    fn run_and_uses_detect_non_empty() {
        let step: Step = serde_yaml::from_str("run: echo hi\nuses: ./local\n").expect("parse");
        assert_eq!(step.run(), Some("echo hi"));
        assert_eq!(step.uses(), Some("./local"));
    }

    #[test]
    fn label_prefers_name_then_position() {
        let named: Step = serde_yaml::from_str("name: setup\n").expect("parse");
        assert_eq!(named.label(3), "setup");
        let unnamed: Step = serde_yaml::from_str("run: echo hi\n").expect("parse");
        assert_eq!(unnamed.label(3), "step 3");
    }

    #[test]
    fn scalar_string_maps_scalars() {
        assert_eq!(scalar_string(&serde_yaml::Value::Null), "");
        assert_eq!(scalar_string(&serde_yaml::Value::Bool(true)), "true");
        assert_eq!(
            scalar_string(&serde_yaml::Value::Number(serde_yaml::Number::from(42))),
            "42"
        );
        assert_eq!(
            scalar_string(&serde_yaml::Value::String("main".to_string())),
            "main"
        );
    }

    #[test]
    fn parses_with_scalars() {
        let step: Step =
            serde_yaml::from_str("uses: a/b@v1\nwith:\n  ref: main\n  fetch-depth: 0\n")
                .expect("parse");
        assert_eq!(scalar_string(&step.with["ref"]), "main");
        assert_eq!(scalar_string(&step.with["fetch-depth"]), "0");
    }
}
