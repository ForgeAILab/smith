//! Extension-to-host requests (`host/*`), each delegated to the shared
//! capability broker.
//!
//! The broker enforces grants, payload bounds, the tool-phase rule for
//! `host/model.complete`, per-turn model limits, and the model deadline. This
//! module only supplies the phase of the host call in flight, converts wire
//! records, and maps refusals onto typed JSON-RPC errors. A broker fault
//! (an ungranted service, an oversized payload) also fails the host call
//! that was in flight, exactly as in the WASM host.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_runtime_core::content::{ContentPart, Message, Role};
use agent_runtime_core::ids::SessionId;
use agent_runtime_core::tool::InvocationContext;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use smith_ext_broker::{
    BrokerConfig, BrokerError, BrokerFault, BrokerFilePath, BrokerFileWrite, BrokerHost,
    BrokerHttpMethod, BrokerHttpRequest, BrokerKvEntry,
};
use smith_module::{ModuleContext, ModuleHealth};

use crate::connection::{CallClock, Shared};
use crate::protocol::{
    FsReadParams, FsWriteParams, HistoryMessage, HistoryParams, HistoryPart, HistorySnapshot,
    HttpParams, KvGetParams, KvSetParams, LogParams, MAX_MESSAGE_BYTES, capability_name, code,
    encode_frame, method,
};

/// Budget for host services requested while no host call is in flight (for
/// example from an observer handler). Model completions are never available.
const IDLE_BUDGET: Duration = Duration::from_millis(500);

/// The host call an extension's `host/*` requests are attributed to.
#[derive(Clone)]
pub(crate) struct ActivePhase {
    pub(crate) clock: Arc<CallClock>,
    pub(crate) tool_phase: bool,
    pub(crate) session: Option<SessionId>,
    pub(crate) invocation: Option<InvocationContext>,
    pub(crate) health: Arc<ModuleHealth>,
    generation: u64,
}

impl ActivePhase {
    pub(crate) fn new(
        clock: Arc<CallClock>,
        tool_phase: bool,
        session: Option<SessionId>,
        invocation: Option<InvocationContext>,
        health: Arc<ModuleHealth>,
    ) -> Self {
        Self {
            clock,
            tool_phase,
            session,
            invocation,
            health,
            generation: 0,
        }
    }
}

/// Broker state for one mounted instance, shared across process restarts.
pub(crate) struct HostState {
    module: String,
    broker: Mutex<BrokerHost>,
    phase: Mutex<Option<ActivePhase>>,
    generation: AtomicU64,
    fault: Mutex<Option<(u64, BrokerFault)>>,
    refused: Mutex<Option<u64>>,
    last_session: Mutex<Option<SessionId>>,
    idle_health: Arc<ModuleHealth>,
    runtime: Option<tokio::runtime::Handle>,
    diagnosed_idle: AtomicBool,
}

impl std::fmt::Debug for HostState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostState")
            .field("module", &self.module)
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

impl HostState {
    /// `runtime` drives brokered HTTP and model futures; it is the session's
    /// runtime when one is current at mount.
    pub(crate) fn new(
        config: BrokerConfig,
        context: Option<ModuleContext>,
        runtime: Option<tokio::runtime::Handle>,
    ) -> Self {
        let module = config.module_id.clone();
        let idle_health = config.health.clone();
        Self {
            module,
            broker: Mutex::new(BrokerHost::new(config, context)),
            phase: Mutex::new(None),
            generation: AtomicU64::new(0),
            fault: Mutex::new(None),
            refused: Mutex::new(None),
            last_session: Mutex::new(None),
            idle_health,
            runtime,
            diagnosed_idle: AtomicBool::new(false),
        }
    }

    /// Attributes subsequent `host/*` requests to `phase`.
    pub(crate) fn begin(&self, mut phase: ActivePhase) -> u64 {
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        phase.generation = generation;
        if let Some(session) = &phase.session {
            *lock(&self.last_session) = Some(session.clone());
        }
        *lock(&self.fault) = None;
        *lock(&self.refused) = None;
        *lock(&self.phase) = Some(phase);
        generation
    }

    /// Ends `generation`, returning its broker fault and whether a model
    /// request was refused during it.
    pub(crate) fn end(&self, generation: u64) -> (Option<BrokerFault>, bool) {
        let mut phase = lock(&self.phase);
        if phase
            .as_ref()
            .is_some_and(|phase| phase.generation == generation)
        {
            *phase = None;
        }
        drop(phase);
        let fault = lock(&self.fault)
            .take_if(|(owner, _)| *owner == generation)
            .map(|(_, fault)| fault);
        let refused = lock(&self.refused)
            .take_if(|owner| *owner == generation)
            .is_some();
        (fault, refused)
    }

