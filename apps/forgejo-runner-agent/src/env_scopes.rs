//! Environment scope stack: ordered env layers flattened once per step.
//!
//! # Purpose
//!
//! This module owns the job's environment as one ordered stack of key/value
//! layers instead of ad-hoc `HashMap` assembly scattered across `job.rs`. Each
//! scope (process baseline, job `env`, step `env`, file env, agent pins) is a
//! layer pushed once; `materialize` flattens them low→high so later layers
//! override earlier keys. Adding a future scope is one `push_*` call, never
//! another merge.
//!
//! # Design
//!
//! `EnvScopes` keeps a list of `(ScopeKind, HashMap)` layers plus an
//! accumulating `path_prepend` list. `with_process_baseline` snapshots the host
//! process environment as the lowest layer (Actions-like inherit). Layers are
//! pushed as they are computed; `materialize` applies them in the spec's
//! canonical scope order — `ProcessBaseline`, `JobEnv`, `CompositeInputs`,
//! `StepEnv`, `FileEnv`, `AgentPins` — regardless of push order, so per-step
//! layers can be dropped and re-added while the job-long `FileEnv` layer stays
//! above them. File env accumulates into a single `FileEnv` layer
//! (`push_file_env` merges into it). `begin_step` drops only `StepEnv` and
//! `AgentPins`. Path prepends are applied to `PATH` at materialize, ahead of the
//! baseline `PATH`.
//!
//! Composite actions add one more layer: `push_composite_inputs` puts the
//! action's `INPUT_*` env above the job env and below the nested step env, so a
//! nested step's own `env:` overrides an input but every nested step sees it.
//! The layer survives `begin_step` (nested steps share it) and is removed with
//! `pop_composite_inputs` when the composite action finishes.
//!
//! # Requirements
//!
//! - Layers MUST flatten low→high; a later layer MUST override an earlier key.
//! - `begin_step` MUST clear only `StepEnv` + `AgentPins`; `ProcessBaseline`,
//!   `JobEnv`, `CompositeInputs`, `FileEnv`, and path prepends MUST survive.
//! - File env MUST accumulate into one `FileEnv` layer (merge on push).
//! - `CompositeInputs` MUST sit between `JobEnv` and `StepEnv`, so nested step
//!   env overrides it but it overrides the job env.
//! - Path prepends MUST apply to `PATH` at materialize, most recent first,
//!   preserving the existing `PATH`.
//! - `materialize` MUST NOT read the host process environment; it flattens only
//!   the layers captured by `with_process_baseline`.
//!
//! # Examples
//!
//! ```rust
//! # use std::collections::HashMap;
//! # use std::path::PathBuf;
//! # use crate::env_scopes::EnvScopes;
//! let mut scopes = EnvScopes::new();
//! let mut job = HashMap::new();
//! job.insert("MODE".to_string(), "prod".to_string());
//! scopes.push_job_env(job);
//! scopes.push_path_prepends([PathBuf::from("/opt/bin")]);
//! let env = scopes.materialize();
//! assert_eq!(env.get("MODE").map(String::as_str), Some("prod"));
//! assert!(env.get("PATH").is_some_and(|p| p.starts_with("/opt/bin")));
//! ```

use std::collections::HashMap;
use std::path::PathBuf;

/// The canonical scope order, lowest to highest. `materialize` flattens layers
/// in this order so a higher scope always overrides a lower one, independent of
/// push order.
const SCOPE_ORDER: [ScopeKind; 6] = [
    ScopeKind::ProcessBaseline,
    ScopeKind::JobEnv,
    ScopeKind::CompositeInputs,
    ScopeKind::StepEnv,
    ScopeKind::FileEnv,
    ScopeKind::AgentPins,
];

/// A single environment layer's identity: which scope it belongs to.
///
/// The enum's `SCOPE_ORDER` drives materialization precedence; the variant here
/// is the name a layer is pushed and cleared under, not its override order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    /// The host process environment (lowest layer).
    ProcessBaseline,
    /// Job-level `env`, evaluated before any step.
    JobEnv,
    /// A composite action's `INPUT_*` env, visible to its nested steps.
    CompositeInputs,
    /// The current step's `env`, evaluated after interpolation.
    StepEnv,
    /// Env accumulated from prior steps' `FORGEJO_ENV` files.
    FileEnv,
    /// Agent-pinned values: workspace, tokens, per-step state file paths and
    /// `GITHUB_*` aliases.
    AgentPins,
}

/// Ordered environment layers flattened once per step.
pub struct EnvScopes {
    layers: Vec<(ScopeKind, HashMap<String, String>)>,
    path_prepend: Vec<PathBuf>,
}

