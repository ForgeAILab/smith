//! Session-owned background task registry and lifecycle management.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use agent_runtime::runtime::{InjectedContent, SessionHandle};
use agent_runtime_core::error::{ErrorKind, RuntimeError};
use agent_runtime_core::ids::SessionId;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncSeekExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, watch};

use crate::journal::EventJournal;

/// Default grace period before SIGKILLing a process group.
const GRACE: Duration = Duration::from_millis(500);

/// Bound for an acknowledged stop, including process cleanup and terminal
/// lifecycle publication.
const STOP_ACK_TIMEOUT: Duration = Duration::from_secs(2);

/// Hard cap on task output spool file size (8 MiB).
pub const MAX_SPOOL_BYTES: usize = 8 * 1024 * 1024;
const TRUNCATION: &[u8] = b"\n[output truncated at 8388608 bytes]\n";

/// Terminal state or running status of a background task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// The process is still running under the session's ownership.
    Running,
    /// The process ended on its own, with its exit code when one was
    /// observable.
    Exited {
        /// The process exit code; absent when it was ended by a signal.
        code: Option<i32>,
    },
    /// `task_stop` (or its host action) terminated the owned group.
    Stopped,
    /// The explicit `timeout_ms` deadline elapsed and the group was killed.
    DeadlineKill,
    /// Session shutdown terminated the group within the grace period.
    Shutdown,
    /// A previous Smith process exited while the task was running; the work
    /// did not survive and was never respawned.
    InterruptedByProcessExit,
}

impl TaskStatus {
    /// Whether the task can no longer produce output or change state.
    pub fn is_terminal(&self) -> bool {
        !matches!(self, TaskStatus::Running)
    }

    /// The snake_case status word used in notifications and machine output.
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskStatus::Running => "running",
            TaskStatus::Exited { .. } => "exited",
            TaskStatus::Stopped => "stopped",
            TaskStatus::DeadlineKill => "deadline_kill",
            TaskStatus::Shutdown => "shutdown",
            TaskStatus::InterruptedByProcessExit => "interrupted_by_process_exit",
        }
    }

    /// The exit code, present only for a normally exited task.
    pub fn exit_code(&self) -> Option<i32> {
        match self {
            TaskStatus::Exited { code } => *code,
            _ => None,
        }
    }
}

/// Metadata describing a background task.
#[derive(Debug, Clone)]
pub struct BackgroundTaskInfo {
    /// Session-scoped, opaque identity returned to the caller.
    pub task_id: String,
    /// The command line the task runs.
    pub command: String,
    /// The working directory it was spawned in.
    pub cwd: PathBuf,
    /// Where its bounded output spool lives.
    pub spool_path: PathBuf,
    /// Running, or the terminal state it reached.
    pub status: TaskStatus,
    /// The explicit deadline, when the caller bounded the task.
    pub timeout_ms: Option<u64>,
}

/// Outcome of reading a slice of spooled task output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskOutputResult {
    /// The task the slice belongs to.
    pub task_id: String,
    /// Status observed when the slice was read.
    pub status: TaskStatus,
    /// The exit code, once the task exited normally.
    pub exit_code: Option<i32>,
    /// Where this slice actually started, clamped to the spool length.
    pub offset: usize,
    /// Pass this back as `offset` to continue reading incrementally.
    pub next_offset: usize,
    /// The decoded slice contents.
    pub output: String,
    /// Whether the spool hit its byte cap and dropped later output.
    pub truncated: bool,
}

/// An entry in the task registry.
struct TaskEntry {
    task_id: String,
    command: String,
    cwd: PathBuf,
    spool_path: PathBuf,
    status: TaskStatus,
    timeout_ms: Option<u64>,
    stop_tx: Option<oneshot::Sender<StopRequest>>,
    completion: watch::Receiver<TaskStatus>,
}

/// One terminal request and the acknowledgement returned after all terminal
/// lifecycle side effects have been published.
struct StopRequest {
    reason: TaskStatus,
    completed: oneshot::Sender<TaskStatus>,
}