    fn snapshot(&self) -> Option<ActivePhase> {
        lock(&self.phase).clone()
    }

    /// Whether the call with this generation is still in flight.
    fn is_current(&self, generation: u64) -> bool {
        lock(&self.phase)
            .as_ref()
            .is_some_and(|phase| phase.generation == generation)
    }

    /// Records a refusal against the call it belongs to. A request that
    /// outlived its call never touches the call that followed.
    fn record(&self, generation: Option<u64>, fault: Option<BrokerFault>, refused: bool) {
        match generation.filter(|generation| self.is_current(*generation)) {
            Some(generation) => {
                if let Some(fault) = fault {
                    let mut slot = lock(&self.fault);
                    if slot.is_none() {
                        *slot = Some((generation, fault));
                    }
                }
                if refused {
                    *lock(&self.refused) = Some(generation);
                }
            }
            None => {
                if let Some(fault) = fault {
                    tracing::warn!(module = %self.module, fault = %fault, "process extension refused outside a host call");
                    if !self.diagnosed_idle.swap(true, Ordering::Relaxed) {
                        self.idle_health.contribution_diagnostic(
                            "idle-host-call",
                            &format!("refused outside a host call: {fault}"),
                        );
                    }
                }
            }
        }
    }
}

/// A JSON-RPC error returned to the extension.
struct RpcError {
    code: i64,
    message: String,
    data: Value,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>, kind: &str) -> Self {
        Self {
            code,
            message: message.into(),
            data: json!({"kind": kind}),
        }
    }

    fn invalid(message: impl Into<String>) -> Self {
        Self::new(code::INVALID_PARAMS, message, "invalid_input")
    }

    fn into_value(self) -> Value {
        json!({"code": self.code, "message": self.message, "data": self.data})
    }
}

fn broker_error(error: BrokerError) -> RpcError {
    match error {
        BrokerError::CapabilityDenied(capability) => {
            let name = capability_name(capability);
            RpcError {
                code: code::CAPABILITY_DENIED,
                message: format!("capability denied: {name}"),
                data: json!({"kind": "capability_denied", "capability": name}),
            }
        }
        BrokerError::InvalidInput(reason) => RpcError::invalid(reason),
        BrokerError::PayloadTooLarge { field, maximum } => RpcError {
            code: code::PAYLOAD_TOO_LARGE,
            message: format!("payload too large: {field} exceeds {maximum}"),
            data: json!({"kind": "payload_too_large", "field": field, "maximum": maximum}),
        },
        BrokerError::NotFound => RpcError::new(code::NOT_FOUND, "not found", "not_found"),
        BrokerError::Unavailable(reason) => RpcError::new(code::UNAVAILABLE, reason, "unavailable"),
        BrokerError::Io(reason) => RpcError::new(code::IO, reason, "io"),
        BrokerError::Http { status, message } => RpcError {
            code: code::HTTP,
            message,
            data: json!({"kind": "http", "status": status}),
        },
        BrokerError::LimitReached(reason) => {
            RpcError::new(code::LIMIT_REACHED, reason, "limit_reached")
        }
        BrokerError::NotAvailableInPhase => RpcError::new(
            code::NOT_AVAILABLE_IN_PHASE,
            "not available in this phase",
            "not_available_in_phase",
        ),
    }
}

fn params<T: DeserializeOwned>(value: Value) -> Result<T, RpcError> {
    serde_json::from_value(value).map_err(|_| RpcError::invalid("invalid params"))
}

fn decode(text: &str) -> Result<Vec<u8>, RpcError> {
    BASE64
        .decode(text)
        .map_err(|_| RpcError::invalid("invalid base64"))
}

fn http_method(name: &str) -> Result<BrokerHttpMethod, RpcError> {
    Ok(match name.to_ascii_uppercase().as_str() {
        "GET" => BrokerHttpMethod::Get,
        "HEAD" => BrokerHttpMethod::Head,
        "POST" => BrokerHttpMethod::Post,
        "PUT" => BrokerHttpMethod::Put,
        "PATCH" => BrokerHttpMethod::Patch,
        "DELETE" => BrokerHttpMethod::Delete,
        "OPTIONS" => BrokerHttpMethod::Options,
        _ => return Err(RpcError::invalid("unsupported HTTP method")),
    })
}

