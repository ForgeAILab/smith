//! `smith-ext/1` wire records: newline-delimited JSON-RPC 2.0 over stdio.
//!
//! Field names and variant tags mirror `packages/smith-ext-sdk/src/protocol.ts`
//! one-for-one. Host-to-extension records are serialized from host views;
//! extension-to-host records are parsed strictly and validated before use.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use smith_module::ModuleCapability;

/// The only protocol version this host speaks.
pub const PROTOCOL_VERSION: &str = "1";
/// Human-readable protocol name.
pub const PROTOCOL_NAME: &str = "smith-ext/1";
/// Largest message accepted or sent in either direction, newline excluded.
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

/// JSON-RPC error codes this host returns to extensions.
pub(crate) mod code {
    pub(crate) const METHOD_NOT_FOUND: i64 = -32601;
    pub(crate) const INVALID_PARAMS: i64 = -32602;
    pub(crate) const INTERNAL: i64 = -32603;
    pub(crate) const CAPABILITY_DENIED: i64 = -32010;
    pub(crate) const NOT_AVAILABLE_IN_PHASE: i64 = -32011;
    pub(crate) const LIMIT_REACHED: i64 = -32012;
    pub(crate) const PAYLOAD_TOO_LARGE: i64 = -32013;
    pub(crate) const NOT_FOUND: i64 = -32014;
    pub(crate) const UNAVAILABLE: i64 = -32015;
    pub(crate) const IO: i64 = -32016;
    pub(crate) const HTTP: i64 = -32017;
}

/// Method names, host to extension and extension to host.
pub(crate) mod method {
    pub(crate) const INITIALIZE: &str = "initialize";
    pub(crate) const SHUTDOWN: &str = "shutdown";
    pub(crate) const TOOL_CALL: &str = "tool/call";
    pub(crate) const COMMAND_RUN: &str = "command/run";
    pub(crate) const HISTORY_PROJECT: &str = "pipeline/history_project";
    pub(crate) const CONTRIBUTE_CONTEXT: &str = "pipeline/contribute_context";
    pub(crate) const RESOLVE_TOOL_VIEW: &str = "pipeline/resolve_tool_view";
    pub(crate) const INTERCEPT_MODEL: &str = "pipeline/intercept_model";
    pub(crate) const PROCESS_TOOL_OUTPUT: &str = "pipeline/process_tool_output";
    pub(crate) const TURN_COMMIT: &str = "pipeline/turn_commit";
    pub(crate) const OBSERVER_EVENT: &str = "observer/event";
    pub(crate) const WATCHER_POLL: &str = "watcher/poll";
    pub(crate) const STATUS_READ: &str = "status/read";

    pub(crate) const HOST_LOG: &str = "host/log";
    pub(crate) const HOST_FS_READ: &str = "host/fs.read";
    pub(crate) const HOST_FS_WRITE: &str = "host/fs.write";
    pub(crate) const HOST_KV_GET: &str = "host/kv.get";
    pub(crate) const HOST_KV_SET: &str = "host/kv.set";
    pub(crate) const HOST_HTTP: &str = "host/http";
    pub(crate) const HOST_SESSION_HISTORY: &str = "host/session.history";
    pub(crate) const HOST_MODEL_COMPLETE: &str = "host/model.complete";
}

/// Wire name of a capability, as extensions see it in `mount_context.grants`.
pub(crate) fn capability_name(capability: ModuleCapability) -> &'static str {
    use ModuleCapability as C;
    match capability {
        C::WorkspaceRead => "workspace_read",
        C::WorkspaceWrite => "workspace_write",
        C::HostRead => "host_read",
        C::HostWrite => "host_write",
        C::Process => "process",
        C::Network => "network",
        C::ExternalRead => "external_read",
        C::ExternalWrite => "external_write",
        C::DataEgress => "data_egress",
        C::Credential => "credential",
        C::Approval => "approval",
        C::Provider => "provider",
        C::Model => "model",
        C::SessionNotify => "session_notify",
    }
}

