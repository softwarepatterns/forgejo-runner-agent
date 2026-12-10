//! Between-step state file parsing: `FORGEJO_ENV` / `FORGEJO_OUTPUT` /
//! `FORGEJO_PATH`.
//!
//! # Purpose
//!
//! This module owns parsing the three per-step files the agent reads after a
//! step exits to carry state into later steps: `FORGEJO_ENV` (env vars),
//! `FORGEJO_OUTPUT` (step outputs), and `FORGEJO_PATH` (extra PATH entries).
//! It is the only place that understands the file formats, including the
//! `KEY<<DELIMITER` heredoc form.
//!
//! # Design
//!
//! `parse_env_output` reads either `KEY=VALUE` lines or
//! `KEY<<DELIMITER\n...\nDELIMITER` heredoc blocks and returns the key/value
//! pairs. `parse_path_file` returns the non-empty lines as directory entries.
//! Both are pure functions over the file text so they can be unit-tested
//! without a shell.
//!
//! # Requirements
//!
//! - `KEY=VALUE` MUST split on the first `=`; the value MAY be empty.
//! - A `KEY<<DELIMITER` line MUST start a heredoc whose value is the lines up to
//!   (not including) the delimiter line.
//! - Lines that are neither form MUST be ignored.
//!
//! # Examples
//!
//! ```rust
//! # use crate::step_state::parse_env_output;
//! let entries = parse_env_output("A=1\nMULTI<<EOF\none\ntwo\nEOF\n");
//! assert_eq!(
//!     entries,
//!     vec![("A".to_string(), "1".to_string()), ("MULTI".to_string(), "one\ntwo".to_string())]
//! );
//! ```

/// Parse `FORGEJO_ENV` / `FORGEJO_OUTPUT` text into `(key, value)` pairs.
pub fn parse_env_output(contents: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    let mut lines = contents.lines().peekable();
    while let Some(line) = lines.next() {
        if line.trim().is_empty() {
            continue;
        }
        if let Some((name, delimiter)) = split_heredoc(line) {
            let mut value_lines = Vec::new();
            for following in lines.by_ref() {
                if following == delimiter {
                    break;
                }
                value_lines.push(following);
            }
            entries.push((name.to_string(), value_lines.join("\n")));
        } else if let Some(eq) = line.find('=') {
            entries.push((line[..eq].to_string(), line[eq + 1..].to_string()));
        }
    }
    entries
}

/// Parse `FORGEJO_PATH` text into directory entries (one per non-empty line).
pub fn parse_path_file(contents: &str) -> Vec<String> {
    contents
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect()
}

/// Detect a `NAME<<DELIMITER` heredoc opener, returning `(name, delimiter)`.
///
/// A line that contains `=` before `<<` is a plain `KEY=VALUE` assignment, not
/// a heredoc opener.
fn split_heredoc(line: &str) -> Option<(&str, &str)> {
    let marker = line.find("<<")?;
    if line[..marker].contains('=') {
        return None;
    }
    let name = line[..marker].trim();
    let delimiter = &line[marker + 2..];
    if name.is_empty() || delimiter.is_empty() {
        return None;
    }
    Some((name, delimiter))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_key_value_lines() {
        let entries = parse_env_output("A=1\nB=two words\nC=\n");
        assert_eq!(
            entries,
            vec![
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "two words".to_string()),
                ("C".to_string(), String::new()),
            ]
        );
    }

    #[test]
    fn parses_heredoc() {
        let contents = "MULTI<<EOF\nline one\nline two\nEOF\nNEXT=after\n";
        let entries = parse_env_output(contents);
        assert_eq!(
            entries,
            vec![
                ("MULTI".to_string(), "line one\nline two".to_string()),
                ("NEXT".to_string(), "after".to_string()),
            ]
        );
    }

    #[test]
    fn ignores_blank_and_malformed_lines() {
        let entries = parse_env_output("\nno equals sign here\nREAL=value\n");
        assert_eq!(entries, vec![("REAL".to_string(), "value".to_string())]);
    }

    #[test]
    fn value_with_double_left_angle_is_assignment_not_heredoc() {
        let entries = parse_env_output("CMD=echo <<EOF\n");
        assert_eq!(entries, vec![("CMD".to_string(), "echo <<EOF".to_string())]);
    }

    #[test]
    fn parses_path_lines() {
        assert_eq!(
            parse_path_file("/a\n/b\n\n/c\n"),
            vec!["/a", "/b", "/c"]
        );
    }
}
