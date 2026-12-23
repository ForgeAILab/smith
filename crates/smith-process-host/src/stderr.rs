//! What an extension process writes outside the protocol.
//!
//! Inherited, an extension's stderr would land on Smith's terminal and paint
//! over the TUI, so it is always piped and drained here: continuously, so a
//! chatty extension never blocks on a full pipe, and into a bounded tail, so a
//! flood costs a fixed amount of memory. Lines go to the session log, and the
//! tail is what failure diagnostics quote. Values Smith passed to the process
//! through its environment (and values of the scrubbed credential variables)
//! are redacted before a line is stored or logged.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::{oneshot, watch};

/// Most stderr lines retained per extension process.
pub const STDERR_TAIL_LINES: usize = 64;
/// Most stderr bytes retained per extension process, and the longest partial
/// line held before it is broken.
pub const STDERR_TAIL_BYTES: usize = 16 * 1024;
/// The longest stored line, in characters.
const LINE_CHARS: usize = 512;
/// Shorter values are too likely to be ordinary words to redact.
const REDACT_MIN_CHARS: usize = 6;
const REDACTED: &str = "[redacted]";
/// How long the drain keeps reading after the host stops the process.
const STOP_GRACE: Duration = Duration::from_millis(500);
/// How long a diagnostic waits for an exited process's last lines.
const SETTLE: Duration = Duration::from_millis(500);

#[derive(Default)]
struct Tail {
    lines: VecDeque<String>,
    bytes: usize,
}

/// The bounded, redacted stderr tail of one extension process.
pub(crate) struct StderrTail {
    module: String,
    tail: Mutex<Tail>,
    drained: watch::Sender<bool>,
}

impl std::fmt::Debug for StderrTail {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StderrTail")
            .field("module", &self.module)
            .field("lines", &self.lock().lines.len())
            .finish()
    }
}