/// Session-scoped state in the task registry.
struct SessionTaskState {
    session_handle: Option<SessionHandle>,
    journal: Option<Arc<EventJournal>>,
    spool_dir: PathBuf,
    tasks: HashMap<String, TaskEntry>,
    foreground_background_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

impl SessionTaskState {
    fn new(spool_dir: PathBuf) -> Self {
        Self {
            session_handle: None,
            journal: None,
            spool_dir,
            tasks: HashMap::new(),
            foreground_background_tx: None,
        }
    }
}

struct Handoff<'a> {
    child: Child,
    group_pid: Option<u32>,
    captured: &'a str,
    lines: mpsc::Receiver<String>,
}

/// Captured foreground output and live lines share one file and one byte budget.
struct Spool {
    file: tokio::fs::File,
    remaining: usize,
    truncated: bool,
}

impl Spool {
    async fn create(path: &Path) -> std::io::Result<Self> {
        Ok(Self {
            file: tokio::fs::File::create_new(path).await?,
            remaining: MAX_SPOOL_BYTES,
            truncated: false,
        })
    }

    async fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        if self.truncated {
            return Ok(());
        }
        if bytes.len() <= self.remaining {
            self.remaining -= bytes.len();
            return self.file.write_all(bytes).await;
        }
        // Keep the marker inside the cap, even when the previous write fit exactly.
        self.truncated = true;
        if self.remaining < TRUNCATION.len() {
            self.file
                .seek(std::io::SeekFrom::Start(
                    (MAX_SPOOL_BYTES - TRUNCATION.len()) as u64,
                ))
                .await?;
        } else {
            self.file
                .write_all(&bytes[..self.remaining - TRUNCATION.len()])
                .await?;
        }
        self.file.write_all(TRUNCATION).await?;
        self.file.flush().await
    }
}

/// One host-owned registry managing background shell tasks.
pub struct BackgroundTaskRegistry {
    sessions: RwLock<HashMap<SessionId, Arc<Mutex<SessionTaskState>>>>,
    scrubbed_env_vars: RwLock<Arc<[String]>>,
}

impl Default for BackgroundTaskRegistry {
    fn default() -> Self {
        Self {
            sessions: RwLock::new(HashMap::new()),
            scrubbed_env_vars: RwLock::new(Arc::from([])),
        }
    }
}

impl fmt::Debug for BackgroundTaskRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sessions = self.sessions.read().map(|sessions| sessions.len()).ok();
        let scrubbed_env_vars = self.scrubbed_env_vars.read().map(|vars| vars.len()).ok();
        f.debug_struct("BackgroundTaskRegistry")
            .field("session_count", &sessions)
            .field("scrubbed_env_var_count", &scrubbed_env_vars)
            .finish()
    }
}

impl BackgroundTaskRegistry {
    /// Creates an isolated registry for one composed Smith host.
    pub fn new() -> Self {
        Self::default()
    }

    /// Removes these inherited environment variable names from spawned
    /// background shell commands.
    #[must_use]
    pub fn with_scrubbed_env_vars(self, vars: Arc<[String]>) -> Self {
        self.set_scrubbed_env_vars(vars);
        self
    }

    /// Updates the set of inherited credential environment variable names
    /// removed from spawned background shell commands.
    pub fn set_scrubbed_env_vars(&self, vars: Arc<[String]>) {
        *self
            .scrubbed_env_vars
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = vars;
    }

