//! One mounted extension instance: its process (restarted after a crash),
//! the gate that serializes host calls to it, health accounting with stderr
//! diagnostics, and the cached status items clients render.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use agent_runtime_core::ids::SessionId;
use agent_runtime_core::tool::InvocationContext;
use serde_json::{Value, json};
use smith_module::{ModuleHealth, StatusItem, StatusSeverity};
use tokio::sync::watch;

use crate::ProcessError;
use crate::connection::{CallClock, Connection};
use crate::error::bounded_text;
use crate::host::{ActivePhase, HostState};
use crate::module::ProcessDeadlines;
use crate::process::LaunchSpec;
use crate::protocol::{
    InitializeParams, InitializeResult, MountedResult, PROTOCOL_VERSION, StatusResult,
    WireDescriptor, method,
};
use crate::runtime::io;
use crate::stderr::StderrTail;

/// How long a status reply that missed its render deadline may still update
/// the cache.
const LATE_STATUS: Duration = Duration::from_secs(1);
/// A call that waited at least this long for its turn did not get its budget.
const QUEUED: Duration = Duration::from_millis(10);
/// Stderr lines quoted in a failure diagnostic.
const DIAGNOSTIC_LINES: usize = 3;

/// The last failed invocation of an extension instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessFailure {
    /// Safe description of what failed and why.
    pub reason: String,
    /// Redacted stderr tail captured when it failed, oldest first.
    pub stderr_tail: Vec<String>,
}

/// What a restarted process must declare again, exactly.
#[derive(Debug, Clone)]
pub(crate) struct Expected {
    pub(crate) descriptor: WireDescriptor,
    pub(crate) mounted: MountedResult,
}

/// One host call to the extension.
pub(crate) struct Call {
    pub(crate) label: String,
    pub(crate) method: &'static str,
    pub(crate) params: Value,
    pub(crate) budget: Duration,
    pub(crate) session: Option<SessionId>,
    pub(crate) invocation: Option<InvocationContext>,
    pub(crate) tool_phase: bool,
    pub(crate) refresh_status: bool,
    pub(crate) skip_if_busy: bool,
}

impl Call {
    pub(crate) fn new(
        label: String,
        method: &'static str,
        params: Value,
        budget: Duration,
        session: Option<SessionId>,
    ) -> Self {
        Self {
            label,
            method,
            params,
            budget,
            session,
            invocation: None,
            tool_phase: false,
            refresh_status: true,
            skip_if_busy: false,
        }
    }
}

/// Everything needed to construct an instance after a successful handshake.
pub(crate) struct InstanceParts {
    pub(crate) module_id: String,
    pub(crate) namespace: String,
    pub(crate) spec: LaunchSpec,
    pub(crate) init: InitializeParams,
    pub(crate) expected: Expected,
    pub(crate) deadlines: ProcessDeadlines,
    pub(crate) payload_bytes: usize,
    pub(crate) host: Arc<HostState>,
    pub(crate) connection: Connection,
    pub(crate) parent_health: Arc<ModuleHealth>,
    pub(crate) child_session: bool,
    pub(crate) history_granted: bool,
    pub(crate) status_ids: Vec<String>,
}

/// A live, mounted extension. Contributions hold it; when the last one is
/// dropped (for example on a session rebuild) the process is stopped.
pub struct ProcessInstance {
    module_id: String,
    namespace: String,
    spec: LaunchSpec,
    init: InitializeParams,
    expected: Expected,
    deadlines: ProcessDeadlines,
    payload_bytes: usize,
    host: Arc<HostState>,
    connection: Mutex<Option<Arc<Connection>>>,
    stderr: Mutex<Arc<StderrTail>>,
    gate: tokio::sync::Mutex<()>,
    parent_health: Arc<ModuleHealth>,
    child_session: bool,
    history_granted: bool,
    status_ids: Vec<String>,
    status: Arc<Mutex<BTreeMap<String, StatusItem>>>,
    last_failure: Mutex<Option<ProcessFailure>>,
    stopped: AtomicBool,
    noted: Mutex<std::collections::BTreeSet<String>>,
    restart: Mutex<Option<RestartAttempt>>,
    me: Weak<ProcessInstance>,
}

/// One background restart; callers wait for it at most their own budget.
type RestartAttempt = watch::Receiver<Option<Result<(), ProcessError>>>;

impl std::fmt::Debug for ProcessInstance {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProcessInstance")
            .field("module_id", &self.module_id)
            .field("pid", &self.pid())
            .field("running", &self.is_running())
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// Clears the host phase even when a call future is dropped mid-flight.
struct PhaseGuard<'a> {
    host: &'a HostState,
    generation: Option<u64>,
}

