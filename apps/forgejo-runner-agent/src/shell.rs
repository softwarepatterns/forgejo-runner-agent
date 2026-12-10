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
//! `@echo off`). Spawning sets the step working directory, applies the
//! caller-provided environment map (workspace, token, state files, and any
//! step env), closes stdin, pipes stdout/stderr, and gives the child its own
//! process-tree boundary so a cancel/stop can target the whole step tree: a
//! process group on Unix, a Windows Job Object (with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) on Windows.
//!
//! # Requirements
//!
//! - Default shell MUST be `bash`-else-`sh` on Unix and
//!   `pwsh`-else-`powershell` on Windows, detected by `PATH`.
//! - The interpreter MUST be invoked with the script file path per the alias
//!   map; the script MUST be written under the workspace `.agent-scripts/`.
//! - Stdin MUST be closed (no interactive TTY); stdout and stderr MUST both be
//!   piped so the caller merges them into one log stream.
//! - On Unix the child MUST be placed in its own process group (best effort).
//! - On Windows the child MUST be assigned to a Job Object with
//!   `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` (best effort): closing the job handle
//!   kills the whole tree.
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

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};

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

/// A spawned step interpreter plus its process-tree handle.
///
/// Wraps the raw `Child` so the caller streams `stdout`/`stderr`, waits, or
/// kills the whole step tree through one type. On Windows it also holds the
/// step's Job Object; on non-Windows platforms there is no extra handle.
pub struct StepProcess {
    child: Child,
    #[cfg(windows)]
    job: Option<JobHandle>,
}

impl StepProcess {
    /// Wrap a spawned child, assigning it to a Windows Job Object (best-effort).
    fn from_child(child: Child) -> Self {
        #[cfg(windows)]
        let job = assign_job(&child);
        Self {
            child,
            #[cfg(windows)]
            job,
        }
    }

    /// Take the child's piped stdout for streaming.
    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    /// Take the child's piped stderr for streaming.
    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr.take()
    }

    /// Wait for the child to exit and reap it.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.child.wait()
    }

    /// Kill the step's whole process tree.
    ///
    /// On Windows the Job Object is terminated first (kills the root and every
    /// descendant in one call). On Unix the child is its own process-group
    /// leader (`process_group(0)` in `spawn`), so the whole group is signaled;
    /// a group already gone (already reaped) counts as success. A best-effort
    /// fallback to the root child covers platforms without either mechanism.
    pub fn kill(&mut self) -> io::Result<()> {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            unsafe {
                if windows_sys::Win32::System::JobObjects::TerminateJobObject(job.handle, 1) == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            return Ok(());
        }
        #[cfg(unix)]
        {
            // The root pid equals the process-group id (`process_group(0)`);
            // signaling the negative pid stops the root and every descendant.
            // ESRCH means the group is already gone (already reaped): treat it
            // as success. Any other failure falls back to killing the root.
            let pgid = self.child.id() as libc::pid_t;
            if unsafe { libc::kill(-pgid, libc::SIGKILL) } == 0 {
                return Ok(());
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::NotFound {
                return Ok(());
            }
            let _ = self.child.kill();
            Err(err)
        }
        #[cfg(not(unix))]
        self.child.kill()
    }
}

impl Drop for StepProcess {
    fn drop(&mut self) {
        // Safety net for early returns: the normal path already `wait`s before
        // this drops. Kill the tree and reap the root so a leaked `StepProcess`
        // never leaves an orphaned process (or a zombie on Unix).
        let _ = self.kill();
        let _ = self.child.wait();
    }
}

/// An owned Windows Job Object handle, closed on drop. With
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` set (see `assign_job`), closing the
/// handle kills every process still in the job.
#[cfg(windows)]
struct JobHandle {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

/// Create a Job Object for `child` and assign the child to it, best-effort.
///
/// Returns `None` (cleaning up any partial work) if any step fails, in which
/// case the child still runs without a Job Object. The job is unnamed, so it
/// scopes exactly this step's tree; `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` makes
/// dropping the handle a reliable tree teardown.
#[cfg(windows)]
fn assign_job(child: &Child) -> Option<JobHandle> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

    unsafe {
        let job: HANDLE = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return None;
        }

        // Kill-on-close: dropping the last handle to the job kills every
        // process in it, so closing the handle tears down the whole tree.
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) == 0
        {
            CloseHandle(job);
            return None;
        }

        // Open the just-spawned child with the rights AssignProcessToJobObject
        // requires, assign it, then close the temporary process handle.
        let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, child.id());
        if process.is_null() {
            CloseHandle(job);
            return None;
        }
        let assigned = AssignProcessToJobObject(job, process);
        CloseHandle(process);
        if assigned == 0 {
            CloseHandle(job);
            return None;
        }

        Some(JobHandle { handle: job })
    }
}

/// Spawn the interpreter for `script`, returning a `StepProcess` wrapping the
/// running child.
///
/// The step runs in `cwd` (the workspace or the step `working-directory`) with
/// every entry of `env` set on the child; the parent environment is inherited
/// for entries not in `env`. Stdin is closed; stdout and stderr are piped for
/// the caller to merge. On Unix the child is put in its own process group
/// (best-effort: a spawn failure retries without the group). On Windows the
/// child is assigned to a Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
/// (best-effort: a failure to create or assign the job still returns the
/// child).
pub fn spawn(
    shell: Shell,
    script: &Path,
    cwd: &Path,
    env: &HashMap<String, String>,
) -> Result<StepProcess, ShellError> {
    spawn_command(shell.program(), &shell.argv(script), cwd, env)
}

/// Spawn an arbitrary program (not a shell script) with the same process-tree
/// boundary as [`spawn`].
///
/// Used by the action engine for `node` and `docker` invocations so action
/// subprocesses get the same group/Job-Object teardown as `run:` steps. The
/// rules match [`spawn`]: `cwd` is the working directory, `env` entries are set
/// on the child (the parent environment is inherited for the rest), stdin is
/// closed, stdout/stderr are piped for the caller to merge, and on Unix the
/// child gets its own process group (best-effort).
pub fn spawn_command(
    program: &str,
    args: &[OsString],
    cwd: &Path,
    env: &HashMap<String, String>,
) -> Result<StepProcess, ShellError> {
    let make_cmd = || {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in env {
            cmd.env(key, value);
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

    Ok(StepProcess::from_child(child))
}

/// Whether an executable named `name` is on `PATH`.
pub fn on_path(name: &str) -> bool {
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

    #[test]
    fn step_process_wait_returns_success() {
        // A trivial step that exits 0 on every host: `exit 0` via `sh` on Unix,
        // `cmd` on Windows.
        #[cfg(windows)]
        let shell = Shell::Cmd;
        #[cfg(not(windows))]
        let shell = Shell::Sh;

        let dir = std::env::temp_dir().join(format!(
            "forgejo-runner-agent-step-process-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let script = write_script(&dir, 1, shell, "exit 0").expect("write script");

        let mut process = spawn(shell, &script, &dir, &HashMap::new()).expect("spawn");
        let status = process.wait().expect("wait");
        assert!(status.success());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
