//! One multiplexed `smith-ext/1` transport over a child's stdio.
//!
//! A reader task routes responses to waiting host calls and serves
//! extension-to-host requests concurrently, so an extension can call
//! `host/*` services while a host call to it is in flight. A writer task owns
//! stdin. Frames are bounded to [`MAX_MESSAGE_BYTES`] in both directions; an
//! oversized or malformed frame fails the in-flight calls instead of being
//! truncated or guessed at.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};

use crate::ProcessError;
use crate::error::bounded_text;
use crate::host::HostState;
use crate::process::{ChildProcess, LaunchSpec, Launched, describe_exit};
use crate::protocol::{MAX_MESSAGE_BYTES, encode_frame, method};
use crate::stderr::StderrTail;

/// Queued outgoing frames before writers wait for the extension to read.
const WRITE_QUEUE: usize = 64;
/// Extension-to-host requests served at once. Beyond it Smith stops reading
/// the extension's output until one finishes, so a flood costs the extension
/// a full pipe instead of costing Smith memory and worker threads.
const MAX_HOST_REQUESTS: usize = 64;
const EXIT_POLL: Duration = Duration::from_millis(250);
/// How long a graceful stop waits for the extension to exit after `shutdown`.
pub(crate) const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);

type Reply = Result<Value, ProcessError>;

/// A host-to-extension deadline that pauses while the host itself works on
/// the extension's behalf (a brokered model completion is not guest compute).
#[derive(Debug)]
pub(crate) struct CallClock {
    state: Mutex<ClockState>,
}

#[derive(Debug)]
struct ClockState {
    deadline: Instant,
    paused: u32,
    paused_at: Option<Instant>,
}