impl PhaseGuard<'_> {
    fn end(mut self) -> (Option<smith_ext_broker::BrokerFault>, bool) {
        self.generation
            .take()
            .map_or((None, false), |generation| self.host.end(generation))
    }
}

impl Drop for PhaseGuard<'_> {
    fn drop(&mut self) {
        if let Some(generation) = self.generation.take() {
            self.host.end(generation);
        }
    }
}

/// Spawns a process, performs the `initialize` handshake, and checks the
/// protocol version. On failure the process is stopped and the error carries
/// the retained stderr tail.
pub(crate) async fn handshake(
    spec: &LaunchSpec,
    host: Arc<HostState>,
    init: &InitializeParams,
    budget: Duration,
    health: Arc<ModuleHealth>,
) -> Result<(Connection, InitializeResult), ProcessError> {
    let connection = Connection::open(spec, host.clone()).await?;
    let clock = Arc::new(CallClock::new(budget));
    let params = serde_json::to_value(init)
        .map_err(|_| ProcessError::Malformed("unencodable mount context".into()))?;
    let guard = PhaseGuard {
        generation: Some(host.begin(ActivePhase::new(clock.clone(), false, None, None, health))),
        host: &host,
    };
    let reply = connection
        .shared
        .request(method::INITIALIZE, params, &clock)
        .await;
    let (fault, _) = guard.end();
    let result = match (reply, fault) {
        (_, Some(fault)) => Err(fault.into()),
        (Ok(value), None) => parse_initialize(value),
        (Err(error), None) => Err(error),
    };
    match result {
        Ok(result) => Ok((connection, result)),
        Err(error) => {
            let error = with_stderr(error, connection.stderr()).await;
            connection.stop().await;
            Err(error)
        }
    }
}

fn parse_initialize(value: Value) -> Result<InitializeResult, ProcessError> {
    let found = value
        .get("protocol_version")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if found != PROTOCOL_VERSION {
        return Err(ProcessError::UnsupportedProtocol {
            found: if found.is_empty() {
                "missing".into()
            } else {
                bounded_text(found, 32)
            },
            supported: PROTOCOL_VERSION.into(),
        });
    }
    serde_json::from_value(value).map_err(|error| {
        ProcessError::Malformed(format!(
            "invalid initialize result: {}",
            bounded_text(&error.to_string(), 200)
        ))
    })
}

/// Appends the last stderr lines to a startup failure.
async fn with_stderr(error: ProcessError, stderr: &StderrTail) -> ProcessError {
    let exited = matches!(error, ProcessError::Exited(_));
    if exited {
        stderr.settled().await;
    }
    let tail = stderr.last(DIAGNOSTIC_LINES);
    if tail.is_empty() {
        return error;
    }
    let tail = tail.join(" | ");
    match error {
        ProcessError::Exited(reason) => ProcessError::Exited(format!("{reason}; stderr: {tail}")),
        ProcessError::Deadline(phase) => {
            ProcessError::Deadline(format!("{phase} (stderr: {tail})"))
        }
        ProcessError::Malformed(reason) => {
            ProcessError::Malformed(format!("{reason}; stderr: {tail}"))
        }
        other => other,
    }
}

impl ProcessInstance {
    pub(crate) fn new(parts: InstanceParts) -> Arc<Self> {
        let stderr = parts.connection.stderr().clone();
        Arc::new_cyclic(|me| Self {
            module_id: parts.module_id,
            namespace: parts.namespace,
            spec: parts.spec,
            init: parts.init,
            expected: parts.expected,
            deadlines: parts.deadlines,
            payload_bytes: parts.payload_bytes,
            host: parts.host,
            connection: Mutex::new(Some(Arc::new(parts.connection))),
            stderr: Mutex::new(stderr),
            gate: tokio::sync::Mutex::new(()),
            parent_health: parts.parent_health,
            child_session: parts.child_session,
            history_granted: parts.history_granted,
            status_ids: parts.status_ids,
            status: Arc::default(),
            last_failure: Mutex::new(None),
            stopped: AtomicBool::new(false),
            noted: Mutex::default(),
            restart: Mutex::new(None),
            me: me.clone(),
        })
    }

    /// Installed module id this instance was mounted for.
    pub fn module_id(&self) -> &str {
        &self.module_id
    }

    /// Process id of the running extension (its watchdog when supervised).
    pub fn pid(&self) -> Option<u32> {
        lock(&self.connection)
            .as_ref()
            .filter(|connection| connection.is_open())
            .and_then(|connection| connection.pid())
    }