/// Serves one extension-to-host request and writes its response.
pub(crate) async fn serve(shared: Arc<Shared>, id: Value, name: String, params: Value) {
    let host = shared.host.clone();
    let result = tokio::task::spawn_blocking(move || dispatch(&host, &name, params))
        .await
        .unwrap_or_else(|_| {
            Err(RpcError::new(
                code::INTERNAL,
                "host service worker failed",
                "unavailable",
            ))
        });
    let response = match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error.into_value()}),
    };
    let frame = match encode_frame(&response) {
        Ok(frame) => frame,
        Err(_) => {
            // Oversized responses are refused, never truncated, and fail the
            // host call in flight like any other payload fault.
            let generation = shared.host.snapshot().map(|phase| phase.generation);
            shared.host.record(
                generation,
                Some(BrokerFault::Oversized("response".into())),
                false,
            );
            let error = RpcError {
                code: code::PAYLOAD_TOO_LARGE,
                message: format!("response exceeds the {MAX_MESSAGE_BYTES} byte message limit"),
                data: json!({"kind": "payload_too_large", "field": "response", "maximum": MAX_MESSAGE_BYTES}),
            };
            match encode_frame(&json!({"jsonrpc": "2.0", "id": id, "error": error.into_value()})) {
                Ok(frame) => frame,
                Err(_) => return,
            }
        }
    };
    shared.respond(frame).await;
}

fn dispatch(host: &HostState, name: &str, params_value: Value) -> Result<Value, RpcError> {
    let phase = host.snapshot();
    let mut broker = lock(&host.broker);
    // Another service may have held the broker until this request's call
    // ended; what is left runs with idle authority, never tool-phase spend.
    let phase = phase.filter(|phase| host.is_current(phase.generation));
    match &phase {
        Some(phase) => {
            broker.deadline = phase.clock.deadline();
            broker.tool_phase = phase.tool_phase;
            broker.session = phase.session.clone();
            broker.invocation = phase.invocation.clone();
            broker.model_health = phase.health.clone();
        }
        None => {
            broker.deadline = Instant::now() + IDLE_BUDGET;
            broker.tool_phase = false;
            broker.session = lock(&host.last_session).clone();
            broker.invocation = None;
            broker.model_health = host.idle_health.clone();
        }
    }
    broker.runtime = Some(
        host.runtime
            .clone()
            .unwrap_or_else(|| crate::runtime::io().handle().clone()),
    );
    broker.fault = None;
    broker.model_refused = false;
    let result = serve_method(&mut broker, phase.as_ref(), name, params_value);
    let fault = broker.take_fault();
    let refused = broker.model_refused;
    // Never retain the invocation context past its call.
    broker.invocation = None;
    broker.tool_phase = false;
    drop(broker);
    host.record(phase.as_ref().map(|phase| phase.generation), fault, refused);
    result
}

fn serve_method(
    broker: &mut BrokerHost,
    phase: Option<&ActivePhase>,
    name: &str,
    value: Value,
) -> Result<Value, RpcError> {
    match name {
        method::HOST_LOG => {
            let LogParams { level, message } = params(value)?;
            broker.log(level, message).map_err(broker_error)?;
            Ok(json!({}))
        }
        method::HOST_FS_READ => {
            let FsReadParams { root, path } = params(value)?;
            let bytes = broker
                .fs_read(BrokerFilePath { root, path })
                .map_err(broker_error)?;
            Ok(json!({"bytes_base64": BASE64.encode(bytes)}))
        }
        method::HOST_FS_WRITE => {
            let FsWriteParams {
                root,
                path,
                bytes_base64,
            } = params(value)?;
            let bytes = decode(&bytes_base64)?;
            broker
                .fs_write(BrokerFileWrite {
                    file: BrokerFilePath { root, path },
                    bytes,
                })
                .map_err(broker_error)?;
            Ok(json!({}))
        }
        method::HOST_KV_GET => {
            let KvGetParams { key } = params(value)?;
            let value = broker.kv_get(key).map_err(broker_error)?;
            Ok(json!({"value_base64": value.map(|bytes| BASE64.encode(bytes))}))
        }
        method::HOST_KV_SET => {
            let KvSetParams { key, value_base64 } = params(value)?;
            let value = decode(&value_base64)?;
            broker
                .kv_set(BrokerKvEntry { key, value })
                .map_err(broker_error)?;
            Ok(json!({}))
        }
        method::HOST_HTTP => {
            let HttpParams {
                method,
                url,
                headers,
                body_base64,
            } = params(value)?;
            let request = BrokerHttpRequest {
                method: http_method(&method)?,
                url,
                headers,
                body: decode(&body_base64)?,
            };
            let response = broker.http(request).map_err(broker_error)?;
            Ok(json!({
                "status": response.status,
                "headers": response.headers.iter().map(|header| json!({"name": header.name, "value": header.value})).collect::<Vec<_>>(),
                "body_base64": BASE64.encode(response.body),
            }))
        }
        method::HOST_SESSION_HISTORY => {
            let HistoryParams { limit } = params(value)?;
            let snapshot = broker
                .session_history(limit, |messages| {
                    Ok(HistorySnapshot {
                        messages: project_messages(messages),
                    })
                })
                .map_err(broker_error)?;
            serde_json::to_value(snapshot)
                .map_err(|_| RpcError::new(code::INTERNAL, "history encoding failed", "io"))
        }
        method::HOST_MODEL_COMPLETE => {
            let request = params(value)?;
            // Host time spent completing is not extension compute.
            if let Some(phase) = phase {
                phase.clock.pause();
            }
            let result = broker.complete(request);
            if let Some(phase) = phase {
                phase.clock.resume();
            }
            let response = result.map_err(broker_error)?;
            serde_json::to_value(response)
                .map_err(|_| RpcError::new(code::INTERNAL, "completion encoding failed", "io"))
        }
        _ => Err(RpcError::new(
            code::METHOD_NOT_FOUND,
            format!(
                "unknown host method {:?}",
                crate::error::bounded_text(name, 64)
            ),
            "method_not_found",
        )),
    }
}