impl EnvScopes {
    /// An empty stack with no layers and no path prepends.
    pub fn new() -> Self {
        Self {
            layers: Vec::new(),
            path_prepend: Vec::new(),
        }
    }

    /// A stack seeded with the host process environment as the baseline layer.
    ///
    /// The baseline is a snapshot taken now; `materialize` never re-reads the
    /// host environment.
    pub fn with_process_baseline() -> Self {
        let mut scopes = Self::new();
        scopes.layers.push((
            ScopeKind::ProcessBaseline,
            std::env::vars().collect::<HashMap<String, String>>(),
        ));
        scopes
    }

    /// Push a job-level `env` layer (evaluated before any step).
    pub fn push_job_env(&mut self, map: HashMap<String, String>) {
        self.layers.push((ScopeKind::JobEnv, map));
    }

    /// Push a composite action's `INPUT_*` env layer.
    ///
    /// The layer is stacked: a nested composite pushes another layer on top,
    /// which overrides the outer one. It survives `begin_step` so every nested
    /// step sees it, and is removed with [`Self::pop_composite_inputs`].
    pub fn push_composite_inputs(&mut self, map: HashMap<String, String>) {
        self.layers.push((ScopeKind::CompositeInputs, map));
    }

    /// Remove the most recently pushed `CompositeInputs` layer (the current
    /// composite action's inputs), leaving any enclosing composite inputs.
    pub fn pop_composite_inputs(&mut self) {
        if let Some(pos) = self
            .layers
            .iter()
            .rposition(|(kind, _)| *kind == ScopeKind::CompositeInputs)
        {
            self.layers.remove(pos);
        }
    }

    /// Push the current step's `env` layer (evaluated after interpolation).
    pub fn push_step_env(&mut self, map: HashMap<String, String>) {
        self.layers.push((ScopeKind::StepEnv, map));
    }

    /// Merge `map` into the single accumulating `FileEnv` layer (or start one).
    ///
    /// File env accumulates across steps: later `FORGEJO_ENV` keys override
    /// earlier ones within the same layer, and the layer sits above `StepEnv`
    /// so it overrides the current step's env per the spec order.
    pub fn push_file_env(&mut self, map: HashMap<String, String>) {
        if let Some((_, existing)) = self
            .layers
            .iter_mut()
            .find(|(kind, _)| *kind == ScopeKind::FileEnv)
        {
            existing.extend(map);
        } else {
            self.layers.push((ScopeKind::FileEnv, map));
        }
    }

    /// Prepend directories to `PATH`, most recent first.
    ///
    /// Each entry lands ahead of entries already pushed, so the last
    /// `FORGEJO_PATH` line ends up first in `PATH` (matching Actions).
    pub fn push_path_prepends(&mut self, dirs: impl IntoIterator<Item = PathBuf>) {
        for dir in dirs {
            self.path_prepend.insert(0, dir);
        }
    }

    /// Push the agent-pins layer (highest precedence: workspace, tokens, state
    /// file paths and `GITHUB_*` aliases).
    pub fn push_agent_pins(&mut self, map: HashMap<String, String>) {
        self.layers.push((ScopeKind::AgentPins, map));
    }

    /// Drop the per-step layers (`StepEnv` + `AgentPins`), keeping the job-long
    /// layers (`ProcessBaseline`, `JobEnv`, `FileEnv`) and path prepends.
    pub fn begin_step(&mut self) {
        self.layers
            .retain(|(kind, _)| !matches!(kind, ScopeKind::StepEnv | ScopeKind::AgentPins));
    }

    /// Flatten the layers low→high and apply the path prepends onto `PATH`.
    pub fn materialize(&self) -> HashMap<String, String> {
        let mut env = HashMap::new();
        for kind in SCOPE_ORDER {
            for (layer_kind, map) in &self.layers {
                if *layer_kind == kind {
                    env.extend(map.clone());
                }
            }
        }
        if !self.path_prepend.is_empty() {
            let sep = path_separator();
            let prepend = self
                .path_prepend
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(sep);
            let mut path = prepend;
            if let Some(existing) = env.get("PATH") {
                if !existing.is_empty() {
                    path.push_str(sep);
                    path.push_str(existing);
                }
            }
            env.insert("PATH".to_string(), path);
        }
        env
    }

    /// The env visible to `env.*` expressions: the materialized stack.
    pub fn env_for_expr(&self) -> HashMap<String, String> {
        self.materialize()
    }
}

impl Default for EnvScopes {
    fn default() -> Self {
        Self::new()
    }
}