    /// Whether the extension process is running and its transport is open.
    pub fn is_running(&self) -> bool {
        lock(&self.connection)
            .as_ref()
            .is_some_and(|connection| connection.is_open())
    }

    /// Whether the running process was started under Smith's watchdog.
    pub fn is_supervised(&self) -> bool {
        lock(&self.connection)
            .as_ref()
            .is_some_and(|connection| connection.supervised())
    }

    /// The redacted stderr tail of the current (or last) process: at most
    /// [`crate::STDERR_TAIL_LINES`] lines and [`crate::STDERR_TAIL_BYTES`].
    pub fn stderr_tail(&self) -> Vec<String> {
        lock(&self.stderr).lines()
    }

    /// The most recent failed invocation, with its stderr tail.
    pub fn last_failure(&self) -> Option<ProcessFailure> {
        lock(&self.last_failure).clone()
    }

    /// Stops the extension: `shutdown`, a 500 ms grace, then SIGTERM, a
    /// 300 ms grace, then SIGKILL, and reap. Later calls fail without
    /// restarting it.
    pub async fn shutdown(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        let connection = lock(&self.connection).take();
        if let Some(connection) = connection {
            connection.stop().await;
        }
    }

    pub(crate) fn namespace(&self) -> &str {
        &self.namespace
    }

    pub(crate) fn deadlines(&self) -> ProcessDeadlines {
        self.deadlines
    }

    pub(crate) fn payload_bytes(&self) -> usize {
        self.payload_bytes
    }

    pub(crate) fn history_granted(&self) -> bool {
        self.history_granted
    }

    pub(crate) fn status_cache(&self) -> Arc<Mutex<BTreeMap<String, StatusItem>>> {
        self.status.clone()
    }

    pub(crate) fn health_for(&self, session: Option<&SessionId>) -> Arc<ModuleHealth> {
        match session {
            Some(session) if self.child_session => self.parent_health.child_session(session),
            _ => self.parent_health.clone(),
        }
    }

    /// Whether calls for `session` are disabled; skips IPC entirely.
    pub(crate) fn disabled_for(&self, session: &SessionId) -> bool {
        self.health_for(Some(session)).failure().is_some()
    }

    /// Records a one-time, non-failing contribution diagnostic.
    pub(crate) fn note_once(&self, key: &str, reason: &str) {
        if lock(&self.noted).insert(key.to_owned()) {
            tracing::info!(module = %self.module_id, key, reason, "process extension notice");
            self.parent_health.contribution_diagnostic(key, reason);
        }
    }

    /// The current transport when it is open; never restarts the process.
    pub(crate) fn live_connection(&self) -> Option<Arc<Connection>> {
        lock(&self.connection)
            .as_ref()
            .filter(|connection| connection.is_open())
            .cloned()
    }

    /// The open transport. After a crash a restart runs in the background,
    /// and the caller waits for it at most `budget`, so a crashed extension
    /// never holds a 500 ms pipeline phase for a full startup deadline.
    ///
    /// A failed restart counts towards `health` even when no caller waited
    /// long enough to see it, so an extension that hangs on every start is
    /// disabled like any other failing one.
    async fn connection(
        &self,
        budget: Duration,
        health: &Arc<ModuleHealth>,
    ) -> Result<Arc<Connection>, ProcessError> {
        if self.stopped.load(Ordering::SeqCst) {
            return Err(ProcessError::Disabled("extension was stopped".into()));
        }
        if let Some(connection) = self.live_connection() {
            return Ok(connection);
        }
        let mut attempt = {
            let mut slot = lock(&self.restart);
            match slot.as_ref() {
                Some(attempt) if attempt.borrow().is_none() => attempt.clone(),
                _ => {
                    let attempt = self.start_restart(health.clone());
                    *slot = Some(attempt.clone());
                    attempt
                }
            }
        };
        let finished = tokio::time::timeout(budget, attempt.wait_for(Option::is_some)).await;
        let outcome = match finished {
            // The crash already counted; waiting on its restart does not.
            Err(_) => return Err(ProcessError::Restarting),
            Ok(Err(_)) => Err(ProcessError::Exited("restart abandoned".into())),
            Ok(Ok(outcome)) => outcome.clone().unwrap_or(Ok(())),
        };
        outcome?;
        self.live_connection()
            .ok_or_else(|| ProcessError::Exited("restarted extension exited".into()))
    }

