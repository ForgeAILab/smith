//! Typed process-host failures. Messages never contain credentials; any
//! extension-authored text is bounded before it is stored.
use smith_ext_broker::BrokerFault;

/// Why loading, mounting, or one invocation of a process extension failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProcessError {
    /// The host-supplied configuration is unusable.
    #[error("invalid process extension configuration: {0}")]
    Config(String),
    /// The extension process (or its watchdog) could not be started.
    #[error("failed to start extension process: {0}")]
    Spawn(String),
    /// No supported JavaScript runtime is installed or configured.
    #[error("{0}")]
    RuntimeNotFound(String),
    /// The extension speaks a protocol version this host does not support.
    #[error(
        "unsupported smith-ext protocol version {found:?}; this host supports version {supported:?}"
    )]
    UnsupportedProtocol {
        /// Version the extension reported.
        found: String,
        /// Version this host speaks.
        supported: String,
    },
    /// The extension broke a protocol rule, for example a duplicate name.
    #[error("extension protocol violation: {0}")]
    Protocol(String),
    /// A message exceeded its bound; it was refused, never truncated.
    #[error("extension message too large: {0}")]
    Oversized(String),
    /// A message was not valid JSON-RPC or had the wrong shape.
    #[error("malformed extension message: {0}")]
    Malformed(String),
    /// The extension did not answer within its deadline.
    #[error("extension {0} deadline exceeded")]
    Deadline(String),
    /// The extension process exited or closed its output.
    #[error("extension process exited: {0}")]
    Exited(String),
    /// The extension answered with a JSON-RPC error.
    #[error("extension returned error {code}: {message}")]
    Extension {
        /// JSON-RPC error code.
        code: i64,
        /// Bounded extension-authored message.
        message: String,
    },
    /// The extension called an ungranted Smith service.
    #[error("capability denied: {0}")]
    CapabilityDenied(String),
    /// Three consecutive failures disabled the extension for this session.
    #[error("extension disabled: {0}")]
    Disabled(String),
    /// A brokered model request was refused (recoverable, not a failure).
    #[error("module model request refused")]
    ModelRefused,
    /// Another call held the extension for this call's whole budget.
    #[error("extension is busy with another call")]
    Busy,
    /// The host cancelled the invocation.
    #[error("extension invocation cancelled")]
    Cancelled,
    /// The extension is restarting after a crash that was already counted.
    #[error("extension is restarting")]
    Restarting,
    /// A restart failed. The restart itself recorded it, once, however many
    /// calls were waiting.
    #[error("extension restart failed: {0}")]
    RestartFailed(String),
}

impl ProcessError {
    /// Whether this outcome counts toward the consecutive-failure budget.
    pub(crate) fn counts_as_failure(&self) -> bool {
        !matches!(
            self,
            Self::Disabled(_)
                | Self::ModelRefused
                | Self::Busy
                | Self::Cancelled
                | Self::Restarting
                | Self::RestartFailed(_)
        )
    }
}

impl From<BrokerFault> for ProcessError {
    fn from(fault: BrokerFault) -> Self {
        match fault {
            BrokerFault::CapabilityDenied(capability) => {
                Self::CapabilityDenied(crate::protocol::capability_name(capability).into())
            }
            BrokerFault::Oversized(field) => Self::Oversized(field),
            BrokerFault::Malformed(reason) => Self::Malformed(reason),
            BrokerFault::Deadline => Self::Deadline("host service".into()),
        }
    }
}

/// Bounds untrusted text for diagnostics: control characters removed, at
/// most `limit` characters.
pub(crate) fn bounded_text(text: &str, limit: usize) -> String {
    let mut out: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(limit)
        .collect();
    if text.chars().count() > limit {
        out.pop();
        out.push('…');
    }
    out
}