impl CallClock {
    pub(crate) fn new(budget: Duration) -> Self {
        Self {
            state: Mutex::new(ClockState {
                deadline: Instant::now() + budget,
                paused: 0,
                paused_at: None,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ClockState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Current absolute deadline.
    pub(crate) fn deadline(&self) -> Instant {
        self.lock().deadline
    }

    pub(crate) fn pause(&self) {
        let mut state = self.lock();
        state.paused += 1;
        if state.paused == 1 {
            state.paused_at = Some(Instant::now());
        }
    }

    pub(crate) fn resume(&self) {
        let mut state = self.lock();
        if state.paused == 0 {
            return;
        }
        state.paused -= 1;
        if state.paused == 0
            && let Some(at) = state.paused_at.take()
        {
            state.deadline += at.elapsed();
        }
    }

    /// Completes once the deadline has passed while not paused.
    pub(crate) async fn expired(&self) {
        loop {
            let (deadline, paused) = {
                let state = self.lock();
                (state.deadline, state.paused > 0)
            };
            if paused {
                tokio::time::sleep(Duration::from_millis(25)).await;
                continue;
            }
            if Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
        }
    }
}

/// State shared by the transport tasks and every host caller.
pub(crate) struct Shared {
    label: String,
    writer: mpsc::Sender<Vec<u8>>,
    pending: Mutex<HashMap<String, oneshot::Sender<Reply>>>,
    next_id: AtomicU64,
    closed: watch::Sender<Option<String>>,
    serving: Arc<Semaphore>,
    pub(crate) host: Arc<HostState>,
    pub(crate) stderr: Arc<StderrTail>,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Shared")
            .field("label", &self.label)
            .field("closed", &self.closed.borrow().is_some())
            .finish_non_exhaustive()
    }
}

/// A registered host call; dropping it forgets the pending reply.
pub(crate) struct PendingCall {
    shared: Arc<Shared>,
    id: String,
    receiver: Option<oneshot::Receiver<Reply>>,
}

impl PendingCall {
    /// Waits for the reply. A closed transport reports why it closed.
    pub(crate) async fn reply(mut self) -> Reply {
        let Some(receiver) = self.receiver.take() else {
            return Err(self.shared.closed_error());
        };
        receiver
            .await
            .unwrap_or_else(|_| Err(self.shared.closed_error()))
    }
}

impl Drop for PendingCall {
    fn drop(&mut self) {
        self.shared
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.id);
    }
}

impl Shared {
    pub(crate) fn is_open(&self) -> bool {
        self.closed.borrow().is_none()
    }

    fn closed_error(&self) -> ProcessError {
        ProcessError::Exited(
            self.closed
                .borrow()
                .clone()
                .unwrap_or_else(|| "transport closed".into()),
        )
    }

    fn register(
        self: &Arc<Self>,
        method: &str,
        params: Value,
    ) -> Result<(PendingCall, Vec<u8>), ProcessError> {
        if !self.is_open() {
            return Err(self.closed_error());
        }
        let id = format!("h-{}", self.next_id.fetch_add(1, Ordering::Relaxed) + 1);
        let frame = encode_frame(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))?;
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(id.clone(), sender);
        let call = PendingCall {
            shared: self.clone(),
            id,
            receiver: Some(receiver),
        };
        // A close between the first check and registration would strand it.
        if !self.is_open() {
            return Err(self.closed_error());
        }
        Ok((call, frame))
    }

    /// Sends one request and waits for its reply within `clock`.
    pub(crate) async fn request(
        self: &Arc<Self>,
        method: &str,
        params: Value,
        clock: &CallClock,
    ) -> Reply {
        let (call, frame) = self.register(method, params)?;
        let exchange = async {
            self.writer
                .send(frame)
                .await
                .map_err(|_| self.closed_error())?;
            call.reply().await
        };
        tokio::select! {
            reply = exchange => reply,
            () = clock.expired() => Err(ProcessError::Deadline(method.into())),
        }
    }

    /// Queues one request without waiting for room or for its reply; used for
    /// cached status refreshes, which never block a caller.
    pub(crate) fn request_detached(
        self: &Arc<Self>,
        method: &str,
        params: Value,
    ) -> Result<PendingCall, ProcessError> {
        let (call, frame) = self.register(method, params)?;
        self.writer
            .try_send(frame)
            .map_err(|_| ProcessError::Busy)?;
        Ok(call)
    }

    /// Sends one notification (no reply), waiting at most `within` for room.
    pub(crate) async fn notify(
        &self,
        method: &str,
        params: Value,
        within: Duration,
    ) -> Result<(), ProcessError> {
        if !self.is_open() {
            return Err(self.closed_error());
        }
        let frame = encode_frame(&json!({"jsonrpc": "2.0", "method": method, "params": params}))?;
        match tokio::time::timeout(within, self.writer.send(frame)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(self.closed_error()),
            Err(_) => Err(ProcessError::Deadline(method.into())),
        }
    }

    /// Sends a response frame for an extension-to-host request.
    pub(crate) async fn respond(&self, frame: Vec<u8>) {
        let _ = self.writer.send(frame).await;
    }

    /// Fails every in-flight host call with `error`.
    pub(crate) fn fail_all(&self, error: ProcessError) {
        let pending = std::mem::take(&mut *self.pending.lock().unwrap_or_else(|e| e.into_inner()));
        for (_, sender) in pending {
            let _ = sender.send(Err(error.clone()));
        }
    }

    /// Marks the transport closed and fails every in-flight call.
    pub(crate) fn close(&self, reason: String) {
        let first = self.closed.send_if_modified(|closed| {
            if closed.is_none() {
                *closed = Some(reason.clone());
                true
            } else {
                false
            }
        });
        if first {
            tracing::debug!(module = %self.label, reason = %reason, "extension transport closed");
        }
        self.fail_all(self.closed_error());
    }

    async fn dispatch(self: &Arc<Self>, line: &[u8]) {
        if line.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        let Ok(Value::Object(mut message)) = serde_json::from_slice::<Value>(line) else {
            self.fail_all(ProcessError::Malformed("frame is not a JSON object".into()));
            return;
        };
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            self.fail_all(ProcessError::Malformed("frame is not JSON-RPC 2.0".into()));
            return;
        }
        let id = message.remove("id");
        match (message.remove("method"), id) {
            (Some(Value::String(name)), Some(id)) if id.is_string() || id.is_number() => {
                let params = message.remove("params").unwrap_or(Value::Null);
                let Ok(permit) = self.serving.clone().acquire_owned().await else {
                    return;
                };
                let shared = self.clone();
                tokio::spawn(async move {
                    crate::host::serve(shared, id, name, params).await;
                    drop(permit);
                });
            }
            // Extensions send no notifications in smith-ext/1; ignore them.
            (Some(Value::String(_)), None) => {}
            (None, Some(Value::String(id))) => {
                let sender = self
                    .pending
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&id);
                let Some(sender) = sender else {
                    // A late reply to a call that already timed out.
                    return;
                };
                let reply = match message.remove("error") {
                    Some(error) => Err(extension_error(&error)),
                    None => Ok(message.remove("result").unwrap_or(Value::Null)),
                };
                let _ = sender.send(reply);
            }
            // The extension could not parse or accept a host frame.
            (None, Some(Value::Null) | None) => {
                let detail = message
                    .get("error")
                    .map(extension_error)
                    .map_or_else(|| "unaddressed reply".to_owned(), |error| error.to_string());
                self.fail_all(ProcessError::Protocol(format!(
                    "extension rejected a host message: {detail}"
                )));
            }
            _ => self.fail_all(ProcessError::Malformed("invalid JSON-RPC envelope".into())),
        }
    }
}