/// The platform `PATH` separator.
fn path_separator() -> &'static str {
    if cfg!(windows) {
        ";"
    } else {
        ":"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny `HashMap` builder for readable test fixtures.
    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn later_layer_overrides_earlier_key() {
        let mut scopes = EnvScopes::new();
        scopes.push_job_env(map(&[("K", "job"), ("J", "job-only")]));
        scopes.push_step_env(map(&[("K", "step")]));
        scopes.push_file_env(map(&[("K", "file"), ("F", "file-only")]));
        scopes.push_agent_pins(map(&[("K", "pin")]));

        let env = scopes.materialize();
        // Pin > file > step > job on the shared key, and lower layers' own
        // keys survive.
        assert_eq!(env.get("K").map(String::as_str), Some("pin"));
        assert_eq!(env.get("F").map(String::as_str), Some("file-only"));
        assert_eq!(env.get("J").map(String::as_str), Some("job-only"));
    }

    #[test]
    fn begin_step_clears_step_env_and_pins_but_keeps_file_env() {
        let mut scopes = EnvScopes::new();
        scopes.push_job_env(map(&[("JOB", "1")]));
        scopes.push_file_env(map(&[("FILE", "1")]));
        scopes.push_step_env(map(&[("STEP", "1")]));
        scopes.push_agent_pins(map(&[("PIN", "1")]));

        scopes.begin_step();

        let env = scopes.materialize();
        assert_eq!(env.get("JOB").map(String::as_str), Some("1"));
        assert_eq!(env.get("FILE").map(String::as_str), Some("1"));
        assert_eq!(env.get("STEP"), None);
        assert_eq!(env.get("PIN"), None);
    }

    #[test]
    fn path_prepend_prepends_to_path() {
        let mut scopes = EnvScopes::new();
        // A baseline PATH, then two path entries pushed in file order.
        scopes
            .layers
            .push((ScopeKind::ProcessBaseline, map(&[("PATH", "/usr/bin")])));
        scopes.push_path_prepends([PathBuf::from("/opt/bin"), PathBuf::from("/first")]);

        let env = scopes.materialize();
        let sep = path_separator();
        // Each entry is inserted ahead of prior ones: last file line first.
        let expected = format!("/first{sep}/opt/bin{sep}/usr/bin");
        assert_eq!(env.get("PATH").map(String::as_str), Some(expected.as_str()));
    }

    #[test]
    fn empty_layers_materialize_baseline_only() {
        let mut scopes = EnvScopes::new();
        scopes
            .layers
            .push((ScopeKind::ProcessBaseline, map(&[("HOME", "/home/u")])));
        let env = scopes.materialize();
        assert_eq!(env.len(), 1);
        assert_eq!(env.get("HOME").map(String::as_str), Some("/home/u"));
    }

    #[test]
    fn no_layers_materialize_empty() {
        let scopes = EnvScopes::new();
        assert!(scopes.materialize().is_empty());
    }

    #[test]
    fn composite_inputs_sit_between_job_and_step_env() {
        let mut scopes = EnvScopes::new();
        scopes.push_job_env(map(&[("INPUT_FOO", "job"), ("JOB", "1")]));
        scopes.push_composite_inputs(map(&[("INPUT_FOO", "composite")]));
        scopes.push_step_env(map(&[("INPUT_FOO", "step")]));

        let env = scopes.materialize();
        // Step env overrides composite input; composite input overrides job env.
        assert_eq!(env.get("INPUT_FOO").map(String::as_str), Some("step"));
        assert_eq!(env.get("JOB").map(String::as_str), Some("1"));

        // The composite layer survives begin_step (nested steps share it).
        scopes.begin_step();
        let env = scopes.materialize();
        assert_eq!(env.get("INPUT_FOO").map(String::as_str), Some("composite"));
    }

    #[test]
    fn composite_inputs_pop_removes_innermost_only() {
        let mut scopes = EnvScopes::new();
        scopes.push_composite_inputs(map(&[("INPUT_A", "outer")]));
        scopes.push_composite_inputs(map(&[("INPUT_A", "inner"), ("INPUT_B", "inner")]));

        scopes.pop_composite_inputs();
        let env = scopes.materialize();
        assert_eq!(env.get("INPUT_A").map(String::as_str), Some("outer"));
        assert_eq!(env.get("INPUT_B"), None);
    }

    #[test]
    fn file_env_merges_into_one_layer() {
        let mut scopes = EnvScopes::new();
        scopes.push_file_env(map(&[("A", "1")]));
        scopes.push_file_env(map(&[("B", "2"), ("A", "overridden")]));
        let env = scopes.materialize();
        assert_eq!(env.get("A").map(String::as_str), Some("overridden"));
        assert_eq!(env.get("B").map(String::as_str), Some("2"));
        // Exactly one FileEnv layer was kept (merged, not stacked).
        assert_eq!(
            scopes
                .layers
                .iter()
                .filter(|(k, _)| *k == ScopeKind::FileEnv)
                .count(),
            1
        );
    }
}
