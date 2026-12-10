//! Secret-value masking for job logs.
//!
//! # Purpose
//!
//! This module owns the single place that redacts known secret values from any
//! text the agent is about to write to a log: the local stdout/stderr and the
//! Forgejo job log. It is the only code that knows which substrings count as
//! secret for a given job.
//!
//! # Design
//!
//! A `Masker` is built once per job from the task `secrets` map plus the job
//! token, and then reused for every log line. It holds only the **values**
//! (never the keys), drops empty values, deduplicates, and orders longest-first
//! so a shorter secret that is a prefix of a longer one cannot leave a partial
//! value unmasked. `Masker::mask` replaces every occurrence of every known
//! value with the fixed literal `***`. Variables are not masked: only values
//! that appear in the mask set are redacted.
//!
//! # Requirements
//!
//! - Every non-empty value from the task `secrets` map MUST be masked.
//! - The job token MUST be masked when present and non-empty.
//! - `Masker` MUST NOT store or print secret keys, only values.
//! - An empty mask set MUST be a no-op that returns the input unchanged.
//!
//! # Examples
//!
//! ```rust
//! # use std::collections::HashMap;
//! # use crate::mask::Masker;
//! let mut secrets = HashMap::new();
//! secrets.insert("API_KEY".to_string(), "hunter2".to_string());
//! let masker = Masker::new(&secrets, None);
//! assert_eq!(masker.mask("use hunter2 here"), "use *** here");
//! ```

use std::collections::HashMap;

/// Redacts a fixed set of secret values from arbitrary text.
#[derive(Debug, Default)]
pub struct Masker {
    /// Secret values, longest first, deduplicated.
    values: Vec<String>,
}

impl Masker {
    /// Build a masker from the job's `secrets` values and optional job token.
    ///
    /// Empty values are ignored; a token is ignored when empty. Values are
    /// ordered longest-first so overlapping values fully mask.
    pub fn new(secrets: &HashMap<String, String>, token: Option<&str>) -> Self {
        let mut values: Vec<String> = secrets
            .values()
            .filter(|value| !value.is_empty())
            .cloned()
            .collect();
        if let Some(token) = token {
            if !token.is_empty() {
                values.push(token.to_string());
            }
        }
        values.sort();
        values.dedup();
        values.sort_by_key(|b| std::cmp::Reverse(b.len()));
        Self { values }
    }

    /// Replace every known secret value in `text` with `***`.
    ///
    /// Returns `text` unchanged when the mask set is empty.
    pub fn mask(&self, text: &str) -> String {
        let mut out = text.to_string();
        for value in &self.values {
            out = out.replace(value.as_str(), "***");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_replaces_secret_values() {
        let mut secrets = HashMap::new();
        secrets.insert("API_KEY".to_string(), "hunter2".to_string());
        let masker = Masker::new(&secrets, None);
        assert_eq!(masker.mask("export API_KEY=hunter2"), "export API_KEY=***");
    }

    #[test]
    fn mask_replaces_token_and_secret() {
        let mut secrets = HashMap::new();
        secrets.insert("PASSWORD".to_string(), "s3cret".to_string());
        let masker = Masker::new(&secrets, Some("tok123"));
        assert_eq!(masker.mask("tok123 s3cret"), "*** ***");
    }

    #[test]
    fn mask_ignores_empty_values() {
        let mut secrets = HashMap::new();
        secrets.insert("EMPTY".to_string(), String::new());
        let masker = Masker::new(&secrets, Some(""));
        assert_eq!(masker.mask("nothing to hide"), "nothing to hide");
    }

    #[test]
    fn mask_longest_first_hides_overlapping_values() {
        let mut secrets = HashMap::new();
        secrets.insert("A".to_string(), "abc".to_string());
        secrets.insert("B".to_string(), "abcd".to_string());
        let masker = Masker::new(&secrets, None);
        assert_eq!(masker.mask("value abcd"), "value ***");
    }
}
