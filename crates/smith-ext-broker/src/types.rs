//! Broker-native request and response records.
//!
//! Field names, field order and variant shapes mirror the `smith:module`
//! WIT records so [`crate::bounded`] applies identical limits to both.
//! `Debug` never prints URLs, headers, bodies, file bytes, or model text.
use std::fmt;

use serde::{Deserialize, Serialize};

/// Severity of an extension log line; only its length is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum BrokerLogLevel {
    Trace,
    Debug,
    Info,
    Warning,
    Error,
}

/// A relative confined path below a granted root alias.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerFilePath {
    /// Root alias: `workspace` or `plugin-data`.
    pub root: String,
    /// Relative path of normal components only.
    pub path: String,
}

/// Replacement bytes for one confined regular file.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerFileWrite {
    /// Destination.
    pub file: BrokerFilePath,
    /// Complete new contents.
    pub bytes: Vec<u8>,
}
impl fmt::Debug for BrokerFileWrite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrokerFileWrite")
            .field("file", &self.file)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// One request or response header.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerHttpHeader {
    /// Header name, at most 128 bytes.
    pub name: String,
    /// Header value, at most 4096 bytes.
    pub value: String,
}
impl fmt::Debug for BrokerHttpHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrokerHttpHeader")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// Methods available through the broker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum BrokerHttpMethod {
    Get,
    Head,
    Post,
    Put,
    Patch,
    Delete,
    Options,
}
impl From<BrokerHttpMethod> for smith_module::ModuleHttpMethod {
    fn from(method: BrokerHttpMethod) -> Self {
        match method {
            BrokerHttpMethod::Get => Self::Get,
            BrokerHttpMethod::Head => Self::Head,
            BrokerHttpMethod::Post => Self::Post,
            BrokerHttpMethod::Put => Self::Put,
            BrokerHttpMethod::Patch => Self::Patch,
            BrokerHttpMethod::Delete => Self::Delete,
            BrokerHttpMethod::Options => Self::Options,
        }
    }
}

/// One HTTP request, checked against exact host grants before sending.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerHttpRequest {
    /// Method to send.
    pub method: BrokerHttpMethod,
    /// Absolute URL, at most 4096 bytes, without credentials or fragment.
    pub url: String,
    /// At most 64 extension-supplied headers.
    pub headers: Vec<BrokerHttpHeader>,
    /// Request body, at most 1 MiB.
    pub body: Vec<u8>,
}
impl fmt::Debug for BrokerHttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrokerHttpRequest")
            .field("method", &self.method)
            .field("headers", &self.headers.len())
            .field("body", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// A complete bounded HTTP response. Redirects are refused, never followed.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerHttpResponse {
    /// Non-redirect status.
    pub status: u16,
    /// Response headers.
    pub headers: Vec<BrokerHttpHeader>,
    /// Response bytes, at most 1 MiB.
    pub body: Vec<u8>,
}
impl fmt::Debug for BrokerHttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrokerHttpResponse")
            .field("status", &self.status)
            .field("headers", &self.headers.len())
            .field("body", &self.body.len())
            .finish()
    }
}

/// One key-value entry in the extension's isolated data store.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerKvEntry {
    /// Identifier key, at most 128 bytes.
    pub key: String,
    /// Value, at most 64 KiB.
    pub value: Vec<u8>,
}
impl fmt::Debug for BrokerKvEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrokerKvEntry")
            .field("key", &self.key)
            .field("value", &self.value.len())
            .finish()
    }
}

/// Role of one completion message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum BrokerRole {
    System,
    User,
    Assistant,
    Tool,
}
impl From<BrokerRole> for agent_runtime_core::content::Role {
    fn from(role: BrokerRole) -> Self {
        match role {
            BrokerRole::System => Self::System,
            BrokerRole::User => Self::User,
            BrokerRole::Assistant => Self::Assistant,
            BrokerRole::Tool => Self::Tool,
        }
    }
}

/// One text message of a tool-phase completion.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerCompletionMessage {
    /// Message role.
    pub role: BrokerRole,
    /// Message text.
    pub text: String,
}
impl fmt::Debug for BrokerCompletionMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrokerCompletionMessage")
            .field("role", &self.role)
            .field("text", &self.text.len())
            .finish()
    }
}

/// A non-streaming, tool-free completion on the session's model route.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerCompletionRequest {
    /// Optional system text.
    pub system: Option<String>,
    /// At most 64 messages.
    pub messages: Vec<BrokerCompletionMessage>,
    /// Requested output ceiling, 1..=the broker's model output limit.
    pub max_output_tokens: u32,
}
impl fmt::Debug for BrokerCompletionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrokerCompletionRequest")
            .field("messages", &self.messages.len())
            .field("max_output_tokens", &self.max_output_tokens)
            .finish_non_exhaustive()
    }
}

/// Token counter categories reported back to the extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum BrokerCounterKind {
    InputUncached,
    InputCached,
    CacheWrite,
    Output,
    Reasoning,
}

/// One reported usage counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerUsageCounter {
    /// Counter category.
    pub kind: BrokerCounterKind,
    /// Reported value.
    pub value: u64,
}

/// A completed model response with its attributed usage.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerCompletionResponse {
    /// Response text.
    pub text: String,
    /// Provider finish reason.
    pub finish_reason: String,
    /// Token counters; non-token counters are omitted.
    pub usage: Vec<BrokerUsageCounter>,
}
impl fmt::Debug for BrokerCompletionResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrokerCompletionResponse")
            .field("finish_reason", &self.finish_reason)
            .field("usage", &self.usage)
            .finish_non_exhaustive()
    }
}

/// Projects token counters, skipping counters without a broker variant.
pub fn usage_counters(delta: &agent_runtime_core::usage::UsageDelta) -> Vec<BrokerUsageCounter> {
    use agent_runtime_core::usage::CounterKind as K;
    delta
        .iter()
        .filter_map(|(kind, value)| {
            let kind = match kind {
                K::InputUncached => BrokerCounterKind::InputUncached,
                K::InputCached => BrokerCounterKind::InputCached,
                K::CacheWrite => BrokerCounterKind::CacheWrite,
                K::Output => BrokerCounterKind::Output,
                K::Reasoning => BrokerCounterKind::Reasoning,
                // Hosted-search request counts are not token counters.
                K::WebSearchRequests => return None,
            };
            Some(BrokerUsageCounter { kind, value })
        })
        .collect()
}
