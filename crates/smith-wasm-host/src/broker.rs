//! WASM store data: the shared capability broker plus wasmtime resource accounting.
//!
//! Every host import delegates to [`smith_ext_broker::BrokerHost`], which the
//! process extension host shares. This file only converts WIT records and maps
//! broker refusals and faults onto `smith:module` host errors and [`WasmError`].
#[cfg(test)]
use crate::CapabilityGrant;
use crate::bindings::smith::module::{host, types as w};
use crate::{WasmError, WasmLimits};
use smith_ext_broker::{
    BrokerCompletionMessage, BrokerCompletionRequest, BrokerConfig, BrokerCounterKind, BrokerError,
    BrokerFilePath, BrokerFileWrite, BrokerHost, BrokerHttpHeader, BrokerHttpMethod,
    BrokerHttpRequest, BrokerKvEntry, BrokerLogLevel, BrokerRole,
};
#[cfg(test)]
use smith_module::ModuleCapability as C;
use smith_module::ModuleContext;
use std::ops::{Deref, DerefMut};
use wasmtime::{ResourceLimiter, StoreLimits, StoreLimitsBuilder};

/// Broker state lives in `core` (deadline, session, phase, invocation, grants);
/// `limits` and `failure` stay WASM-typed for the adapter and health counters.
pub(crate) struct Broker {
    core: BrokerHost,
    pub limits: WasmLimits,
    resources: StoreLimits,
    pub memory_denied: bool,
    pub failure: Option<WasmError>,
}
impl Deref for Broker {
    type Target = BrokerHost;
    fn deref(&self) -> &BrokerHost {
        &self.core
    }
}
impl DerefMut for Broker {
    fn deref_mut(&mut self) -> &mut BrokerHost {
        &mut self.core
    }
}
impl Broker {
    pub(crate) fn new(config: &crate::WasmModuleConfig, context: Option<ModuleContext>) -> Self {
        Self {
            core: BrokerHost::new(
                BrokerConfig {
                    module_id: config.module_id.clone(),
                    grants: config.granted_capabilities.clone(),
                    data_dir: config.data_dir.clone(),
                    host_state_dir: config.host_state_dir.clone(),
                    limits: config.limits.broker(),
                    health: config.session_health.clone(),
                },
                context,
            ),
            resources: StoreLimitsBuilder::new()
                .memory_size(config.limits.memory_bytes)
                .table_elements(4096)
                .instances(16)
                .tables(16)
                .memories(1)
                .trap_on_grow_failure(true)
                .build(),
            limits: config.limits.clone(),
            memory_denied: false,
            failure: None,
        }
    }
    /// Moves a broker fault into the invocation failure and maps the refusal.
    fn settle<T>(&mut self, result: Result<T, BrokerError>) -> Result<T, w::HostError> {
        if let Some(fault) = self.core.take_fault() {
            self.failure = Some(fault.into());
        }
        result.map_err(host_error)
    }
    pub(crate) fn check<T: serde::Serialize>(&mut self, value: &T) -> Result<(), w::HostError> {
        let result = self.core.check(value);
        self.settle(result)
    }
}
impl ResourceLimiter for Broker {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let result = self.resources.memory_growing(current, desired, maximum);
        if !matches!(result, Ok(true)) {
            self.memory_denied = true;
        }
        result
    }
    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let result = self.resources.table_growing(current, desired, maximum);
        if !matches!(result, Ok(true)) {
            self.memory_denied = true;
        }
        result
    }
    fn instances(&self) -> usize {
        16
    }
    fn tables(&self) -> usize {
        16
    }
    fn memories(&self) -> usize {
        1
    }
}
impl w::Host for Broker {}