fn extension_error(error: &Value) -> ProcessError {
    ProcessError::Extension {
        code: error.get("code").and_then(Value::as_i64).unwrap_or(-32603),
        message: bounded_text(
            error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("extension error"),
            240,
        ),
    }
}

/// A live transport and the process behind it. Dropping it stops the
/// process gracefully in the background.
pub(crate) struct Connection {
    pub(crate) shared: Arc<Shared>,
    process: Arc<ChildProcess>,
    drain_stop: Mutex<Option<oneshot::Sender<()>>>,
    stopped: AtomicBool,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Connection")
            .field("process", &self.process)
            .field("open", &self.shared.is_open())
            .finish()
    }
}

impl Connection {
    /// Starts a process and its transport tasks on the I/O runtime.
    pub(crate) async fn open(
        spec: &LaunchSpec,
        host: Arc<HostState>,
    ) -> Result<Self, ProcessError> {
        let spec = spec.clone();
        let launched = crate::runtime::io()
            .spawn(
                async move { crate::process::launch(&spec).map(|launched| (launched, spec.label)) },
            )
            .await
            .map_err(|_| ProcessError::Spawn("extension launcher failed".into()))??;
        let (
            Launched {
                process,
                stdin,
                stdout,
                stderr,
                drain_stop,
            },
            label,
        ) = launched;
        let (writer, queue) = mpsc::channel(WRITE_QUEUE);
        let shared = Arc::new(Shared {
            label,
            writer,
            pending: Mutex::default(),
            next_id: AtomicU64::new(0),
            closed: watch::Sender::new(None),
            serving: Arc::new(Semaphore::new(MAX_HOST_REQUESTS)),
            host,
            stderr,
        });
        let io = crate::runtime::io();
        io.spawn(write_loop(stdin, queue, Arc::downgrade(&shared)));
        io.spawn(read_loop(shared.clone(), stdout, Arc::downgrade(&process)));
        io.spawn(watch_exit(
            Arc::downgrade(&process),
            Arc::downgrade(&shared),
        ));
        Ok(Self {
            shared,
            process,
            drain_stop: Mutex::new(Some(drain_stop)),
            stopped: AtomicBool::new(false),
        })
    }

    pub(crate) fn is_open(&self) -> bool {
        self.shared.is_open()
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.process.pid()
    }