    fn scrubbed_env_vars(&self) -> Arc<[String]> {
        Arc::clone(
            &self
                .scrubbed_env_vars
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    fn get_or_create_session(&self, session_id: &SessionId) -> Arc<Mutex<SessionTaskState>> {
        let mut map = self.sessions.write().unwrap();
        map.entry(session_id.clone())
            .or_insert_with(|| {
                // Children need not have a registered context. Their session names can
                // recur in another host and are not filesystem path components.
                let default_spool =
                    std::env::temp_dir().join(format!("smith-tasks-{}", uuid::Uuid::new_v4()));
                Arc::new(Mutex::new(SessionTaskState::new(default_spool)))
            })
            .clone()
    }

    /// Binds a session's inbox handle, journal, and spool directory so tasks
    /// started later can notify and persist; hosts call this at session start,
    /// before any task can exist.
    pub fn register_session_context(
        &self,
        session_id: &SessionId,
        session_handle: Option<SessionHandle>,
        journal: Option<Arc<EventJournal>>,
        spool_dir: PathBuf,
    ) {
        let session = self.get_or_create_session(session_id);
        let mut state = session.lock().unwrap();
        state.session_handle = session_handle;
        state.journal = journal;
        state.spool_dir = spool_dir;
    }

    /// Spawns a command as a background shell task.
    pub async fn spawn_background_task(
        &self,
        session_id: &SessionId,
        command: String,
        cwd: PathBuf,
        timeout_ms: Option<u64>,
    ) -> Result<(String, String), RuntimeError> {
        self.start_task(session_id, command, cwd, timeout_ms, None)
            .await
    }

    /// Adopts an already-running child process as a background task.
    ///
    /// The child's stdout/stderr are *not* taken here: by the time a manual
    /// backgrounding signal fires, the foreground `shell` invocation's own
    /// reader tasks already took them, and they are still draining into
    /// `lines`. Taking them again would find nothing and the spool would go
    /// silent from this point on — this is the fix for that bug. `lines`
    /// keeps being drained by the worker exactly as if it had opened the
    /// streams itself.
    // Every parameter is independently meaningful to the handoff; a wrapper
    // struct would just relocate the same fields, not simplify them.
    #[allow(clippy::too_many_arguments)]
    pub async fn adopt_foreground_task(
        &self,
        session_id: &SessionId,
        command: String,
        cwd: PathBuf,
        child: Child,
        group_pid: Option<u32>,
        captured_so_far: &str,
        lines: mpsc::Receiver<String>,
        timeout_ms: Option<u64>,
    ) -> Result<(String, String), RuntimeError> {
        let handoff = Handoff {
            child,
            group_pid,
            captured: captured_so_far,
            lines,
        };
        self.start_task(session_id, command, cwd, timeout_ms, Some(handoff))
            .await
    }

    async fn start_task(
        &self,
        session_id: &SessionId,
        command: String,
        cwd: PathBuf,
        timeout_ms: Option<u64>,
        handoff: Option<Handoff<'_>>,
    ) -> Result<(String, String), RuntimeError> {
        let session = self.get_or_create_session(session_id);
        let (spool_dir, journal, session_handle) = {
            let state = session.lock().unwrap();
            (
                state.spool_dir.clone(),
                state.journal.clone(),
                state.session_handle.clone(),
            )
        };

        tokio::fs::create_dir_all(&spool_dir).await.map_err(|e| {
            RuntimeError::new(ErrorKind::Internal, format!("cannot create spool dir: {e}"))
        })?;
        // History can outlive both the registry and the entire spool directory
        // (including on a fork). Never derive identity from either one's contents.
        // Short, because an agent repeats it in every call; a name that is taken
        // is drawn again. Reserve the file before spawning or publishing: never
        // follow an existing link, truncate someone else's log, or reopen the
        // path to append later.
        let mut attempts = 0;
        let (task_id, filename, spool_path, mut spool) = loop {
            let id = &uuid::Uuid::new_v4().simple().to_string()[..8];
            let filename = format!("task_{id}.log");
            let path = spool_dir.join(&filename);
            match Spool::create(&path).await {
                Ok(spool) => break (format!("task:{id}"), filename, path, spool),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempts < 8 => {
                    attempts += 1;
                }
                Err(e) => {
                    return Err(RuntimeError::internal(format!(
                        "cannot create task spool: {e}"
                    )));
                }
            }
        };
        let (child, group_pid, source) = if let Some(handoff) = handoff {
            spool
                .write(handoff.captured.as_bytes())
                .await
                .map_err(|e| RuntimeError::internal(format!("cannot write spool header: {e}")))?;
            spool
                .file
                .flush()
                .await
                .map_err(|e| RuntimeError::internal(format!("cannot flush spool header: {e}")))?;
            (
                handoff.child,
                handoff.group_pid,
                OutputSource::Lines(handoff.lines),
            )
        } else {
            let mut child = spawn_shell_cmd(&command, &cwd, &self.scrubbed_env_vars())?;
            let source = OutputSource::Streams {
                stdout: child.stdout.take(),
                stderr: child.stderr.take(),
            };
            let group_pid = child.id();
            (child, group_pid, source)
        };

        if let Some(j) = &journal {
            let _ = j.record_task_started(&task_id).await;
        }

        let (stop_tx, stop_rx) = oneshot::channel::<StopRequest>();
        let (completion_tx, completion) = watch::channel(TaskStatus::Running);

        {
            let mut state = session.lock().unwrap();
            state.tasks.insert(
                task_id.clone(),
                TaskEntry {
                    task_id: task_id.clone(),
                    command,
                    cwd,
                    spool_path: spool_path.clone(),
                    status: TaskStatus::Running,
                    timeout_ms,
                    stop_tx: Some(stop_tx),
                    completion,
                },
            );
        }

        tokio::spawn(run_task_worker(
            session,
            task_id.clone(),
            child,
            group_pid,
            source,
            spool_path,
            spool,
            timeout_ms,
            stop_rx,
            completion_tx,
            journal,
            session_handle,
        ));
        Ok((task_id, format!("tasks/{filename}")))
    }

    /// Queries output slice for a task.
    pub async fn get_task_output(
        &self,
        session_id: &SessionId,
        task_id: &str,
        offset: usize,
        limit: usize,
    ) -> Result<TaskOutputResult, RuntimeError> {
        let session = self.get_or_create_session(session_id);
        let (status, spool_path) = {
            let state = session.lock().unwrap();
            let entry = state.tasks.get(task_id).ok_or_else(|| {
                RuntimeError::new(
                    ErrorKind::Tool,
                    format!("unknown background task ID: {task_id}"),
                )
            })?;
            (entry.status.clone(), entry.spool_path.clone())
        };

        let limit = if limit == 0 { 65536 } else { limit };

        let content = if spool_path.exists() {
            tokio::fs::read(&spool_path).await.unwrap_or_default()
        } else {
            Vec::new()
        };

        let file_len = content.len();
        let start = offset.min(file_len);
        let end = (start + limit).min(file_len);
        let slice = &content[start..end];
        let output_text = String::from_utf8_lossy(slice).to_string();
        let truncated = content.ends_with(TRUNCATION);

        Ok(TaskOutputResult {
            task_id: task_id.to_string(),
            status: status.clone(),
            exit_code: status.exit_code(),
            offset: start,
            next_offset: end,
            output: output_text,
            truncated,
        })
    }

    /// Stops a background task by ID. Idempotent if already terminal.
    pub async fn stop_task(
        &self,
        session_id: &SessionId,
        task_id: &str,
    ) -> Result<TaskStatus, RuntimeError> {
        let session = self.get_or_create_session(session_id);
        let (stop_tx, completion) = {
            let mut state = session.lock().unwrap();
            let entry = state.tasks.get_mut(task_id).ok_or_else(|| {
                RuntimeError::new(
                    ErrorKind::Tool,
                    format!("unknown background task ID: {task_id}"),
                )
            })?;

            if entry.status.is_terminal() {
                return Ok(entry.status.clone());
            }

            (entry.stop_tx.take(), entry.completion.clone())
        };

        if let Some(tx) = stop_tx {
            let (completed, acknowledgement) = oneshot::channel();
            let request = StopRequest {
                reason: TaskStatus::Stopped,
                completed,
            };
            let _ = tx.send(request);

            return await_terminal_acknowledgement(
                session_id,
                task_id,
                completion,
                Some(acknowledgement),
            )
            .await;
        }

        await_terminal_acknowledgement(session_id, task_id, completion, None).await
    }

    /// Registers a channel to signal manual backgrounding on a foreground shell call.
    pub fn register_foreground_signal(
        &self,
        session_id: &SessionId,
        tx: tokio::sync::oneshot::Sender<()>,
    ) {
        let session = self.get_or_create_session(session_id);
        let mut state = session.lock().unwrap();
        state.foreground_background_tx = Some(tx);
    }

    /// Triggers manual backgrounding on any active foreground shell call in the session.
    pub fn trigger_manual_backgrounding(&self, session_id: &SessionId) -> bool {
        let session = self.get_or_create_session(session_id);
        let tx = {
            let mut state = session.lock().unwrap();
            state.foreground_background_tx.take()
        };
        if let Some(tx) = tx {
            tx.send(()).is_ok()
        } else {
            false
        }
    }

    /// Lists running background tasks for a session.
    pub fn running_tasks(&self, session_id: &SessionId) -> Vec<BackgroundTaskInfo> {
        let session = self.get_or_create_session(session_id);
        let state = session.lock().unwrap();
        state
            .tasks
            .values()
            .filter(|t| !t.status.is_terminal())
            .map(|t| BackgroundTaskInfo {
                task_id: t.task_id.clone(),
                command: t.command.clone(),
                cwd: t.cwd.clone(),
                spool_path: t.spool_path.clone(),
                status: t.status.clone(),
                timeout_ms: t.timeout_ms,
            })
            .collect()
    }

    /// Stops all running background tasks for a session.
    pub fn stop_all_session_tasks(&self, session_id: &SessionId, reason: TaskStatus) {
        let session = self.get_or_create_session(session_id);
        let txs: Vec<oneshot::Sender<StopRequest>> = {
            let mut state = session.lock().unwrap();
            state
                .tasks
                .values_mut()
                .filter_map(|t| {
                    if !t.status.is_terminal() {
                        t.stop_tx.take()
                    } else {
                        None
                    }
                })
                .collect()
        };

        for tx in txs {
            let (completed, _acknowledgement) = oneshot::channel();
            let _ = tx.send(StopRequest {
                reason: reason.clone(),
                completed,
            });
        }
    }
}

async fn await_terminal_acknowledgement(
    session_id: &SessionId,
    task_id: &str,
    mut completion: watch::Receiver<TaskStatus>,
    acknowledgement: Option<oneshot::Receiver<TaskStatus>>,
) -> Result<TaskStatus, RuntimeError> {
    let wait = async {
        if let Some(acknowledgement) = acknowledgement
            && let Ok(status) = acknowledgement.await
        {
            return Ok(status);
        }

        loop {
            let status = completion.borrow().clone();
            if status.is_terminal() {
                return Ok(status);
            }
            completion.changed().await.map_err(|_| {
                RuntimeError::new(
                    ErrorKind::Internal,
                    format!(
                        "background task {task_id} in session {session_id} lost its completion signal"
                    ),
                )
            })?;
        }
    };

    tokio::time::timeout(STOP_ACK_TIMEOUT, wait)
        .await
        .map_err(|_| {
            RuntimeError::new(
                ErrorKind::Tool,
                format!(
                    "background task {task_id} did not confirm process cleanup within {}ms",
                    STOP_ACK_TIMEOUT.as_millis()
                ),
            )
        })?
}

impl From<TaskStatus> for smith_tools::background::BackgroundTaskStatus {
    fn from(status: TaskStatus) -> Self {
        match status {
            TaskStatus::Running => Self::Running,
            TaskStatus::Exited { code } => Self::Exited { code },
            TaskStatus::Stopped => Self::Stopped,
            TaskStatus::DeadlineKill => Self::DeadlineKill,
            TaskStatus::Shutdown => Self::Shutdown,
            TaskStatus::InterruptedByProcessExit => Self::InterruptedByProcessExit,
        }
    }
}

/// Factory-owned background services shared by a runtime's tools and host
/// lifecycle, but isolated from every other composed runtime in the process.
#[derive(Debug, Clone)]
pub struct BackgroundServices {
    registry: Arc<BackgroundTaskRegistry>,
    host: Arc<dyn smith_tools::background::BackgroundTaskHost>,
}

impl BackgroundServices {
    /// Creates one isolated registry and its tool-facing adapter.
    pub fn new() -> Self {
        let registry = Arc::new(BackgroundTaskRegistry::new());
        let host = Arc::new(RegistryBackgroundTaskHost::new(registry.clone()));
        Self { registry, host }
    }

    /// Removes these inherited environment variable names from spawned
    /// background shell commands.
    #[must_use]
    pub fn with_scrubbed_env_vars(self, vars: Arc<[String]>) -> Self {
        self.registry.set_scrubbed_env_vars(vars);
        self
    }

    /// Concrete lifecycle service used for registration, exit policy, and
    /// shutdown.
    pub fn registry(&self) -> &Arc<BackgroundTaskRegistry> {
        &self.registry
    }

    /// Narrow adapter injected into background-capable built-in tools.
    pub fn host(&self) -> Arc<dyn smith_tools::background::BackgroundTaskHost> {
        self.host.clone()
    }
}

impl Default for BackgroundServices {
    fn default() -> Self {
        Self::new()
    }
}

/// Adapts one explicitly owned [`BackgroundTaskRegistry`] to the tool seam.
#[derive(Debug)]
pub struct RegistryBackgroundTaskHost {
    registry: Arc<BackgroundTaskRegistry>,
}

impl RegistryBackgroundTaskHost {
    /// Binds the adapter to an exact host-owned registry instance.
    pub fn new(registry: Arc<BackgroundTaskRegistry>) -> Self {
        Self { registry }
    }
}

#[async_trait]
impl smith_tools::background::BackgroundTaskHost for RegistryBackgroundTaskHost {
    async fn spawn(
        &self,
        session: SessionId,
        command: String,
        cwd: PathBuf,
        timeout_ms: Option<u64>,
    ) -> Result<smith_tools::background::SpawnedTask, RuntimeError> {
        let (task_id, spool_ref) = self
            .registry
            .spawn_background_task(&session, command, cwd, timeout_ms)
            .await?;
        Ok(smith_tools::background::SpawnedTask { task_id, spool_ref })
    }

    async fn adopt(
        &self,
        session: SessionId,
        command: String,
        cwd: PathBuf,
        child: Child,
        group_pid: Option<u32>,
        captured_so_far: String,
        lines: mpsc::Receiver<String>,
        timeout_ms: Option<u64>,
    ) -> Result<smith_tools::background::SpawnedTask, RuntimeError> {
        let (task_id, spool_ref) = self
            .registry
            .adopt_foreground_task(
                &session,
                command,
                cwd,
                child,
                group_pid,
                &captured_so_far,
                lines,
                timeout_ms,
            )
            .await?;
        Ok(smith_tools::background::SpawnedTask { task_id, spool_ref })
    }

    async fn output(
        &self,
        session: SessionId,
        task_id: String,
        offset: usize,
        limit: usize,
    ) -> Result<smith_tools::background::BackgroundTaskOutput, RuntimeError> {
        let result = self
            .registry
            .get_task_output(&session, &task_id, offset, limit)
            .await?;
        Ok(smith_tools::background::BackgroundTaskOutput {
            status: result.status.into(),
            exit_code: result.exit_code,
            offset: result.offset,
            next_offset: result.next_offset,
            output: result.output,
            truncated: result.truncated,
        })
    }

    async fn stop(
        &self,
        session: SessionId,
        task_id: String,
    ) -> Result<smith_tools::background::BackgroundTaskStatus, RuntimeError> {
        let status = self.registry.stop_task(&session, &task_id).await?;
        Ok(status.into())
    }

    fn register_foreground_signal(&self, session: SessionId) -> Option<oneshot::Receiver<()>> {
        let (tx, rx) = oneshot::channel();
        self.registry.register_foreground_signal(&session, tx);
        Some(rx)
    }
}

fn spawn_shell_cmd(
    command: &str,
    cwd: &Path,
    scrubbed_env_vars: &[String],
) -> Result<Child, RuntimeError> {
    let mut builder = Command::new("sh");
    for var in scrubbed_env_vars {
        builder.env_remove(var);
    }
    builder
        .arg("-c")
        .arg(command)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

    #[cfg(unix)]
    builder.process_group(0);

    builder
        .spawn()
        .map_err(|err| RuntimeError::new(ErrorKind::Tool, format!("cannot run `{command}`: {err}")))
}

#[cfg(unix)]
async fn stop_process_group(child: &mut Child, group: Option<u32>) {
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;

    let Some(group) = group.and_then(|id| i32::try_from(id).ok()) else {
        let _ = child.kill().await;
        return;
    };
    let pid = Pid::from_raw(group);

    let _ = killpg(pid, Signal::SIGTERM);
    if tokio::time::timeout(GRACE, child.wait()).await.is_ok() {
        return;
    }
    let _ = killpg(pid, Signal::SIGKILL);
    let _ = child.wait().await;
}

#[cfg(not(unix))]
async fn stop_process_group(child: &mut Child, _group: Option<u32>) {
    let _ = child.kill().await;
}

/// Stops what is left of a task's group once its shell has been reaped.
///
/// The shell's exit can no longer show that the group is gone, so the spool
/// writer finishing, every process holding the pipe gone, is what each signal
/// waits for. A holder that left the group cannot be signalled; its output
/// stops being spooled instead.
#[cfg(unix)]
async fn stop_lingering_group(group: Option<u32>, writer: &mut tokio::task::JoinHandle<()>) {
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;

    if let Some(group) = group.and_then(|id| i32::try_from(id).ok()) {
        for signal in [Signal::SIGTERM, Signal::SIGKILL] {
            let _ = killpg(Pid::from_raw(group), signal);
            if tokio::time::timeout(GRACE, &mut *writer).await.is_ok() {
                return;
            }
        }
    }
    writer.abort();
}

#[cfg(not(unix))]
async fn stop_lingering_group(_group: Option<u32>, writer: &mut tokio::task::JoinHandle<()>) {
    writer.abort();
}

fn stopped(
    request: Result<StopRequest, oneshot::error::RecvError>,
) -> (TaskStatus, Option<oneshot::Sender<TaskStatus>>) {
    match request {
        Ok(request) => (request.reason, Some(request.completed)),
        Err(_) => (TaskStatus::Stopped, None),
    }
}

/// Where a task worker's output comes from.
///
/// `spawn_background_task` owns a freshly spawned child whose stdout/stderr
/// have never been read, so it hands over the raw streams and this function
/// starts its own reader tasks. `adopt_foreground_task` instead hands over a
/// line channel the foreground `shell` invocation's own reader tasks are
/// already feeding — the child's streams were taken before adoption, so
/// there is nothing left to read from them a second time.
enum OutputSource {
    Streams {
        stdout: Option<tokio::process::ChildStdout>,
        stderr: Option<tokio::process::ChildStderr>,
    },
    Lines(mpsc::Receiver<String>),
}

// One parameter per independently meaningful piece of a task's identity and
// lifecycle wiring; already reduced by one when `stdout`/`stderr` collapsed
// into `source` above.
#[allow(clippy::too_many_arguments)]
async fn run_task_worker(
    session: Arc<Mutex<SessionTaskState>>,
    task_id: String,
    mut child: Child,
    group_pid: Option<u32>,
    source: OutputSource,
    spool_path: PathBuf,
    mut spool: Spool,
    timeout_ms: Option<u64>,
    mut stop_rx: oneshot::Receiver<StopRequest>,
    completion_tx: watch::Sender<TaskStatus>,
    journal: Option<Arc<EventJournal>>,
    session_handle: Option<SessionHandle>,
) {
    let mut lines_rx = match source {
        OutputSource::Streams { stdout, stderr } => {
            let (lines_tx, lines_rx) = mpsc::channel::<String>(256);
            if let Some(stdout) = stdout {
                let tx = lines_tx.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(stdout).lines();
                    while let Ok(Some(line)) = reader.next_line().await {
                        if tx.send(line).await.is_err() {
                            break;
                        }
                    }
                });
            }

            if let Some(stderr) = stderr {
                let tx = lines_tx;
                tokio::spawn(async move {
                    let mut reader = BufReader::new(stderr).lines();
                    while let Ok(Some(line)) = reader.next_line().await {
                        if tx.send(line).await.is_err() {
                            break;
                        }
                    }
                });
            }
            lines_rx
        }
        OutputSource::Lines(lines_rx) => lines_rx,
    };