    fn start_restart(&self, health: Arc<ModuleHealth>) -> RestartAttempt {
        let (sender, receiver) = watch::channel(None);
        let me = self.me.clone();
        io().spawn(async move {
            let outcome = match me.upgrade() {
                Some(instance) => match instance.restart().await {
                    Err(error) if error.counts_as_failure() => {
                        let failed = Err::<(), _>(error.clone());
                        instance.record("restart", &health, &failed).await;
                        Err(ProcessError::RestartFailed(error.to_string()))
                    }
                    outcome => outcome,
                },
                None => Err(ProcessError::Exited("extension instance dropped".into())),
            };
            sender.send_replace(Some(outcome));
        });
        receiver
    }

    async fn restart(&self) -> Result<(), ProcessError> {
        let stale = lock(&self.connection).take();
        drop(stale);
        let (connection, result) = handshake(
            &self.spec,
            self.host.clone(),
            &self.init,
            self.deadlines.initialize,
            self.parent_health.clone(),
        )
        .await?;
        if result.descriptor != self.expected.descriptor || result.mounted != self.expected.mounted
        {
            connection.stop().await;
            return Err(ProcessError::Protocol(
                "extension changed its declarations after restarting".into(),
            ));
        }
        if self.stopped.load(Ordering::SeqCst) {
            connection.stop().await;
            return Err(ProcessError::Disabled("extension was stopped".into()));
        }
        tracing::info!(module = %self.module_id, "process extension restarted");
        let connection = Arc::new(connection);
        *lock(&self.stderr) = connection.stderr().clone();
        *lock(&self.connection) = Some(connection);
        Ok(())
    }

    /// Runs one host call: gate, (re)connect, exchange within the call's
    /// deadline, validate with `parse`, record health, refresh status.
    pub(crate) async fn invoke<T>(
        &self,
        call: Call,
        parse: impl FnOnce(Value) -> Result<T, ProcessError>,
    ) -> Result<T, ProcessError> {
        let health = self.health_for(call.session.as_ref());
        if let Some(reason) = health.failure() {
            return Err(ProcessError::Disabled(reason));
        }
        // One call runs at a time, and a tool may hold the extension for a
        // whole model completion. Hooks and commands wait within their own
        // budget; only tool calls, which the model can issue in parallel,
        // queue for as long as it takes.
        let queued = std::time::Instant::now();
        let _gate = if call.skip_if_busy {
            self.gate.try_lock().map_err(|_| ProcessError::Busy)?
        } else if call.tool_phase {
            self.gate.lock().await
        } else {
            match tokio::time::timeout(call.budget, self.gate.lock()).await {
                Ok(gate) => gate,
                Err(_) => {
                    self.note_skipped(&health, call.method, &call.label);
                    return Err(ProcessError::Busy);
                }
            }
        };
        let waited = if call.tool_phase {
            Duration::ZERO
        } else {
            queued.elapsed()
        };
        if let Some(reason) = health.failure() {
            return Err(ProcessError::Disabled(reason));
        }
        let Call {
            label,
            method,
            params,
            budget,
            session,
            invocation,
            tool_phase,
            refresh_status,
            skip_if_busy: _,
        } = call;
        let result = self
            .exchange(
                method,
                params,
                budget.saturating_sub(waited),
                session,
                invocation,
                tool_phase,
                &health,
            )
            .await
            .and_then(parse);
        // Time lost behind another call must not be charged to the extension:
        // three such hooks in a row would disable a healthy one.
        let result = match result {
            Err(ProcessError::Deadline(_)) if waited >= QUEUED => {
                self.note_skipped(&health, method, &label);
                Err(ProcessError::Busy)
            }
            result => result,
        };
        self.record(&label, &health, &result).await;
        if refresh_status && health.failure().is_none() {
            self.refresh_status().await;
        }
        result
    }

    /// Reports a hook that did not run because the extension was busy. It is no
    /// failure of the extension, but the hook may be a restriction the user
    /// relies on. A command tells its caller itself.
    fn note_skipped(&self, health: &ModuleHealth, method: &str, label: &str) {
        if !method.starts_with("pipeline/") {
            return;
        }
        tracing::warn!(module = %self.module_id, hook = label, "process extension hook skipped: busy");
        health.contribution_diagnostic(
            label,
            "skipped at least once because the extension was busy with another call; the turn went on without it",
        );
    }

