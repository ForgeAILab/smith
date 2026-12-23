use serde::Serialize;
use std::time::Duration;

/// Per-instance and per-call ceilings. Host configuration may only narrow ABI bounds.
#[derive(Debug, Clone)]
pub struct WasmLimits {
    /// Maximum total linear memory in one store.
    pub memory_bytes: usize,
    /// Tool call deadline.
    pub tool_deadline: Duration,
    /// Describe, mount and pipeline deadline.
    pub component_deadline: Duration,
    /// Status refresh deadline.
    pub status_deadline: Duration,
    /// Aggregate argument/result bytes, no greater than 1 MiB.
    pub payload_bytes: usize,
    /// Maximum model output tokens per call; never above 4096.
    pub model_max_output_tokens: u32,
    /// Maximum model calls per turn per module; never above 4.
    pub model_max_calls_per_turn: u32,
    /// Separate model service deadline; never above 120 seconds.
    pub model_deadline: Duration,
}
impl Default for WasmLimits {
    fn default() -> Self {
        Self {
            memory_bytes: 64 * 1024 * 1024,
            tool_deadline: Duration::from_secs(5),
            component_deadline: Duration::from_millis(500),
            status_deadline: Duration::from_millis(5),
            payload_bytes: 1024 * 1024,
            model_max_output_tokens: 4096,
            model_max_calls_per_turn: 4,
            model_deadline: Duration::from_secs(120),
        }
    }
}

/// Isolated, typed invocation and loading failures. Messages contain no guest secrets.
#[derive(Debug, Clone, thiserror::Error)]
pub enum WasmError {
    /// Guest trapped.
    #[error("module trapped")]
    Trap,
    /// Guest exceeded the epoch deadline.
    #[error("module deadline exceeded")]
    Deadline,
    /// Guest exceeded store resource limits.
    #[error("module memory/resource limit exceeded")]
    Memory,
    /// ABI payload bound exceeded.
    #[error("module payload too large: {0}")]
    OversizedPayload(String),
    /// Invalid declaration or patch.
    #[error("malformed module result: {0}")]
    MalformedResult(String),
    /// Guest requested an ungranted host function.
    #[error("capability denied: {0}")]
    CapabilityDenied(String),
    /// Guest propagated a recoverable model service refusal.
    #[error("module model request refused")]
    ModelRefused,
    /// Repeated failures permanently disabled this session instance.
    #[error("module disabled: {0}")]
    Disabled(String),
    /// Unsupported interface package version.
    #[error(
        "unsupported module interface {found}; supported smith:module@0.1.0 and smith:module@0.2.0"
    )]
    InterfaceVersion {
        /// Found package/version.
        found: String,
    },
    /// Compilation, missing imports or host I/O.
    #[error("module load failed: {0}")]
    Load(String),
}
impl WasmError {
    pub(crate) fn guest(error: wasmtime::Error, memory_denied: bool) -> Self {
        if memory_denied {
            return Self::Memory;
        }
        if error.downcast_ref::<wasmtime::Trap>() == Some(&wasmtime::Trap::Interrupt) {
            Self::Deadline
        } else {
            Self::Trap
        }
    }
}

impl WasmLimits {
    /// The transport-independent broker ceilings carried by these limits.
    pub(crate) fn broker(&self) -> smith_ext_broker::BrokerLimits {
        smith_ext_broker::BrokerLimits {
            payload_bytes: self.payload_bytes,
            model_max_output_tokens: self.model_max_output_tokens,
            model_max_calls_per_turn: self.model_max_calls_per_turn,
            model_deadline: self.model_deadline,
        }
    }
}

impl From<smith_ext_broker::BoundsError> for WasmError {
    fn from(error: smith_ext_broker::BoundsError) -> Self {
        match error {
            smith_ext_broker::BoundsError::Oversized(field) => Self::OversizedPayload(field),
            smith_ext_broker::BoundsError::Malformed(reason) => Self::MalformedResult(reason),
        }
    }
}

impl From<smith_ext_broker::BrokerFault> for WasmError {
    fn from(fault: smith_ext_broker::BrokerFault) -> Self {
        use smith_ext_broker::BrokerFault as F;
        match fault {
            F::CapabilityDenied(capability) => Self::CapabilityDenied(format!("{capability:?}")),
            F::Oversized(field) => Self::OversizedPayload(field),
            F::Malformed(reason) => Self::MalformedResult(reason),
            F::Deadline => Self::Deadline,
        }
    }
}

impl From<smith_ext_broker::GrantError> for WasmError {
    fn from(error: smith_ext_broker::GrantError) -> Self {
        use smith_ext_broker::GrantError as G;
        match error {
            G::ScopesTooLarge => Self::OversizedPayload("grant scopes".into()),
            G::Root(error) => error.into(),
            G::InvalidHost => Self::MalformedResult("invalid exact host or HTTP origin".into()),
            G::NeverGranted(capability) => {
                Self::CapabilityDenied(format!("{capability:?} is never granted in v0.1"))
            }
            G::ExceedsRequest => Self::CapabilityDenied("grant exceeds manifest request".into()),
        }
    }
}

pub(crate) fn bounded<T: Serialize>(value: &T, limits: &WasmLimits) -> Result<(), WasmError> {
    crate::bounds::bounded(value, limits)
}
pub(crate) fn identifier(id: &str) -> Result<(), WasmError> {
    smith_ext_broker::identifier(id).map_err(WasmError::from)
}

// The ABI carries ToolOutcome as one opaque JSON string, not a WIT list/tree.
// Its inner arbitrary JSON keys must not acquire typed-record field limits.
pub(crate) fn bounded_outcome(
    outcome: &agent_runtime_core::tool::ToolOutcome,
    limits: &WasmLimits,
) -> Result<(), WasmError> {
    let bytes = serde_json::to_vec(outcome)
        .map_err(|_| WasmError::MalformedResult("outcome encoding".into()))?;
    if bytes.len() > limits.payload_bytes.min(1024 * 1024) {
        return Err(WasmError::OversizedPayload("tool outcome".into()));
    }
    Ok(())
}

pub(crate) fn revision(revision: &str) -> Result<(), WasmError> {
    smith_ext_broker::revision(revision).map_err(WasmError::from)
}
