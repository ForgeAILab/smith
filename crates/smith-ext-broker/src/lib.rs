//! Transport-independent capability broker for Smith extension hosts.
//!
//! Both the WASM component host and the process extension host route every
//! extension service call (`fs.read`, `fs.write`, `kv.get`, `kv.set`, `http`,
//! `session.history`, `model.complete`, `log`) through [`BrokerHost`], so
//! grants, payload bounds, deadlines and spend limits are enforced once.

mod bounds;
mod error;
mod grant;
mod host;
mod types;

pub use bounds::{BoundsError, MAX_PAYLOAD_BYTES, bounded, identifier, revision};
pub use error::{BrokerError, BrokerFault};
pub use grant::{CapabilityGrant, GrantError, NEVER_GRANTED, validate_grants};
pub use host::{
    BrokerConfig, BrokerHost, BrokerLimits, HTTP_DEADLINE, KV_STORE_FILE, MAX_COMPLETION_MESSAGES,
    MAX_HISTORY_MESSAGES, MAX_KV_ENTRIES, MAX_KV_VALUE_BYTES, MAX_LOG_BYTES, MAX_URL_BYTES,
    PLUGIN_DATA_ROOT, SESSION_HISTORY_ROOT, WORKSPACE_ROOT,
};
pub use types::{
    BrokerCompletionMessage, BrokerCompletionRequest, BrokerCompletionResponse, BrokerCounterKind,
    BrokerFilePath, BrokerFileWrite, BrokerHttpHeader, BrokerHttpMethod, BrokerHttpRequest,
    BrokerHttpResponse, BrokerKvEntry, BrokerLogLevel, BrokerRole, BrokerUsageCounter,
    usage_counters,
};
