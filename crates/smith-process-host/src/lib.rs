//! Capability-brokered subprocess extension host for Smith (`smith-ext/1`).
//!
//! A process extension is an ordinary OS process (Bun, Node, Deno, Python, a
//! native binary) speaking newline-delimited JSON-RPC 2.0 over stdio. This
//! crate adapts one onto [`smith_module::Module`], so its tools, executable
//! slash commands, all six harness pipeline phases, observers, watchers, and
//! status items mount through the same factory as compiled-in and WASM
//! modules.
//!
//! The tier is honest: a process extension has ambient OS visibility and is
//! recorded as [`smith_module::ModuleOrigin::ProcessHost`], never as
//! sandboxed. What Smith does control:
//!
//! - every Smith service (`host/fs.*`, `host/kv.*`, `host/http`,
//!   `host/session.history`, `host/model.complete`, `host/log`) passes through
//!   the shared [`smith_ext_broker::BrokerHost`], with exact grants, payload
//!   bounds, per-turn model limits, and the tool-phase rule for completions;
//! - every message in either direction is bounded to [`MAX_MESSAGE_BYTES`],
//!   and every call to the extension has a per-phase deadline;
//! - the process runs under Smith's watchdog, without Smith's resolved
//!   credentials in its environment, with stderr drained off the terminal,
//!   stripped of escapes, redacted, logged, and kept as a bounded tail;
//! - a crash, EOF, timeout, malformed or oversized message fails only that
//!   invocation, and three consecutive failures disable the extension for the
//!   session.

mod adapters;
mod connection;
mod error;
mod host;
mod instance;
mod module;
mod process;
mod protocol;
mod runtime;
mod stderr;

pub use error::ProcessError;
pub use instance::{ProcessFailure, ProcessInstance};
pub use module::{
    LaunchGuard, MAX_MODULE_ID_BYTES, ProcessDeadlines, ProcessModule, ProcessModuleConfig,
    valid_module_id,
};
pub use protocol::{MAX_MESSAGE_BYTES, PROTOCOL_NAME, PROTOCOL_VERSION};
pub use runtime::{SUPPORTED_JS_RUNTIMES, js_runtime_command, resolve_js_runtime};
pub use smith_ext_broker::{BrokerLimits, CapabilityGrant};
pub use stderr::{STDERR_TAIL_BYTES, STDERR_TAIL_LINES};