    let mut writer = tokio::spawn(async move {
        // Keep draining after truncation so a full pipe cannot block the child.
        while let Some(mut line) = lines_rx.recv().await {
            line.push('\n');
            let _ = spool.write(line.as_bytes()).await;
        }
        let _ = spool.file.flush().await;
    });

    let timeout_fut = async {
        if let Some(ms) = timeout_ms {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            true
        } else {
            futures_util::future::pending::<bool>().await
        }
    };

    tokio::pin!(timeout_fut);

    let mut writer_finished = false;
    let (terminal_status, stop_acknowledgement) = tokio::select! {
        status = child.wait() => {
            let code = status.ok().and_then(|s| s.code());
            // The shell is gone, but a process it started with `&` can hold
            // its output open for as long as it runs. Until the spool closes
            // the task is still running, so it must stay stoppable.
            let ended = tokio::select! {
                _ = &mut writer => (TaskStatus::Exited { code }, None),
                request = &mut stop_rx => {
                    stop_lingering_group(group_pid, &mut writer).await;
                    stopped(request)
                }
                _ = &mut timeout_fut => {
                    stop_lingering_group(group_pid, &mut writer).await;
                    (TaskStatus::DeadlineKill, None)
                }
            };
            writer_finished = true;
            ended
        }
        request = &mut stop_rx => {
            stop_process_group(&mut child, group_pid).await;
            stopped(request)
        }
        _ = &mut timeout_fut => {
            stop_process_group(&mut child, group_pid).await;
            (TaskStatus::DeadlineKill, None)
        }
    };