fn host_error(error: BrokerError) -> w::HostError {
    match error {
        BrokerError::CapabilityDenied(capability) => {
            w::HostError::CapabilityDenied(crate::projection::capability(capability))
        }
        BrokerError::InvalidInput(reason) => w::HostError::InvalidInput(reason),
        BrokerError::PayloadTooLarge { field, maximum } => {
            w::HostError::PayloadTooLarge(w::PayloadLimit { field, maximum })
        }
        BrokerError::NotFound => w::HostError::NotFound,
        BrokerError::Unavailable(reason) => w::HostError::Unavailable(reason),
        BrokerError::Io(reason) => w::HostError::Io(reason),
        BrokerError::Http { status, message } => {
            w::HostError::Http(w::HttpFailure { status, message })
        }
        BrokerError::LimitReached(reason) => w::HostError::LimitReached(reason),
        BrokerError::NotAvailableInPhase => w::HostError::NotAvailableInPhase,
    }
}
fn file_path(file: w::FilePath) -> BrokerFilePath {
    BrokerFilePath {
        root: file.root,
        path: file.path,
    }
}
fn headers(headers: Vec<w::HttpHeader>) -> Vec<BrokerHttpHeader> {
    headers
        .into_iter()
        .map(|header| BrokerHttpHeader {
            name: header.name,
            value: header.value,
        })
        .collect()
}
fn completion_request(request: w::CompletionRequest) -> BrokerCompletionRequest {
    BrokerCompletionRequest {
        system: request.system,
        messages: request
            .messages
            .into_iter()
            .map(|message| BrokerCompletionMessage {
                role: match message.role {
                    w::Role::System => BrokerRole::System,
                    w::Role::User => BrokerRole::User,
                    w::Role::Assistant => BrokerRole::Assistant,
                    w::Role::Tool => BrokerRole::Tool,
                },
                text: message.text,
            })
            .collect(),
        max_output_tokens: request.max_output_tokens,
    }
}

impl host::Host for Broker {
    fn complete(
        &mut self,
        request: w::CompletionRequest,
    ) -> Result<w::CompletionResponse, w::HostError> {
        // Model refusals are recoverable and never enter the invocation failure pool.
        let result = self.core.complete(completion_request(request));
        self.settle(result).map(|response| w::CompletionResponse {
            text: response.text,
            finish_reason: response.finish_reason,
            usage: response
                .usage
                .into_iter()
                .map(|counter| w::UsageCounter {
                    kind: match counter.kind {
                        BrokerCounterKind::InputUncached => w::CounterKind::InputUncached,
                        BrokerCounterKind::InputCached => w::CounterKind::InputCached,
                        BrokerCounterKind::CacheWrite => w::CounterKind::CacheWrite,
                        BrokerCounterKind::Output => w::CounterKind::Output,
                        BrokerCounterKind::Reasoning => w::CounterKind::Reasoning,
                    },
                    value: counter.value,
                })
                .collect(),
        })
    }

