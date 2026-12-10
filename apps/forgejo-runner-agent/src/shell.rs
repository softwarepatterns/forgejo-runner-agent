//! Host-mode step shell: pick the interpreter, write the script file, spawn it.
//!
//! # Purpose
//!
//! This module owns how a `run:` step becomes one interpreter process on the
//! host OS. It is the only place that maps a shell alias to a command line,
//! chooses the default shell for the platform, writes the step script under the
//! workspace, and spawns the interpreter with that script as its input.
//!
//! # Design
//!
//! `Shell` is an enum of the interpreters this slice supports, matching the
//! Forgejo/GitHub Actions alias map: `bash`, `sh`, `pwsh`, `powershell`,
//! `cmd`, `python`, and `node`. When a step (and the job) omit `shell`, the
//! default is chosen per the host: on Unix, `bash` when on `PATH`, else `sh`;
//! on Windows, `pwsh` when on `PATH`, else `powershell`. A `Shell` knows its
//! script file extension, its interpreter argv (with the script path in place
//! of `{0}`), and any script decoration (PowerShell's
//! `$ErrorActionPreference = 'stop'` and `$LASTEXITCODE` exit, `cmd`'s
//! `@echo off`). Spawning sets the step working directory, injects
//! `FORGEJO_WORKSPACE` and the job token, closes stdin, pipes stdout/stderr,
//! and (on Unix) puts the child in its own process group so a future
//! cancel/stop can target the whole step tree.
//!
//! # Requirements
//!
//! - Default shell MUST be `bash`-else-`sh` on Unix and
//!   `pwsh`-else-`powershell` on Windows, detected by `PATH`.
//! - The interpreter MUST be invoked with the script file path per the alias
//!   map; the script MUST be written under the workspace `.agent-scripts/`.
//! - Stdin MUST be closed (no interactive TTY); stdout and stderr MUST both be
//!   piped so the caller merges them into one log stream.
//! - On Unix the child MUST be placed in its own process group (best effort);
//!   Windows Job Object teardown is deferred and documented as best-effort.
//! - An unsupported `shell:` alias MUST fail the step, not silently fall back.
//!
//! # Examples
//!
//! ```rust,no_run
//! # use std::path::Path;
//! # use crate::shell::Shell;
//! let shell = Shell::from_alias(None).unwrap();
//! let script = Shell::from_alias(Some("bash")).unwrap();
//! let _ = script; // `shell` is bash or sh on this host
//! ```

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The interpreter chosen to run a `run:` step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Bash,
    Sh,
    Pwsh,
    Powershell,
    Cmd,
    Python,
    Node,
}

/// Errors resolving or running a step shell.
#[derive(Debug, thiserror::Error)]
pub enum ShellError {
    #[error("unsupported shell alias {0:?}")]
    Unsupported(String),
    #[error("no default shell found on PATH")]
    NoDefaultShell,
    #[error("step shell I/O error: {0}")]
    Io(#[from] io::Error),
}

impl Shell {
    /// Resolve an optional `shell:` alias (or default) for this host.
    ///
    /// `None` or an empty string selects the platform default; a known alias
    /// selects that interpreter; anything else is an error.
    pub fn from_alias(alias: Option<&str>) -> Result<Self, ShellError> {
        match alias.map(str::trim).filter(|s| !s.is_empty()) {
            None => Self::default_for_os(),
            Some("bash") => Ok(Shell::Bash),
            Some("sh") => Ok(Shell::Sh),
            Some("pwsh") => Ok(Shell::Pwsh),
            Some("powershell") => Ok(Shell::Powershell),
            Some("cmd") => Ok(Shell::Cmd),
            Some("python") => Ok(Shell::Python),
            Some("node") => Ok(Shell::Node),
            Some(other) => Err(ShellError::Unsupported(other.to_string())),
        }
    }

    /// The platform default shell: bash-else-sh on Unix, pwsh-else-powershell
    /// on Windows.
    fn default_for_os() -> Result<Self, ShellError> {
        #[cfg(windows)]
        {
            if on_path("pwsh") {
                Ok(Shell::Pwsh)
            } else if on_path("powershell") {
                Ok(Shell::Powershell)
            } else {
                Err(ShellError::NoDefaultShell)
            }
        }
        #[cfg(not(windows))]
        {
            if on_path("bash") {
                Ok(Shell::Bash)
            } else if on_path("sh") {
                Ok(Shell::Sh)
            } else {
                Err(ShellError::NoDefaultShell)
            }
        }
    }

    /// The script file extension for this interpreter.
    pub fn extension(self) -> &'static str {
        match self {
            Shell::Bash | Shell::Sh => ".sh",
            Shell::Pwsh | Shell::Powershell => ".ps1",
            Shell::Cmd => ".cmd",
            Shell::Python => ".py",
            Shell::Node => ".js",
        }
    }