    pub(crate) fn supervised(&self) -> bool {
        self.process.supervised()
    }

    pub(crate) fn stderr(&self) -> &Arc<StderrTail> {
        &self.shared.stderr
    }

    /// Sends `shutdown`, waits briefly for a clean exit, then SIGTERM and
    /// SIGKILL, and reaps. Idempotent.
    pub(crate) async fn stop(&self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let drain_stop = self
            .drain_stop
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        stop(self.shared.clone(), self.process.clone(), drain_stop).await;
    }
}

async fn stop(
    shared: Arc<Shared>,
    process: Arc<ChildProcess>,
    drain_stop: Option<oneshot::Sender<()>>,
) {
    // One 500 ms grace covers both the `shutdown` reply and the exit.
    let deadline = Instant::now() + SHUTDOWN_GRACE;
    if shared.is_open() {
        let clock = CallClock::new(SHUTDOWN_GRACE);
        let _ = shared.request(method::SHUTDOWN, json!({}), &clock).await;
    }
    if !process
        .wait_exit(deadline.saturating_duration_since(Instant::now()))
        .await
    {
        process.terminate().await;
    }
    shared.close("extension stopped by Smith".into());
    drop(drain_stop);
}

impl Drop for Connection {
    fn drop(&mut self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let shared = self.shared.clone();
        let process = self.process.clone();
        let drain_stop = self
            .drain_stop
            .get_mut()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        crate::runtime::io().spawn(stop(shared, process, drain_stop));
    }
}

enum Frame {
    Line,
    Oversized,
    Eof,
}

/// Reads one newline-terminated frame of at most `max` bytes. An oversized
/// frame is consumed to its newline and reported, never truncated.
async fn read_frame<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    line: &mut Vec<u8>,
    max: usize,
) -> std::io::Result<Frame> {
    line.clear();
    let mut oversized = false;
    let mut seen = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(match (seen, oversized) {
                (false, _) => Frame::Eof,
                (true, true) => Frame::Oversized,
                (true, false) => Frame::Line,
            });
        }
        seen = true;
        let newline = available.iter().position(|&byte| byte == b'\n');
        let (take, used) = match newline {
            Some(index) => (index, index + 1),
            None => (available.len(), available.len()),
        };
        if !oversized {
            if line.len() + take > max {
                oversized = true;
                line.clear();
            } else {
                line.extend_from_slice(&available[..take]);
            }
        }
        reader.consume(used);
        if newline.is_some() {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(if oversized {
                Frame::Oversized
            } else {
                Frame::Line
            });
        }
    }
}