impl StderrTail {
    pub(crate) fn new(module: impl Into<String>) -> Self {
        Self {
            module: module.into(),
            tail: Mutex::default(),
            drained: watch::Sender::new(false),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Tail> {
        self.tail.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Every retained line, oldest first.
    pub(crate) fn lines(&self) -> Vec<String> {
        self.lock().lines.iter().cloned().collect()
    }

    /// The last `count` retained lines, oldest first.
    pub(crate) fn last(&self, count: usize) -> Vec<String> {
        let tail = self.lock();
        tail.lines
            .iter()
            .skip(tail.lines.len().saturating_sub(count))
            .cloned()
            .collect()
    }

    /// Waits, at most briefly, for the drain to read its final line.
    pub(crate) async fn settled(&self) {
        let mut drained = self.drained.subscribe();
        let _ = tokio::time::timeout(SETTLE, drained.wait_for(|drained| *drained)).await;
    }

    fn push(&self, line: String) {
        tracing::info!(module = %self.module, "process extension stderr: {line}");
        let mut tail = self.lock();
        while !tail.lines.is_empty()
            && (tail.lines.len() >= STDERR_TAIL_LINES
                || tail.bytes + line.len() > STDERR_TAIL_BYTES)
        {
            if let Some(dropped) = tail.lines.pop_front() {
                tail.bytes -= dropped.len();
            }
        }
        tail.bytes += line.len();
        tail.lines.push_back(line);
    }
}

/// Reads `stderr` into `output` until it closes, or until shortly after
/// `stop` fires (or its sender is dropped).
pub(crate) async fn drain(
    mut stderr: impl AsyncRead + Unpin,
    output: Arc<StderrTail>,
    secrets: Vec<String>,
    mut stop: oneshot::Receiver<()>,
) {
    let mut secrets: Vec<String> = secrets
        .into_iter()
        .filter(|secret| secret.chars().count() >= REDACT_MIN_CHARS)
        .collect();
    // A longer secret containing a shorter one must be replaced whole.
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    secrets.dedup();
    let mut buffer = [0; 4096];
    let mut pending = Vec::new();
    let mut deadline = None;
    loop {
        let read = match deadline {
            None => tokio::select! {
                biased;
                _ = &mut stop => {
                    deadline = Some(tokio::time::Instant::now() + STOP_GRACE);
                    continue;
                }
                read = stderr.read(&mut buffer) => read,
            },
            Some(deadline) => {
                match tokio::time::timeout_at(deadline, stderr.read(&mut buffer)).await {
                    Ok(read) => read,
                    Err(_) => break,
                }
            }
        };
        let Ok(count) = read else { break };
        if count == 0 {
            break;
        }
        for &byte in &buffer[..count] {
            if byte == b'\n' {
                emit(&output, &pending, &secrets);
                pending.clear();
            } else {
                pending.push(byte);
                if pending.len() >= STDERR_TAIL_BYTES {
                    emit(&output, &pending, &secrets);
                    pending.clear();
                }
            }
        }
    }
    emit(&output, &pending, &secrets);
    output.drained.send_replace(true);
}

fn emit(output: &StderrTail, bytes: &[u8], secrets: &[String]) {
    if let Some(line) = clean_line(&String::from_utf8_lossy(bytes), secrets) {
        output.push(line);
    }
}

/// What a terminal would leave visible of `raw`, redacted and bounded.
pub(crate) fn clean_line(raw: &str, secrets: &[String]) -> Option<String> {
    let raw = raw.strip_suffix('\r').unwrap_or(raw);
    // A carriage return redraws the line: only the last frame stays visible.
    let raw = raw.rsplit('\r').next().unwrap_or(raw);
    let mut line = strip_escapes(raw);
    for secret in secrets {
        if line.contains(secret.as_str()) {
            line = line.replace(secret.as_str(), REDACTED);
        }
    }
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    Some(if line.chars().count() > LINE_CHARS {
        let mut bounded: String = line.chars().take(LINE_CHARS - 1).collect();
        bounded.push('…');
        bounded
    } else {
        line.to_owned()
    })
}

/// Removes terminal escape sequences and other control characters.
fn strip_escapes(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\u{1b}' => match chars.next() {
                // CSI: parameters and intermediates up to a final byte.
                Some('[') => {
                    for ch in chars.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                // OSC: up to BEL or the string terminator.
                Some(']') => {
                    while let Some(ch) = chars.next() {
                        if ch == '\u{7}' || (ch == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => text.push(' '),
            ch if ch.is_control() => {}
            ch => text.push(ch),
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_lose_escapes_and_secrets_and_stay_bounded() {
        let secrets = vec!["sk-live-123456".to_owned()];
        assert_eq!(
            clean_line(
                "\u{1b}[31merror\u{1b}[0m token=sk-live-123456 \u{1b}]0;title\u{7}done",
                &secrets
            )
            .as_deref(),
            Some("error token=[redacted] done")
        );
        assert_eq!(
            clean_line("spinner 1\rspinner 2\r", &[]).as_deref(),
            Some("spinner 2")
        );
        assert_eq!(clean_line("   \u{1b}[2K  ", &[]), None);
        let long = clean_line(&"x".repeat(LINE_CHARS * 2), &[]).unwrap();
        assert_eq!(long.chars().count(), LINE_CHARS);
    }

    #[tokio::test]
    async fn the_tail_is_bounded_by_lines_and_bytes() {
        let output = Arc::new(StderrTail::new("test"));
        let mut input = String::new();
        for index in 0..200 {
            input.push_str(&format!("line {index}\n"));
        }
        let (_stop, stopped) = oneshot::channel();
        drain(input.as_bytes(), output.clone(), Vec::new(), stopped).await;
        let lines = output.lines();
        assert_eq!(lines.len(), STDERR_TAIL_LINES);
        assert_eq!(lines.last().map(String::as_str), Some("line 199"));
        assert_eq!(output.last(2), ["line 198", "line 199"]);

        let flood = Arc::new(StderrTail::new("flood"));
        let big = format!("{}\n", "y".repeat(400)).repeat(100);
        let (_stop, stopped) = oneshot::channel();
        drain(big.as_bytes(), flood.clone(), Vec::new(), stopped).await;
        let bytes: usize = flood.lines().iter().map(String::len).sum();
        assert!(bytes <= STDERR_TAIL_BYTES);
    }
}
