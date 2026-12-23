//! Spawning and stopping one extension process.
//!
//! When Smith supplies its own executable, the extension runs under
//! `smith mcp-watchdog --parent <pid> -- <program> <args...>`, the hidden
//! watchdog shared with stdio MCP servers, so it cannot outlive Smith even
//! when Smith is SIGKILLed. Smith's resolved credential variables are removed
//! from the child's environment before the explicit environment is applied.
//! Stderr is piped and drained into a [`StderrTail`], never inherited.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::oneshot;

use crate::ProcessError;
use crate::stderr::{self, StderrTail};

/// How long a watchdog-supervised process gets to stop after SIGTERM.
const SUPERVISED_GRACE: Duration = Duration::from_secs(1);
/// How long a direct child gets between SIGTERM and SIGKILL.
const TERM_GRACE: Duration = Duration::from_millis(300);
/// How long reaping waits after SIGKILL.
const REAP_BOUND: Duration = Duration::from_secs(1);
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Everything needed to start (and restart) one extension process.
#[derive(Clone)]
pub(crate) struct LaunchSpec {
    pub(crate) label: String,
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<String>,
    pub(crate) working_dir: Option<PathBuf>,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) scrubbed_env_vars: Vec<String>,
    pub(crate) watchdog: Option<PathBuf>,
    /// Checked before every start, so no start runs unverified content.
    pub(crate) guard: Option<crate::module::LaunchGuard>,
}

impl std::fmt::Debug for LaunchSpec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LaunchSpec")
            .field("label", &self.label)
            .field("program", &self.program)
            .field("args", &self.args.len())
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .field("supervised", &self.watchdog.is_some())
            .field("guarded", &self.guard.is_some())
            .finish_non_exhaustive()
    }
}

impl LaunchSpec {
    /// Literal values that must never appear in captured stderr.
    fn secrets(&self) -> Vec<String> {
        self.env
            .values()
            .cloned()
            .chain(
                self.scrubbed_env_vars
                    .iter()
                    .filter_map(|name| std::env::var(name).ok()),
            )
            .collect()
    }

    fn command(&self, watchdog: Option<&std::path::Path>) -> Command {
        let mut command = match watchdog {
            Some(watchdog) => {
                let mut command = Command::new(watchdog);
                command
                    .arg("mcp-watchdog")
                    .arg("--parent")
                    .arg(std::process::id().to_string())
                    .arg("--")
                    .arg(&self.program);
                command
            }
            None => Command::new(&self.program),
        };
        command.args(&self.args);
        for var in &self.scrubbed_env_vars {
            command.env_remove(var);
        }
        command
            .envs(&self.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Inherited, anything the extension prints would land on Smith's
            // terminal and over the TUI.
            .stderr(Stdio::piped())
            // A supervised child is stopped through its watchdog instead.
            .kill_on_drop(watchdog.is_none());
        if let Some(dir) = &self.working_dir {
            command.current_dir(dir);
        }
        command
    }
}

/// A started process and its pipes. Must be created inside the I/O runtime.
pub(crate) struct Launched {
    pub(crate) process: Arc<ChildProcess>,
    pub(crate) stdin: ChildStdin,
    pub(crate) stdout: ChildStdout,
    pub(crate) stderr: Arc<StderrTail>,
    pub(crate) drain_stop: oneshot::Sender<()>,
}

pub(crate) fn launch(spec: &LaunchSpec) -> Result<Launched, ProcessError> {
    if let Some(guard) = &spec.guard {
        guard().map_err(ProcessError::Disabled)?;
    }
    let spawn_error =
        |error: std::io::Error| ProcessError::Spawn(format!("{}: {error}", spec.program.display()));
    #[cfg(unix)]
    let watchdog = spec.watchdog.as_deref();
    #[cfg(not(unix))]
    let watchdog: Option<&std::path::Path> = None;
    let (mut child, supervised) = match watchdog {
        Some(watchdog) => match spec.command(Some(watchdog)).spawn() {
            Ok(child) => (child, true),
            Err(error) => {
                tracing::warn!(
                    module = %spec.label,
                    %error,
                    "extension watchdog unavailable; starting the extension directly; it may outlive Smith"
                );
                (spec.command(None).spawn().map_err(spawn_error)?, false)
            }
        },
        None => (spec.command(None).spawn().map_err(spawn_error)?, false),
    };
    let missing = || ProcessError::Spawn("extension pipes unavailable".into());
    let stdin = child.stdin.take().ok_or_else(missing)?;
    let stdout = child.stdout.take().ok_or_else(missing)?;
    let stderr_pipe = child.stderr.take().ok_or_else(missing)?;
    let stderr = Arc::new(StderrTail::new(spec.label.clone()));
    let (drain_stop, drain_stopped) = oneshot::channel();
    tokio::spawn(stderr::drain(
        stderr_pipe,
        stderr.clone(),
        spec.secrets(),
        drain_stopped,
    ));
    let pid = child.id();
    Ok(Launched {
        process: Arc::new(ChildProcess {
            child: Mutex::new(Some(child)),
            pid,
            supervised,
            status: Mutex::new(None),
        }),
        stdin,
        stdout,
        stderr,
        drain_stop,
    })
}

/// Ownership of one child. Dropping it stops the process.
pub(crate) struct ChildProcess {
    child: Mutex<Option<Child>>,
    pid: Option<u32>,
    supervised: bool,
    status: Mutex<Option<ExitStatus>>,
}

impl std::fmt::Debug for ChildProcess {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ChildProcess")
            .field("pid", &self.pid)
            .field("supervised", &self.supervised)
            .finish()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    Terminate,
    Kill,
}

impl ChildProcess {
    /// Process id of the started child (the watchdog when supervised).
    pub(crate) fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Whether the child was started under the watchdog.
    pub(crate) fn supervised(&self) -> bool {
        self.supervised
    }