// ---------------------------------------------------------------------------
// Handshake

#[derive(Debug, Clone, Serialize)]
pub(crate) struct InitializeParams {
    pub(crate) protocol_version: String,
    pub(crate) mount_context: MountContext,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct MountContext {
    pub(crate) settings: Vec<SettingEntry>,
    pub(crate) plugin_data_root: String,
    pub(crate) posture: Posture,
    pub(crate) has_image_binding: bool,
    pub(crate) has_session_history: bool,
    pub(crate) semantic_summary_enabled: bool,
    pub(crate) max_input_tokens: u32,
    pub(crate) built_in_tools: bool,
    pub(crate) grants: Vec<WireGrant>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct SettingEntry {
    pub(crate) name: String,
    pub(crate) value: WireSettingValue,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub(crate) enum WireSettingValue {
    Text(String),
    Boolean(bool),
    Integer(i64),
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Posture {
    ReadOnly,
    ReadWrite,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct WireGrant {
    pub(crate) capability: String,
    pub(crate) roots: Vec<String>,
    pub(crate) hosts: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct InitializeResult {
    pub(crate) descriptor: WireDescriptor,
    pub(crate) mounted: MountedResult,
}

fn enabled_by_default() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct WireDescriptor {
    pub(crate) id: String,
    pub(crate) revision: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default = "enabled_by_default")]
    pub(crate) default_enabled: bool,
    #[serde(default)]
    pub(crate) requirements: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct PipelineSpec {
    pub(crate) id: String,
    pub(crate) revision: String,
    #[serde(default)]
    pub(crate) before: Vec<String>,
    #[serde(default)]
    pub(crate) after: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Contribution {
    Tool {
        name: String,
        description: String,
        parameters_json: String,
    },
    Command {
        name: String,
        description: String,
    },
    ContextContributor(PipelineSpec),
    HistoryProjector(PipelineSpec),
    ToolViewResolver(PipelineSpec),
    ModelInterceptor(PipelineSpec),
    ToolOutputProcessor(PipelineSpec),
    TurnCommitHook(PipelineSpec),
    Observer {
        name: String,
    },
    Watcher {
        name: String,
    },
    StatusItem {
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum MountedResult {
    Contributions { contributions: Vec<Contribution> },
    Inactive { reason: String },
}

// ---------------------------------------------------------------------------
// Host-to-extension calls

#[derive(Debug, Serialize)]
pub(crate) struct ToolCallParams {
    pub(crate) id: String,
    pub(crate) session: String,
    pub(crate) turn: String,
    pub(crate) request: String,
    pub(crate) call_id: String,
    pub(crate) arguments_json: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct CommandRunParams {
    pub(crate) name: String,
    pub(crate) session: String,
    pub(crate) args: String,
    pub(crate) interactive: bool,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WireMessageState {
    Info,
    Empty,
    Error,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum WireCommandOutcome {
    Message {
        title: String,
        body: String,
        state: WireMessageState,
    },
    SubmitPrompt {
        text: String,
        #[serde(default)]
        display_label: Option<String>,
    },
    NoOp,
}

/// One canonical message projected for an extension. Reasoning marked
/// redacted carries no text, and inline image data is withheld.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct HistoryMessage {
    pub(crate) role: &'static str,
    pub(crate) content: Vec<HistoryPart>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum HistoryPart {
    Text {
        text: String,
    },
    Reasoning {
        text: String,
        redacted: bool,
    },
    Image {
        url: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    ToolCall {
        id: String,
        name: String,
        arguments_json: String,
    },
    ToolResult {
        call_id: String,
        name: String,
        content: Vec<HistoryPart>,
        is_error: bool,
    },
}

/// `host/session.history` result; typed so the broker can bound it.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct HistorySnapshot {
    pub(crate) messages: Vec<HistoryMessage>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ContextViewParams<'a> {
    pub(crate) id: &'a str,
    pub(crate) session: &'a str,
    pub(crate) turn: &'a str,
    pub(crate) history: &'a [HistoryMessage],
    pub(crate) activation: &'a str,
    pub(crate) state: Value,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ContextResult {
    #[serde(default)]
    pub(crate) fragments: Vec<WireFragment>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct WireFragment {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) lane: String,
    #[serde(default)]
    pub(crate) sequence: u64,
    pub(crate) revision: String,
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) cache_class: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct HistoryProjectParams<'a> {
    pub(crate) id: &'a str,
    pub(crate) session: &'a str,
    pub(crate) turn: &'a str,
    pub(crate) messages: &'a [HistoryMessage],
}

#[derive(Debug, Deserialize)]
pub(crate) struct HistoryProjectResult {
    pub(crate) unchanged: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct ToolViewParams<'a> {
    pub(crate) id: &'a str,
    pub(crate) session: &'a str,
    pub(crate) turn: &'a str,
    pub(crate) available_tools: Vec<&'a str>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ToolViewResult {
    #[serde(default)]
    pub(crate) deny: Vec<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ModelInterceptParams<'a> {
    pub(crate) id: &'a str,
    pub(crate) session: &'a str,
    pub(crate) turn: &'a str,
    pub(crate) model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) max_output_tokens: Option<u32>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    pub(crate) stop_sequences: &'a [String],
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct ModelInterceptResult {
    #[serde(default)]
    pub(crate) temperature: Option<f64>,
    #[serde(default)]
    pub(crate) max_output_tokens: Option<u32>,
    /// Accepted for forward compatibility; the host patch has no stop field.
    #[serde(default)]
    pub(crate) stop_sequences: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
pub(crate) struct WireToolCall<'a> {
    pub(crate) id: &'a str,
    pub(crate) name: &'a str,
    pub(crate) arguments_json: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct ToolOutputParams<'a> {
    pub(crate) id: &'a str,
    pub(crate) session: &'a str,
    pub(crate) turn: &'a str,
    pub(crate) request: &'a str,
    pub(crate) call: WireToolCall<'a>,
    pub(crate) outcome: WireOutcome<'a>,
}

/// An inline tool outcome as `protocol.ts` declares it: `content` is always
/// an array, even when empty.
#[derive(Debug, Serialize)]
pub(crate) struct WireOutcome<'a> {
    pub(crate) value: &'a Value,
    pub(crate) content: &'a [agent_runtime_core::content::ContentPart],
    pub(crate) is_error: bool,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ToolOutputResult {
    pub(crate) outcome: agent_runtime_core::tool::ToolOutcome,
}

/// Bounded usage metadata for turn-commit hooks: counts only, no content.
#[derive(Debug, Default, Serialize)]
pub(crate) struct UsageSummary {
    pub(crate) records: usize,
    pub(crate) input_uncached: u64,
    pub(crate) input_cached: u64,
    pub(crate) cache_write: u64,
    pub(crate) output: u64,
    pub(crate) reasoning: u64,
}

#[derive(Debug, Serialize)]
pub(crate) struct TurnCommitParams<'a> {
    pub(crate) id: &'a str,
    pub(crate) session: &'a str,
    pub(crate) turn: &'a str,
    pub(crate) phase: &'static str,
    pub(crate) usage: UsageSummary,
}

#[derive(Debug, Deserialize)]
pub(crate) struct WatcherResult {
    #[serde(default)]
    pub(crate) notices: Vec<WireNotice>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct WireNotice {
    pub(crate) text: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct StatusResult {
    #[serde(default)]
    pub(crate) item: Option<WireStatusItem>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct WireStatusItem {
    pub(crate) name: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) severity: Option<String>,
}

// ---------------------------------------------------------------------------
// Extension-to-host calls

#[derive(Debug, Deserialize)]
pub(crate) struct LogParams {
    pub(crate) level: smith_ext_broker::BrokerLogLevel,
    pub(crate) message: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct FsReadParams {
    pub(crate) root: String,
    pub(crate) path: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct FsWriteParams {
    pub(crate) root: String,
    pub(crate) path: String,
    pub(crate) bytes_base64: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct KvGetParams {
    pub(crate) key: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct KvSetParams {
    pub(crate) key: String,
    pub(crate) value_base64: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct HttpParams {
    pub(crate) method: String,
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) headers: Vec<smith_ext_broker::BrokerHttpHeader>,
    #[serde(default)]
    pub(crate) body_base64: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct HistoryParams {
    pub(crate) limit: u32,
}

/// Encodes one JSON-RPC frame with its trailing newline, refusing (never
/// truncating) a frame above [`MAX_MESSAGE_BYTES`].
pub(crate) fn encode_frame(value: &Value) -> Result<Vec<u8>, crate::ProcessError> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|_| crate::ProcessError::Malformed("unencodable host message".into()))?;
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err(crate::ProcessError::Oversized(format!(
            "outgoing message of {} bytes exceeds the {MAX_MESSAGE_BYTES} byte limit",
            bytes.len()
        )));
    }
    bytes.push(b'\n');
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contributions_parse_with_sdk_tags_and_flattened_pipeline_specs() {
        let mounted: MountedResult = serde_json::from_value(serde_json::json!({
            "kind": "contributions",
            "contributions": [
                {"kind": "tool", "name": "t", "description": "d", "parameters_json": "{}"},
                {"kind": "command", "name": "c", "description": "d"},
                {"kind": "tool_view_resolver", "id": "v", "revision": "1"},
                {"kind": "context_contributor", "id": "x", "revision": "1", "before": ["y"]},
                {"kind": "observer", "name": "o"},
                {"kind": "watcher", "name": "w"},
                {"kind": "status_item", "name": "s"},
            ],
        }))
        .unwrap();
        let MountedResult::Contributions { contributions } = mounted else {
            panic!("contributions expected");
        };
        assert_eq!(contributions.len(), 7);
        assert_eq!(
            contributions[3],
            Contribution::ContextContributor(PipelineSpec {
                id: "x".into(),
                revision: "1".into(),
                before: vec!["y".into()],
                after: vec![],
            })
        );
        let outcome: WireCommandOutcome =
            serde_json::from_value(serde_json::json!({"kind": "no_op"})).unwrap();
        assert!(matches!(outcome, WireCommandOutcome::NoOp));
    }

    #[test]
    fn frames_above_the_limit_are_refused_not_truncated() {
        let small = encode_frame(&serde_json::json!({"a": 1})).unwrap();
        assert_eq!(small.last(), Some(&b'\n'));
        let huge = serde_json::json!({"text": "x".repeat(MAX_MESSAGE_BYTES)});
        assert!(matches!(
            encode_frame(&huge),
            Err(crate::ProcessError::Oversized(_))
        ));
    }

    #[test]
    fn mount_context_serializes_like_the_sdk_expects() {
        let context = MountContext {
            settings: vec![SettingEntry {
                name: "mode".into(),
                value: WireSettingValue::Boolean(true),
            }],
            plugin_data_root: "plugin-data".into(),
            posture: Posture::ReadOnly,
            has_image_binding: false,
            has_session_history: true,
            semantic_summary_enabled: false,
            max_input_tokens: 10,
            built_in_tools: true,
            grants: vec![WireGrant {
                capability: capability_name(ModuleCapability::HostRead).into(),
                roots: vec!["session-history".into()],
                hosts: vec![],
            }],
        };
        let value = serde_json::to_value(&context).unwrap();
        assert_eq!(value["posture"], "read_only");
        assert_eq!(
            value["settings"][0]["value"],
            serde_json::json!({"kind": "boolean", "value": true})
        );
        assert_eq!(value["grants"][0]["capability"], "host_read");
    }
}