    /// The interpreter program name.
    fn program(self) -> &'static str {
        match self {
            Shell::Bash => "bash",
            Shell::Sh => "sh",
            Shell::Pwsh => "pwsh",
            Shell::Powershell => "powershell",
            Shell::Cmd => "cmd",
            Shell::Python => "python",
            Shell::Node => "node",
        }
    }

    /// The interpreter argv with the script path substituted for `{0}`.
    fn argv(self, script: &Path) -> Vec<OsString> {
        let path = script.as_os_str().to_owned();
        match self {
            Shell::Bash => vec![
                "--noprofile".into(),
                "--norc".into(),
                "-e".into(),
                "-o".into(),
                "pipefail".into(),
                path,
            ],
            Shell::Sh => vec!["-e".into(), path],
            Shell::Pwsh | Shell::Powershell => {
                vec!["-command".into(), format!(". '{}'", script.display()).into()]
            }
            Shell::Cmd => vec![
                "/D".into(),
                "/E:ON".into(),
                "/V:OFF".into(),
                "/S".into(),
                "/C".into(),
                format!("CALL \"{}\"", script.display()).into(),
            ],
            Shell::Python | Shell::Node => vec![path],
        }
    }

    /// Decorate the raw `run` text with interpreter conventions.
    fn decorate(self, run: &str) -> String {
        match self {
            Shell::Pwsh | Shell::Powershell => format!(
                "$ErrorActionPreference = 'stop'\n{run}\nif ((Test-Path -LiteralPath variable:/LASTEXITCODE)) {{ exit $LASTEXITCODE }}\n"
            ),
            Shell::Cmd => format!("@echo off\n{run}\n"),
            _ => format!("{run}\n"),
        }
    }
}

/// Write a step's script file under `<workspace>/.agent-scripts/` and return
/// its path.
pub fn write_script(
    workspace: &Path,
    step_number: usize,
    shell: Shell,
    run: &str,
) -> Result<PathBuf, ShellError> {
    let dir = workspace.join(".agent-scripts");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("step-{step_number}{}", shell.extension()));
    std::fs::write(&path, shell.decorate(run))?;
    Ok(path)
}

/// Spawn the interpreter for `script`, returning the running child.
///
/// The step runs in `cwd` (the workspace or the step `working-directory`),
/// with `FORGEJO_WORKSPACE` set and `FORGEJO_TOKEN` / `GITHUB_TOKEN` set when
/// `token` is present. Stdin is closed; stdout and stderr are piped for the
/// caller to merge. On Unix the child is put in its own process group
/// (best-effort: a spawn failure retries without the group).
pub fn spawn(
    shell: Shell,
    script: &Path,
    cwd: &Path,
    workspace: &Path,
    token: Option<&str>,
) -> Result<std::process::Child, ShellError> {
    let make_cmd = || {
        let mut cmd = Command::new(shell.program());
        cmd.args(shell.argv(script))
            .current_dir(cwd)
            .env("FORGEJO_WORKSPACE", workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(token) = token {
            cmd.env("FORGEJO_TOKEN", token).env("GITHUB_TOKEN", token);
        }
        cmd
    };

    #[cfg(unix)]
    let child = {
        use std::os::unix::process::CommandExt;
        let mut cmd = make_cmd();
        cmd.process_group(0);
        match cmd.spawn() {
            Ok(child) => child,
            // Best-effort grouping: still run the step without a group.
            Err(_) => make_cmd().spawn()?,
        }
    };
    #[cfg(not(unix))]
    let child = make_cmd().spawn()?;

    Ok(child)
}

/// Whether an executable named `name` is on `PATH`.
fn on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        if dir.join(name).is_file() {
            return true;
        }
        #[cfg(windows)]
        {
            if dir.join(format!("{name}.exe")).is_file() || dir.join(format!("{name}.cmd")).is_file()
            {
                return true;
            }
        }
        false
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_known_aliases() {
        assert_eq!(Shell::from_alias(Some("bash")).unwrap(), Shell::Bash);
        assert_eq!(Shell::from_alias(Some("pwsh")).unwrap(), Shell::Pwsh);
        assert_eq!(Shell::from_alias(Some("node")).unwrap(), Shell::Node);
    }

    #[test]
    fn rejects_unknown_alias() {
        assert!(matches!(
            Shell::from_alias(Some("fish")),
            Err(ShellError::Unsupported(_))
        ));
    }

    #[test]
    fn empty_alias_falls_back_to_default() {
        // The default is one of the supported shells on any host.
        let shell = Shell::from_alias(Some("")).unwrap();
        assert!(matches!(
            shell,
            Shell::Bash | Shell::Sh | Shell::Pwsh | Shell::Powershell
        ));
    }

    #[test]
    fn bash_argv_appends_script_path() {
        let script = Path::new("/ws/.agent-scripts/step-1.sh");
        let argv = Shell::Bash.argv(script);
        let last = argv.last().expect("script path present");
        assert_eq!(last, script.as_os_str());
        assert!(argv.iter().any(|a| a == "--noprofile"));
    }

    #[test]
    fn powershell_decorates_script() {
        let decorated = Shell::Powershell.decorate("Write-Host hi");
        assert!(decorated.starts_with("$ErrorActionPreference = 'stop'"));
        assert!(decorated.contains("Write-Host hi"));
        assert!(decorated.contains("$LASTEXITCODE"));
    }

    #[test]
    fn cmd_decorates_script() {
        assert!(Shell::Cmd.decorate("echo hi").starts_with("@echo off"));
    }
}
