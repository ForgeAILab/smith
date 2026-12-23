//! Typed broker refusals and the invocation faults they imply.
use smith_module::ModuleCapability;

use crate::bounds::BoundsError;

/// A recoverable broker refusal returned to the extension. Messages never
/// contain extension-supplied data, file contents, or credentials.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BrokerError {
    /// The call needs a capability (or scope) that was not granted.
    #[error("capability denied: {0:?}")]
    CapabilityDenied(ModuleCapability),
    /// The request is malformed or names an unknown alias.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// A field or the whole payload exceeded its bound.
    #[error("payload too large: {field} exceeds {maximum}")]
    PayloadTooLarge {
        /// Field that exceeded its bound, or `aggregate`.
        field: String,
        /// The bound that applied.
        maximum: u32,
    },
    /// The confined file or key does not exist.
    #[error("not found")]
    NotFound,
    /// A host service is absent, cancelled, or exceeded its deadline.
    #[error("unavailable: {0}")]
    Unavailable(String),
    /// Confined file I/O failed.
    #[error("i/o failed: {0}")]
    Io(String),
    /// The HTTP transport failed or returned a refused redirect.
    #[error("http failed: {message}")]
    Http {
        /// Response status when one was received.
        status: Option<u16>,
        /// Host-authored description.
        message: String,
    },
    /// A spend or rate limit was reached.
    #[error("limit reached: {0}")]
    LimitReached(String),
    /// The service is unavailable in the current invocation phase.
    #[error("not available in this phase")]
    NotAvailableInPhase,
}

impl BrokerError {
    pub(crate) fn payload(field: impl Into<String>, maximum: usize) -> Self {
        Self::PayloadTooLarge {
            field: field.into(),
            maximum: u32::try_from(maximum).unwrap_or(u32::MAX),
        }
    }
}

/// A refusal that also fails the extension's current invocation and counts
/// toward its session health. Model refusals are never faults.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BrokerFault {
    /// The extension called an ungranted service.
    #[error("capability denied: {0:?}")]
    CapabilityDenied(ModuleCapability),
    /// A payload bound was exceeded.
    #[error("payload too large: {0}")]
    Oversized(String),
    /// A payload was malformed.
    #[error("malformed payload: {0}")]
    Malformed(String),
    /// A host service exceeded the invocation deadline.
    #[error("host service deadline exceeded")]
    Deadline,
}

impl From<BoundsError> for BrokerFault {
    fn from(error: BoundsError) -> Self {
        match error {
            BoundsError::Oversized(field) => Self::Oversized(field),
            BoundsError::Malformed(reason) => Self::Malformed(reason),
        }
    }
}