    pub(crate) fn exit_status(&self) -> Option<ExitStatus> {
        *self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Reaps the child if it has exited. Returns whether it is gone.
    pub(crate) fn try_reap(&self) -> bool {
        let mut child = self.child.lock().unwrap_or_else(|error| error.into_inner());
        let Some(running) = child.as_mut() else {
            return true;
        };
        match running.try_wait() {
            Ok(Some(status)) => {
                child.take();
                *self
                    .status
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = Some(status);
                true
            }
            Ok(None) => false,
            Err(error) => {
                tracing::warn!(%error, "failed to reap extension process");
                false
            }
        }
    }

    fn signal(&self, stop: Stop, force_kill: bool) {
        let mut child = self.child.lock().unwrap_or_else(|error| error.into_inner());
        let Some(running) = child.as_mut() else {
            return;
        };
        #[cfg(unix)]
        {
            use nix::sys::signal::{Signal, kill};
            use nix::unistd::Pid;
            // Killing the watchdog itself would strand its extension. Its TERM
            // handler kills and reaps the extension even when Smith exits.
            let signal = match stop {
                Stop::Kill if force_kill || !self.supervised => Signal::SIGKILL,
                _ => Signal::SIGTERM,
            };
            if let Some(pid) = running.id().and_then(|pid| i32::try_from(pid).ok()) {
                let _ = kill(Pid::from_raw(pid), signal);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = (stop, force_kill);
            let _ = running.start_kill();
        }
    }

    async fn wait_gone(&self, within: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            if self.try_reap() {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    /// Waits up to `within` for the process to exit on its own.
    pub(crate) async fn wait_exit(&self, within: Duration) -> bool {
        self.wait_gone(within).await
    }

    /// SIGTERM, a short grace, then SIGKILL, and reap.
    pub(crate) async fn terminate(&self) {
        if self.try_reap() {
            return;
        }
        self.signal(Stop::Terminate, false);
        let grace = if self.supervised {
            SUPERVISED_GRACE
        } else {
            TERM_GRACE
        };
        if self.wait_gone(grace).await {
            return;
        }
        // An unresponsive watchdog is killed as a last resort.
        self.signal(Stop::Kill, true);
        if !self.wait_gone(REAP_BOUND).await {
            tracing::warn!(pid = ?self.pid, "extension process did not exit after SIGKILL");
        }
    }
}

impl Drop for ChildProcess {
    fn drop(&mut self) {
        // Synchronous cleanup must also work during executor teardown. A
        // direct child also has kill_on_drop; a supervised one is stopped
        // through its watchdog.
        if !self.try_reap() {
            self.signal(Stop::Kill, false);
        }
    }
}

/// A human-readable account of how a process ended.
pub(crate) fn describe_exit(status: Option<ExitStatus>) -> String {
    match status {
        Some(status) => format!("process ended ({status})"),
        None => "process closed its output".into(),
    }
}