    #[allow(clippy::too_many_arguments)]
    async fn exchange(
        &self,
        method: &'static str,
        params: Value,
        budget: Duration,
        session: Option<SessionId>,
        invocation: Option<InvocationContext>,
        tool_phase: bool,
        health: &Arc<ModuleHealth>,
    ) -> Result<Value, ProcessError> {
        // A restart after a crash spends the same per-phase budget.
        let started = std::time::Instant::now();
        let connection = self.connection(budget, health).await?;
        let clock = Arc::new(CallClock::new(budget.saturating_sub(started.elapsed())));
        let guard = PhaseGuard {
            generation: Some(self.host.begin(ActivePhase::new(
                clock.clone(),
                tool_phase,
                session,
                invocation,
                health.clone(),
            ))),
            host: &self.host,
        };
        let reply = connection.shared.request(method, params, &clock).await;
        let (fault, refused) = guard.end();
        match (reply, fault) {
            (_, Some(fault)) => Err(fault.into()),
            (Err(ProcessError::Extension { .. }), None) if refused => {
                Err(ProcessError::ModelRefused)
            }
            (reply, None) => reply,
        }
    }

    async fn record<T>(
        &self,
        label: &str,
        health: &ModuleHealth,
        result: &Result<T, ProcessError>,
    ) {
        let error = match result {
            Ok(_) | Err(ProcessError::ModelRefused) => {
                health.record_success();
                return;
            }
            Err(error) if !error.counts_as_failure() => return,
            Err(error) => error,
        };
        let stderr = lock(&self.stderr).clone();
        if matches!(error, ProcessError::Exited(_)) {
            stderr.settled().await;
        }
        let tail = stderr.lines();
        let reason = bounded_text(&format!("{label} failed: {error}"), 400);
        let quoted = stderr.last(DIAGNOSTIC_LINES);
        let detail = if quoted.is_empty() {
            reason.clone()
        } else {
            bounded_text(&format!("{reason}; stderr: {}", quoted.join(" | ")), 512)
        };
        tracing::warn!(module = %self.module_id, error = %error, "process extension invocation failed");
        health.contribution_diagnostic("last-failure", &detail);
        *lock(&self.last_failure) = Some(ProcessFailure {
            reason,
            stderr_tail: tail,
        });
        if health.record_failure(detail) {
            lock(&self.status).clear();
            if !self.child_session {
                // A disabled extension never runs again this session.
                let connection = lock(&self.connection).take();
                if let Some(connection) = connection {
                    io().spawn(async move { connection.stop().await });
                }
            }
        }
    }

    /// Refreshes cached status items. Rendering never waits on IPC: this
    /// waits at most the status deadline, and a reply that arrives later
    /// still updates the cache.
    pub(crate) async fn refresh_status(&self) {
        if self.status_ids.is_empty() {
            return;
        }
        let Some(connection) = self.live_connection() else {
            return;
        };
        let mut calls = Vec::new();
        for id in &self.status_ids {
            match connection
                .shared
                .request_detached(method::STATUS_READ, json!({"id": id}))
            {
                Ok(call) => calls.push((id.clone(), call)),
                Err(_) => break,
            }
        }
        if calls.is_empty() {
            return;
        }
        let cache = self.status.clone();
        let namespace = self.namespace.clone();
        let health = self.parent_health.clone();
        let task = io().spawn(async move {
            for (id, call) in calls {
                match tokio::time::timeout(LATE_STATUS, call.reply()).await {
                    Ok(Ok(value)) => apply_status(&cache, &namespace, &id, value, &health),
                    Ok(Err(error)) => {
                        tracing::debug!(status = %id, error = %error, "status refresh failed");
                    }
                    Err(_) => {}
                }
            }
        });
        let _ = tokio::time::timeout(self.deadlines.status, task).await;
    }
}

fn apply_status(
    cache: &Mutex<BTreeMap<String, StatusItem>>,
    namespace: &str,
    id: &str,
    value: Value,
    health: &ModuleHealth,
) {
    if health.failure().is_some() {
        return;
    }
    let refuse = |reason: &str| {
        health.contribution_diagnostic(&format!("status.{id}"), reason);
    };
    let Ok(result) = serde_json::from_value::<StatusResult>(value) else {
        refuse("malformed status item");
        return;
    };
    let Some(item) = result.item else {
        lock(cache).remove(id);
        return;
    };
    if item.name != id {
        refuse("status item name does not match its declaration");
        return;
    }
    if item.label.chars().count() > smith_module::MAX_STATUS_LABEL_CHARS {
        refuse("status label exceeds 80 characters");
        return;
    }
    let severity = match item.severity.as_deref() {
        None => None,
        Some("info") => Some(StatusSeverity::Info),
        Some("warning") => Some(StatusSeverity::Warning),
        Some("error") => Some(StatusSeverity::Error),
        Some(_) => {
            refuse("unknown status severity");
            return;
        }
    };
    lock(cache).insert(
        id.to_owned(),
        StatusItem::new(format!("{namespace}.{id}"), item.label, severity),
    );
}