fn role(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

/// Projects canonical messages for an extension: redacted reasoning keeps no
/// text, and inline image data is withheld.
pub(crate) fn project_messages(messages: &[Message]) -> Vec<HistoryMessage> {
    messages
        .iter()
        .map(|message| HistoryMessage {
            role: role(message.role),
            content: message.content.iter().filter_map(project_part).collect(),
        })
        .collect()
}

fn project_part(part: &ContentPart) -> Option<HistoryPart> {
    Some(match part {
        ContentPart::Text { text } => HistoryPart::Text { text: text.clone() },
        ContentPart::Reasoning { text, redacted, .. } => HistoryPart::Reasoning {
            text: if *redacted {
                String::new()
            } else {
                text.clone()
            },
            redacted: *redacted,
        },
        ContentPart::Image { url, detail } => HistoryPart::Image {
            url: if url.starts_with("data:") {
                "data:[withheld]".into()
            } else {
                url.clone()
            },
            detail: detail.clone(),
        },
        ContentPart::ToolCall(call) => HistoryPart::ToolCall {
            id: call.id.to_string(),
            name: call.name.clone(),
            arguments_json: call.arguments.to_string(),
        },
        ContentPart::ToolResult(result) => HistoryPart::ToolResult {
            call_id: result.call_id.to_string(),
            name: result.name.clone(),
            content: result.content.iter().filter_map(project_part).collect(),
            is_error: result.is_error,
        },
        #[allow(unreachable_patterns)]
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use smith_ext_broker::{BrokerLimits, CapabilityGrant};
    use smith_module::ModuleCapability;

    fn host(grants: Vec<CapabilityGrant>) -> Arc<HostState> {
        Arc::new(HostState::new(
            BrokerConfig {
                module_id: "test/ext".into(),
                grants,
                data_dir: ".".into(),
                host_state_dir: ".".into(),
                limits: BrokerLimits::default(),
                health: Arc::default(),
            },
            None,
            None,
        ))
    }

    fn phase(tool_phase: bool) -> ActivePhase {
        ActivePhase::new(
            Arc::new(CallClock::new(Duration::from_secs(5))),
            tool_phase,
            None,
            None,
            Arc::default(),
        )
    }

    #[test]
    fn a_queued_request_loses_its_tool_phase_when_the_call_ends() {
        let host = host(vec![CapabilityGrant {
            capability: ModuleCapability::Model,
            roots: vec![],
            hosts: vec![],
            allow_http: false,
        }]);
        let request = json!({
            "messages": [{"role": "user", "text": "hi"}],
            "max_output_tokens": 8,
        });
        // In the tool phase the request gets as far as the missing service.
        let first = host.begin(phase(true));
        let live = dispatch(&host, method::HOST_MODEL_COMPLETE, request.clone());
        assert_eq!(live.unwrap_err().code, code::UNAVAILABLE);

        let busy = lock(&host.broker);
        let queued = {
            let host = host.clone();
            std::thread::spawn(move || dispatch(&host, method::HOST_MODEL_COMPLETE, request))
        };
        std::thread::sleep(Duration::from_millis(100));
        host.end(first);
        let next = host.begin(phase(false));
        drop(busy);
        assert_eq!(
            queued.join().unwrap().unwrap_err().code,
            code::NOT_AVAILABLE_IN_PHASE
        );
        assert_eq!(host.end(next), (None, false));
    }

    #[test]
    fn a_late_fault_neither_blames_nor_hides_the_next_call() {
        let host = host(vec![]);
        let first = host.begin(phase(false));
        host.end(first);
        let next = host.begin(phase(false));
        let late = BrokerFault::Deadline;
        host.record(Some(first), Some(late), true);
        let own = BrokerFault::CapabilityDenied(ModuleCapability::WorkspaceRead);
        host.record(Some(next), Some(own.clone()), false);
        assert_eq!(host.end(next), (Some(own), false));
    }
}