    fn log(&mut self, level: w::LogLevel, message: String) -> Result<(), w::HostError> {
        let level = match level {
            w::LogLevel::Trace => BrokerLogLevel::Trace,
            w::LogLevel::Debug => BrokerLogLevel::Debug,
            w::LogLevel::Info => BrokerLogLevel::Info,
            w::LogLevel::Warning => BrokerLogLevel::Warning,
            w::LogLevel::Error => BrokerLogLevel::Error,
        };
        let result = self.core.log(level, message);
        self.settle(result)
    }
    fn fs_read(&mut self, file: w::FilePath) -> Result<Vec<u8>, w::HostError> {
        let result = self.core.fs_read(file_path(file));
        self.settle(result)
    }
    fn fs_write(&mut self, write: w::FileWrite) -> Result<(), w::HostError> {
        let result = self.core.fs_write(BrokerFileWrite {
            file: file_path(write.file),
            bytes: write.bytes,
        });
        self.settle(result)
    }
    fn http(&mut self, request: w::HttpRequest) -> Result<w::HttpResponse, w::HostError> {
        let request = BrokerHttpRequest {
            method: match request.method {
                w::HttpMethod::Get => BrokerHttpMethod::Get,
                w::HttpMethod::Head => BrokerHttpMethod::Head,
                w::HttpMethod::Post => BrokerHttpMethod::Post,
                w::HttpMethod::Put => BrokerHttpMethod::Put,
                w::HttpMethod::Patch => BrokerHttpMethod::Patch,
                w::HttpMethod::Delete => BrokerHttpMethod::Delete,
                w::HttpMethod::Options => BrokerHttpMethod::Options,
            },
            url: request.url,
            headers: headers(request.headers),
            body: request.body,
        };
        let result = self.core.http(request);
        self.settle(result).map(|response| w::HttpResponse {
            status: response.status,
            headers: response
                .headers
                .into_iter()
                .map(|header| w::HttpHeader {
                    name: header.name,
                    value: header.value,
                })
                .collect(),
            body: response.body,
        })
    }
    fn kv_get(&mut self, key: String) -> Result<Option<Vec<u8>>, w::HostError> {
        let result = self.core.kv_get(key);
        self.settle(result)
    }
    fn kv_set(&mut self, entry: w::KvEntry) -> Result<(), w::HostError> {
        let result = self.core.kv_set(BrokerKvEntry {
            key: entry.key,
            value: entry.value,
        });
        self.settle(result)
    }
    fn session_history(&mut self, limit: u32) -> Result<w::HistorySnapshot, w::HostError> {
        let result = self.core.session_history(limit, |messages| {
            crate::projection::messages(messages)
                .map(|messages| w::HistorySnapshot { messages })
                .map_err(|_| BrokerError::InvalidInput("unrepresentable history".into()))
        });
        self.settle(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model_broker() -> Broker {
        let grant = CapabilityGrant {
            capability: C::Model,
            roots: vec![],
            hosts: vec![],
            allow_http: false,
        };
        Broker::new(
            &crate::WasmModuleConfig {
                plugin_name: "test".into(),
                module_id: "test/module".into(),
                requested_capabilities: vec![grant.clone()],
                granted_capabilities: vec![grant],
                host_state_dir: ".".into(),
                data_dir: ".".into(),
                cache_dir: ".".into(),
                limits: WasmLimits::default(),
                session_health: std::sync::Arc::default(),
                reserved_tool_names: Default::default(),
            },
            None,
        )
    }

    fn request() -> w::CompletionRequest {
        w::CompletionRequest {
            system: None,
            messages: vec![],
            max_output_tokens: 32,
        }
    }

    #[test]
    fn model_phase_and_payload_refusals_are_recoverable() {
        let mut broker = model_broker();
        assert!(matches!(
            host::Host::complete(&mut broker, request()),
            Err(w::HostError::NotAvailableInPhase)
        ));
        broker.tool_phase = true;
        let mut input = request();
        input.messages = (0..65)
            .map(|_| w::CompletionMessage {
                role: w::Role::User,
                text: "message".into(),
            })
            .collect();
        assert!(matches!(
            host::Host::complete(&mut broker, input),
            Err(w::HostError::PayloadTooLarge(w::PayloadLimit {
                maximum: 64,
                ..
            }))
        ));
        let mut input = request();
        input.system = Some("x".repeat(1024 * 1024 + 1));
        assert!(matches!(
            host::Host::complete(&mut broker, input),
            Err(w::HostError::PayloadTooLarge(_))
        ));
        let mut input = request();
        input.system = Some("x".repeat(64 * 1024));
        assert!(matches!(
            host::Host::complete(&mut broker, input),
            Err(w::HostError::Unavailable(_))
        ));
        let mut input = request();
        input.max_output_tokens = 0;
        assert!(matches!(
            host::Host::complete(&mut broker, input),
            Err(w::HostError::InvalidInput(_))
        ));
        assert!(broker.failure.is_none());
    }
}

/// The broker bounds WIT records and their broker twins identically, because
/// limits are keyed by field names and the record type name.
#[cfg(test)]
mod parity_tests {
    use super::*;
    use smith_ext_broker::{
        BrokerCompletionResponse, BrokerHttpResponse, BrokerUsageCounter, MAX_PAYLOAD_BYTES,
    };

    fn same<A: serde::Serialize, B: serde::Serialize>(wit: &A, broker: &B, limit: usize) {
        let limits = WasmLimits {
            payload_bytes: limit,
            ..WasmLimits::default()
        };
        let wit = crate::limits::bounded(wit, &limits).map_err(|e| format!("{e:?}"));
        let broker = smith_ext_broker::bounded(broker, limit)
            .map_err(|e| format!("{:?}", WasmError::from(e)));
        assert_eq!(wit, broker);
    }

    fn text(len: usize) -> String {
        "x".repeat(len)
    }

    #[test]
    fn completion_records_have_identical_bounds() {
        for (system, count, len) in [
            (MAX_PAYLOAD_BYTES - 4096, 1, 16),
            (MAX_PAYLOAD_BYTES + 1, 1, 16),
            (16, 64, 4096),
            (16, 65, 1),
            (16, 1, MAX_PAYLOAD_BYTES - 1024),
            (16, 1, MAX_PAYLOAD_BYTES + 1),
        ] {
            let wit = w::CompletionRequest {
                system: Some(text(system)),
                messages: (0..count)
                    .map(|_| w::CompletionMessage {
                        role: w::Role::User,
                        text: text(len),
                    })
                    .collect(),
                max_output_tokens: 8,
            };
            let broker = completion_request(wit.clone());
            for limit in [MAX_PAYLOAD_BYTES, 64 * 1024] {
                same(&wit, &broker, limit);
            }
        }
        for (len, counters) in [(4097, 5), (MAX_PAYLOAD_BYTES + 1, 5), (8, 6)] {
            let wit = w::CompletionResponse {
                text: text(len),
                finish_reason: "stop".into(),
                usage: (0..counters)
                    .map(|value| w::UsageCounter {
                        kind: w::CounterKind::Output,
                        value,
                    })
                    .collect(),
            };
            let broker = BrokerCompletionResponse {
                text: text(len),
                finish_reason: "stop".into(),
                usage: (0..counters)
                    .map(|value| BrokerUsageCounter {
                        kind: BrokerCounterKind::Output,
                        value,
                    })
                    .collect(),
            };
            same(&wit, &broker, MAX_PAYLOAD_BYTES);
        }
    }

    #[test]
    fn file_kv_and_http_records_have_identical_bounds() {
        for (root, path, bytes) in [
            (128, 4096, MAX_PAYLOAD_BYTES - 8192),
            (129, 1, 1),
            (0, 1, 1),
            (1, 4097, 1),
            (1, 1, MAX_PAYLOAD_BYTES + 1),
        ] {
            let wit = w::FileWrite {
                file: w::FilePath {
                    root: text(root),
                    path: text(path),
                },
                bytes: vec![0; bytes],
            };
            let broker = BrokerFileWrite {
                file: file_path(wit.file.clone()),
                bytes: wit.bytes.clone(),
            };
            same(&wit, &broker, MAX_PAYLOAD_BYTES);
            same(&wit.file, &broker.file, MAX_PAYLOAD_BYTES);
        }
        for (key, value) in [(128, 64 * 1024), (129, 1), (0, 1), (1, 64 * 1024 + 1)] {
            let wit = w::KvEntry {
                key: text(key),
                value: vec![1; value],
            };
            let broker = BrokerKvEntry {
                key: wit.key.clone(),
                value: wit.value.clone(),
            };
            same(&wit, &broker, MAX_PAYLOAD_BYTES);
        }
        for (url, count, name, value, body) in [
            (4096, 64, 128, 4096, 1024),
            (4097, 1, 1, 1, 1),
            (16, 65, 1, 1, 1),
            (16, 1, 129, 1, 1),
            (16, 1, 1, 4097, 1),
            (16, 1, 1, 1, MAX_PAYLOAD_BYTES + 1),
        ] {
            let header = w::HttpHeader {
                name: text(name),
                value: text(value),
            };
            let wit = w::HttpRequest {
                method: w::HttpMethod::Post,
                url: text(url),
                headers: vec![header.clone(); count],
                body: vec![2; body],
            };
            let broker = BrokerHttpRequest {
                method: BrokerHttpMethod::Post,
                url: wit.url.clone(),
                headers: headers(wit.headers.clone()),
                body: wit.body.clone(),
            };
            same(&wit, &broker, MAX_PAYLOAD_BYTES);
            let wit = w::HttpResponse {
                status: 200,
                headers: wit.headers,
                body: wit.body,
            };
            let broker = BrokerHttpResponse {
                status: 200,
                headers: broker.headers,
                body: broker.body,
            };
            same(&wit, &broker, MAX_PAYLOAD_BYTES);
        }
    }
}