async fn read_loop(shared: Arc<Shared>, stdout: ChildStdout, process: Weak<ChildProcess>) {
    let mut reader = BufReader::with_capacity(64 * 1024, stdout);
    let mut line = Vec::new();
    loop {
        match read_frame(&mut reader, &mut line, MAX_MESSAGE_BYTES).await {
            Ok(Frame::Line) => shared.dispatch(&line).await,
            Ok(Frame::Oversized) => shared.fail_all(ProcessError::Oversized(format!(
                "incoming message exceeds the {MAX_MESSAGE_BYTES} byte limit"
            ))),
            Ok(Frame::Eof) | Err(_) => break,
        }
    }
    // The exit status usually follows the closed output by a moment.
    let mut status = None;
    for _ in 0..20 {
        let Some(process) = process.upgrade() else {
            break;
        };
        if process.try_reap() {
            status = process.exit_status();
            break;
        }
        drop(process);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    shared.close(describe_exit(status));
}

async fn write_loop(
    mut stdin: ChildStdin,
    mut queue: mpsc::Receiver<Vec<u8>>,
    shared: Weak<Shared>,
) {
    while let Some(frame) = queue.recv().await {
        let written = async {
            stdin.write_all(&frame).await?;
            stdin.flush().await
        }
        .await;
        if written.is_err() {
            if let Some(shared) = shared.upgrade() {
                shared.close("extension stopped reading its input".into());
            }
            break;
        }
    }
}

/// Notices the process ending even while an escaped descendant still holds
/// its output open, which would otherwise hide the exit from the reader.
async fn watch_exit(process: Weak<ChildProcess>, shared: Weak<Shared>) {
    loop {
        tokio::time::sleep(EXIT_POLL).await;
        let Some(process) = process.upgrade() else {
            return;
        };
        if process.try_reap() {
            let status = process.exit_status();
            if let Some(shared) = shared.upgrade() {
                shared.close(describe_exit(status));
            }
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frames_are_split_on_newlines_and_oversized_frames_are_skipped_whole() {
        let mut input = Vec::new();
        input.extend_from_slice(b"{\"a\":1}\r\n");
        input.extend(std::iter::repeat_n(b'x', 64));
        input.extend_from_slice(b"\n{\"b\":2}\n");
        let mut reader = BufReader::with_capacity(8, input.as_slice());
        let mut line = Vec::new();
        assert!(matches!(
            read_frame(&mut reader, &mut line, 32).await.unwrap(),
            Frame::Line
        ));
        assert_eq!(line, b"{\"a\":1}");
        assert!(matches!(
            read_frame(&mut reader, &mut line, 32).await.unwrap(),
            Frame::Oversized
        ));
        assert!(matches!(
            read_frame(&mut reader, &mut line, 32).await.unwrap(),
            Frame::Line
        ));
        assert_eq!(line, b"{\"b\":2}");
        assert!(matches!(
            read_frame(&mut reader, &mut line, 32).await.unwrap(),
            Frame::Eof
        ));
    }

    #[tokio::test]
    async fn an_extension_that_never_reads_replies_cannot_queue_unbounded_requests() {
        let (writer, mut queue) = mpsc::channel(1);
        let config = smith_ext_broker::BrokerConfig {
            module_id: "test/ext".into(),
            grants: vec![],
            data_dir: ".".into(),
            host_state_dir: ".".into(),
            limits: Default::default(),
            health: Arc::default(),
        };
        let shared = Arc::new(Shared {
            label: "test/ext".into(),
            writer,
            pending: Mutex::default(),
            next_id: AtomicU64::new(0),
            closed: watch::Sender::new(None),
            serving: Arc::new(Semaphore::new(MAX_HOST_REQUESTS)),
            host: Arc::new(HostState::new(config, None, None)),
            stderr: Arc::new(StderrTail::new("test/ext")),
        });
        let line = br#"{"jsonrpc":"2.0","id":"m-1","method":"host/log","params":{"level":"info","message":"x"}}"#;
        // One reply fits the write queue; every other request keeps its slot.
        for _ in 0..=MAX_HOST_REQUESTS {
            tokio::time::timeout(Duration::from_secs(5), shared.dispatch(line))
                .await
                .expect("requests within the limit are accepted");
        }
        let waiting = tokio::time::timeout(Duration::from_millis(200), shared.dispatch(line)).await;
        assert!(waiting.is_err(), "the reader must stop at the limit");
        queue.recv().await.expect("a queued reply");
        tokio::time::timeout(Duration::from_secs(5), shared.dispatch(line))
            .await
            .expect("reading a reply frees a slot");
    }

    #[tokio::test]
    async fn the_call_clock_pauses_while_the_host_works() {
        let clock = CallClock::new(Duration::from_millis(60));
        clock.pause();
        tokio::time::sleep(Duration::from_millis(120)).await;
        let expired = tokio::time::timeout(Duration::from_millis(30), clock.expired()).await;
        assert!(expired.is_err(), "a paused clock must not expire");
        clock.resume();
        assert!(clock.deadline() > Instant::now());
        tokio::time::timeout(Duration::from_millis(500), clock.expired())
            .await
            .expect("a resumed clock expires");
    }
}