    if !writer_finished {
        let _ = writer.await;
    }

    // Record terminal state in registry
    {
        let mut state = session.lock().unwrap();
        if let Some(entry) = state.tasks.get_mut(&task_id) {
            entry.status = terminal_status.clone();
        }
    }

    // Journal record
    if let Some(j) = &journal {
        let _ = j.record_task_exited(&task_id).await;
    }

    // Read spool tail for inbox notification
    let tail = read_spool_tail(&spool_path).await;

    // Inject terminal notification
    if let Some(handle) = &session_handle {
        let notification = serde_json::json!({
            "type": "background_task_terminal",
            "task_id": task_id,
            "status": terminal_status.as_str(),
            "exit_code": terminal_status.exit_code(),
            "output_tail": tail,
        });

        let content = InjectedContent::text(notification.to_string())
            .must_deliver()
            .ordered_by(format!("{task_id}/terminal"));

        let _ = handle.inject(content);
    }

    completion_tx.send_replace(terminal_status.clone());
    if let Some(completed) = stop_acknowledgement {
        let _ = completed.send(terminal_status);
    }
}

async fn read_spool_tail(path: &Path) -> String {
    let Ok(content) = tokio::fs::read(path).await else {
        return "(no output)".to_string();
    };

    if content.is_empty() {
        return "(no output)".to_string();
    }

    let text = String::from_utf8_lossy(&content);
    let trimmed = text.trim_end();
    if trimmed.len() <= 2000 {
        trimmed.to_string()
    } else {
        let mut start = trimmed.len() - 2000;
        while !trimmed.is_char_boundary(start) {
            start += 1;
        }
        format!("...[truncated]\n{}", &trimmed[start..])
    }
}

#[cfg(test)]
mod tests;
