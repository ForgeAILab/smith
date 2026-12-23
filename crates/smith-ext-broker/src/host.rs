//! The capability broker: every extension host service call passes through here.
use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_runtime_core::content::Message;
use agent_runtime_core::ids::SessionId;
use agent_runtime_core::tool::InvocationContext;
use cap_std::fs::{Dir, OpenOptions};
use serde::Serialize;
use smith_module::{ModuleCapability as C, ModuleContext, ModuleHealth};

use crate::bounds::{self, field_maximum};
use crate::types::{
    BrokerCompletionRequest, BrokerCompletionResponse, BrokerFilePath, BrokerFileWrite,
    BrokerHttpHeader, BrokerHttpRequest, BrokerHttpResponse, BrokerKvEntry, BrokerLogLevel,
    usage_counters,
};
use crate::{BrokerError, BrokerFault, CapabilityGrant};

/// Root alias for the canonical workspace.
pub const WORKSPACE_ROOT: &str = "workspace";
/// Root alias for the extension's isolated host data directory.
pub const PLUGIN_DATA_ROOT: &str = "plugin-data";
/// Root alias scoping `HostRead` to canonical session history.
pub const SESSION_HISTORY_ROOT: &str = "session-history";
/// File below the data directory holding the key-value store.
pub const KV_STORE_FILE: &str = ".smith-kv.json";
/// Largest log line accepted.
pub const MAX_LOG_BYTES: usize = 4096;
/// Largest HTTP URL accepted.
pub const MAX_URL_BYTES: usize = 4096;
/// Largest key-value value accepted or returned.
pub const MAX_KV_VALUE_BYTES: usize = 64 * 1024;
/// Most keys one extension store holds.
pub const MAX_KV_ENTRIES: usize = 256;
/// Most recent history messages one call may read.
pub const MAX_HISTORY_MESSAGES: u32 = 256;
/// Most messages one completion may send.
pub const MAX_COMPLETION_MESSAGES: usize = 64;
/// Ceiling for one HTTP exchange, below the invocation deadline.
pub const HTTP_DEADLINE: Duration = Duration::from_secs(5);

/// Spend and payload ceilings. Configuration can only narrow the defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerLimits {
    /// Aggregate request/response bytes per call, no greater than 1 MiB.
    pub payload_bytes: usize,
    /// Maximum model output tokens per completion; never above 4096.
    pub model_max_output_tokens: u32,
    /// Maximum completions per module per turn; never above 4.
    pub model_max_calls_per_turn: u32,
    /// Separate model service deadline; never above 120 seconds.
    pub model_deadline: Duration,
}

impl BrokerLimits {
    /// Hard ceiling for model output tokens per completion.
    pub const MAX_MODEL_OUTPUT_TOKENS: u32 = 4096;
    /// Hard ceiling for completions per module per turn.
    pub const MAX_MODEL_CALLS_PER_TURN: u32 = 4;
    /// Hard ceiling for one completion's wall-clock time.
    pub const MAX_MODEL_DEADLINE: Duration = Duration::from_secs(120);
}

impl Default for BrokerLimits {
    fn default() -> Self {
        Self {
            payload_bytes: bounds::MAX_PAYLOAD_BYTES,
            model_max_output_tokens: Self::MAX_MODEL_OUTPUT_TOKENS,
            model_max_calls_per_turn: Self::MAX_MODEL_CALLS_PER_TURN,
            model_deadline: Self::MAX_MODEL_DEADLINE,
        }
    }
}

/// Installation facts that construct one broker instance.
#[derive(Debug, Clone)]
pub struct BrokerConfig {
    /// Stable installed module id used for model usage attribution.
    pub module_id: String,
    /// Effective grants, already validated against manifest requests.
    pub grants: Vec<CapabilityGrant>,
    /// Host-owned isolated data directory behind the `plugin-data` alias.
    pub data_dir: PathBuf,
    /// Private host state directory, never reachable through `workspace`.
    pub host_state_dir: PathBuf,
    /// Per-call bounds.
    pub limits: BrokerLimits,
    /// Session health that owns the per-turn model call budget.
    pub health: Arc<ModuleHealth>,
}

/// Per-instance broker state shared by every extension transport.
///
/// The transport sets [`deadline`](Self::deadline), [`session`](Self::session),
/// [`tool_phase`](Self::tool_phase) and [`invocation`](Self::invocation)
/// around each extension call, then reads [`take_fault`](Self::take_fault).
///
/// Every service call blocks the calling thread: file, key-value, and history
/// operations run on a worker bounded by the deadline, while HTTP and model
/// calls wait on [`runtime`](Self::runtime). Never call one from inside an
/// async task on that runtime; use a blocking worker thread.
pub struct BrokerHost {
    /// Mount context; absent during descriptor discovery.
    pub context: Option<ModuleContext>,
    /// Effective grants.
    pub grants: Vec<CapabilityGrant>,
    /// Host-owned isolated data directory.
    pub data_dir: PathBuf,
    host_state_dir: PathBuf,
    /// Per-call bounds.
    pub limits: BrokerLimits,
    /// Invocation fault recorded by the last refused call, if any.
    pub fault: Option<BrokerFault>,
    /// Session that owns the current invocation.
    pub session: Option<SessionId>,
    /// Runtime that drives HTTP and model futures.
    pub runtime: Option<tokio::runtime::Handle>,
    /// Absolute deadline for the current invocation.
    pub deadline: Instant,
    /// Whether `complete` is available (only during tool calls).
    pub tool_phase: bool,
    /// Whether a model call was refused during the current invocation.
    pub model_refused: bool,
    /// Host invocation context of the current tool call.
    pub invocation: Option<InvocationContext>,
    module_id: String,
    /// Session health owning the per-turn model budget.
    pub model_health: Arc<ModuleHealth>,
}

impl fmt::Debug for BrokerHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrokerHost")
            .field("module_id", &self.module_id)
            .field("grants", &self.grants)
            .field("tool_phase", &self.tool_phase)
            .field("fault", &self.fault)
            .finish_non_exhaustive()
    }
}

impl BrokerHost {
    /// Creates a broker bound to the current Tokio runtime, if any.
    pub fn new(config: BrokerConfig, context: Option<ModuleContext>) -> Self {
        Self {
            context,
            grants: config.grants,
            data_dir: config.data_dir,
            host_state_dir: config.host_state_dir,
            limits: config.limits,
            fault: None,
            session: None,
            runtime: tokio::runtime::Handle::try_current().ok(),
            deadline: Instant::now(),
            tool_phase: false,
            model_refused: false,
            invocation: None,
            module_id: config.module_id,
            model_health: config.health,
        }
    }

    /// Stable installed module id used for attribution.
    pub fn module_id(&self) -> &str {
        &self.module_id
    }

    /// Removes and returns the fault recorded by the last refused call.
    pub fn take_fault(&mut self) -> Option<BrokerFault> {
        self.fault.take()
    }

    /// Whether `capability` is granted for the root alias `root`.
    pub fn granted(&self, capability: C, root: &str) -> bool {
        self.grants
            .iter()
            .any(|g| g.capability == capability && g.roots.iter().any(|r| r == root))
    }

    /// Whether any grant carries `capability`, whatever its scopes.
    pub fn has_capability(&self, capability: C) -> bool {
        self.grants.iter().any(|g| g.capability == capability)
    }

    /// Validates payload bounds, recording a fault on refusal.
    pub fn check<T: Serialize>(&mut self, value: &T) -> Result<(), BrokerError> {
        let payload_bytes = self.limits.payload_bytes;
        bounds::bounded(value, payload_bytes).map_err(|error| {
            let host_error = match &error {
                bounds::BoundsError::Oversized(field) => BrokerError::payload(
                    if field.is_empty() {
                        "message"
                    } else {
                        field.as_str()
                    },
                    field_maximum(field, payload_bytes),
                ),
                bounds::BoundsError::Malformed(reason) => BrokerError::InvalidInput(reason.clone()),
            };
            self.fault = Some(error.into());
            host_error
        })
    }

    /// Records a length-only log line; extension text never reaches host logs.
    pub fn log(&mut self, level: BrokerLogLevel, message: String) -> Result<(), BrokerError> {
        let result = self.log_inner(level, message);
        self.recorded(result)
    }

    /// Reads one confined regular file.
    pub fn fs_read(&mut self, file: BrokerFilePath) -> Result<Vec<u8>, BrokerError> {
        let result = self.service_call(move |broker| broker.fs_read_inner(file));
        self.recorded(result)
    }

    /// Replaces one confined regular file, creating it if absent.
    pub fn fs_write(&mut self, write: BrokerFileWrite) -> Result<(), BrokerError> {
        let result = self.service_call(move |broker| broker.fs_write_inner(write));
        self.recorded(result)
    }

    /// Sends one bounded HTTP request to an exactly granted host.
    pub fn http(&mut self, request: BrokerHttpRequest) -> Result<BrokerHttpResponse, BrokerError> {
        let result = self.http_inner(request);
        self.recorded(result)
    }

    /// Reads one key from the isolated store; missing keys are `Ok(None)`.
    pub fn kv_get(&mut self, key: String) -> Result<Option<Vec<u8>>, BrokerError> {
        let result = self.service_call(move |broker| broker.kv_get_inner(&key));
        self.recorded(result)
    }

    /// Writes one key to the isolated store.
    pub fn kv_set(&mut self, entry: BrokerKvEntry) -> Result<(), BrokerError> {
        let result = self.service_call(move |broker| broker.kv_set_inner(entry));
        self.recorded(result)
    }

    /// Projects the most recent `limit` (1..=256) canonical messages of the
    /// current session through `project`, then bounds the projection.
    pub fn session_history<T, F>(&mut self, limit: u32, project: F) -> Result<T, BrokerError>
    where
        T: Serialize + Send + 'static,
        F: FnMut(&[Message]) -> Result<T, BrokerError> + Send + 'static,
    {
        let result = self.service_call(move |broker| broker.session_history_inner(limit, project));
        self.recorded(result)
    }

    /// One tool-phase completion on the session's model route.
    ///
    /// Refusals are recoverable and never record a fault. Host time spent
    /// here extends [`deadline`](Self::deadline): it is not extension compute.
    pub fn complete(
        &mut self,
        request: BrokerCompletionRequest,
    ) -> Result<BrokerCompletionResponse, BrokerError> {
        let started = Instant::now();
        let result = self.complete_inner(request);
        self.deadline += started.elapsed();
        self.model_refused |= result.is_err();
        result
    }

    fn deny(&mut self, capability: C) -> BrokerError {
        self.fault = Some(BrokerFault::CapabilityDenied(capability));
        BrokerError::CapabilityDenied(capability)
    }

    fn recorded<T>(&mut self, result: Result<T, BrokerError>) -> Result<T, BrokerError> {
        if let Err(BrokerError::PayloadTooLarge { field, .. }) = &result {
            self.fault = Some(BrokerFault::Oversized(field.clone()));
        }
        result
    }

    /// Runs blocking confined I/O on a worker so the invocation deadline holds
    /// even when a file operation stalls.
    fn service_call<T: Send + 'static>(
        &mut self,
        operation: impl FnOnce(&mut BrokerHost) -> Result<T, BrokerError> + Send + 'static,
    ) -> Result<T, BrokerError> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            self.fault = Some(BrokerFault::Deadline);
            return Err(BrokerError::Unavailable(
                "host service deadline exceeded".into(),
            ));
        }
        let mut service = Self {
            context: self.context.clone(),
            grants: self.grants.clone(),
            data_dir: self.data_dir.clone(),
            host_state_dir: self.host_state_dir.clone(),
            limits: self.limits.clone(),
            fault: None,
            session: self.session.clone(),
            runtime: None,
            deadline: self.deadline,
            tool_phase: self.tool_phase,
            model_refused: self.model_refused,
            invocation: self.invocation.clone(),
            module_id: self.module_id.clone(),
            model_health: self.model_health.clone(),
        };
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("smith-broker-service".into())
            .spawn(move || {
                let result = operation(&mut service);
                let _ = sender.send((result, service.fault));
            })
            .map_err(|_| BrokerError::Unavailable("host service worker unavailable".into()))?;
        match receiver.recv_timeout(remaining) {
            Ok((result, fault)) => {
                if fault.is_some() {
                    self.fault = fault;
                }
                result
            }
            Err(_) => {
                self.fault = Some(BrokerFault::Deadline);
                Err(BrokerError::Unavailable(
                    "host service deadline exceeded".into(),
                ))
            }
        }
    }

    fn log_inner(&mut self, level: BrokerLogLevel, message: String) -> Result<(), BrokerError> {
        self.check(&message)?;
        if message.len() > MAX_LOG_BYTES {
            return Err(BrokerError::payload("message", MAX_LOG_BYTES));
        }
        // ModuleContext has no redactor: do not emit untrusted message contents
        // into host diagnostics. Length-only logging is bounded and secret-safe.
        tracing_log(level, &self.module_id, message.len());
        Ok(())
    }

    fn root(&mut self, file: &BrokerFilePath, write: bool) -> Result<Dir, BrokerError> {
        self.check(file)?;
        let capability = match (file.root.as_str(), write) {
            (WORKSPACE_ROOT, false) => C::WorkspaceRead,
            (WORKSPACE_ROOT, true) => C::WorkspaceWrite,
            (PLUGIN_DATA_ROOT, false) => C::HostRead,
            (PLUGIN_DATA_ROOT, true) => C::HostWrite,
            _ => return Err(BrokerError::InvalidInput("unknown root alias".into())),
        };
        if !self.granted(capability, &file.root) {
            return Err(self.deny(capability));
        }
        if Path::new(&file.path)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
            || file.path.is_empty()
        {
            return Err(BrokerError::InvalidInput(
                "relative confined path required".into(),
            ));
        }
        let root = if file.root == PLUGIN_DATA_ROOT {
            &self.data_dir
        } else {
            self.context
                .as_ref()
                .and_then(|c| c.workspace_root.as_ref())
                .ok_or_else(|| BrokerError::Unavailable("workspace unavailable".into()))?
        };
        let dir = Dir::open_ambient_dir(root, cap_std::ambient_authority()).map_err(io)?;
        // Refuse symlinks at every existing path component, including dangling
        // final links. cap-std's descriptor-relative traversal confines races too.
        let mut relative = PathBuf::new();
        for component in Path::new(&file.path).components() {
            relative.push(component);
            match dir.symlink_metadata(&relative) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(BrokerError::InvalidInput("symlink refused".into()));
                }
                Ok(meta) if relative == Path::new(&file.path) && !meta.is_file() => {
                    return Err(BrokerError::InvalidInput("regular file required".into()));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound && write => {}
                Err(error) => return Err(io(error)),
            }
        }
        if file.root == WORKSPACE_ROOT {
            let parent = root
                .join(&file.path)
                .parent()
                .ok_or_else(|| BrokerError::InvalidInput("invalid file parent".into()))?
                .canonicalize()
                .map_err(io)?;
            if parent.starts_with(&self.host_state_dir) {
                return Err(self.deny(capability));
            }
        }
        Ok(dir)
    }

    fn fs_read_inner(&mut self, file: BrokerFilePath) -> Result<Vec<u8>, BrokerError> {
        let dir = self.root(&file, false)?;
        let mut bytes = Vec::new();
        open_regular(&dir, &file.path, false)?
            .take((self.limits.payload_bytes + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        let response = BrokerFileWrite {
            file: BrokerFilePath {
                root: file.root,
                path: "response".into(),
            },
            bytes,
        };
        self.check(&response)?;
        Ok(response.bytes)
    }

    fn fs_write_inner(&mut self, write: BrokerFileWrite) -> Result<(), BrokerError> {
        self.check(&write)?;
        let dir = self.root(&write.file, true)?;
        open_regular(&dir, &write.file.path, true)?
            .write_all(&write.bytes)
            .map_err(io)
    }

    fn http_inner(
        &mut self,
        request: BrokerHttpRequest,
    ) -> Result<BrokerHttpResponse, BrokerError> {
        self.check(&request)?;
        if request.url.len() > MAX_URL_BYTES {
            return Err(BrokerError::payload("url", MAX_URL_BYTES));
        }
        let url = url::Url::parse(&request.url)
            .map_err(|_| BrokerError::InvalidInput("invalid URL".into()))?;
        if !self
            .grants
            .iter()
            .any(|g| g.capability == C::Network && g.permits_url(&url))
        {
            return Err(self.deny(C::Network));
        }
        if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
            return Err(BrokerError::InvalidInput(
                "URL credentials/fragments refused".into(),
            ));
        }
        if !self
            .grants
            .iter()
            .any(|g| g.capability == C::DataEgress && g.permits_url(&url))
        {
            return Err(self.deny(C::DataEgress));
        }
        let transport = self
            .context
            .as_ref()
            .and_then(|context| context.http.clone())
            .ok_or_else(|| BrokerError::Unavailable("module HTTP service unavailable".into()))?;
        let runtime = self
            .runtime
            .as_ref()
            .ok_or_else(|| BrokerError::Unavailable("async runtime unavailable".into()))?;
        let maximum = self.limits.payload_bytes.min(bounds::MAX_PAYLOAD_BYTES);
        let remaining = self
            .deadline
            .saturating_duration_since(Instant::now())
            .min(HTTP_DEADLINE);
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let task = runtime.spawn(async move {
            let result = tokio::time::timeout(remaining, async move {
                let response = transport
                    .request(smith_module::ModuleHttpRequest {
                        method: request.method.into(),
                        url: request.url,
                        headers: request
                            .headers
                            .into_iter()
                            .map(|h| (h.name, h.value))
                            .collect(),
                        body: request.body,
                        max_response_bytes: maximum,
                        timeout: remaining,
                    })
                    .await
                    .map_err(|error| {
                        if error.kind
                            == agent_runtime_core::provider::ProviderErrorKind::MalformedStream
                        {
                            return BrokerError::payload("body", maximum);
                        }
                        BrokerError::Http {
                            status: None,
                            message: "module HTTP transport failed".into(),
                        }
                    })?;
                if (300..400).contains(&response.status) {
                    return Err(BrokerError::Http {
                        status: Some(response.status),
                        message: "redirect refused".into(),
                    });
                }
                Ok(BrokerHttpResponse {
                    status: response.status,
                    headers: response
                        .headers
                        .into_iter()
                        .map(|(name, value)| BrokerHttpHeader { name, value })
                        .collect(),
                    body: response.body,
                })
            })
            .await
            .unwrap_or_else(|_| Err(BrokerError::Unavailable("HTTP deadline exceeded".into())));
            let _ = sender.send(result);
        });
        // Unlike Handle::block_on, this deadline also works when a synchronous
        // caller blocks a single-thread Tokio reactor. Abort prevents a queued
        // request from running after the invocation has already failed.
        let response = match receiver.recv_timeout(remaining) {
            Ok(result) => result?,
            Err(_) => {
                task.abort();
                self.fault = Some(BrokerFault::Deadline);
                return Err(BrokerError::Unavailable("HTTP deadline exceeded".into()));
            }
        };
        self.check(&response)?;
        Ok(response)
    }

    fn kv_file() -> BrokerFilePath {
        BrokerFilePath {
            root: PLUGIN_DATA_ROOT.into(),
            path: KV_STORE_FILE.into(),
        }
    }

    fn kv_get_inner(&mut self, key: &str) -> Result<Option<Vec<u8>>, BrokerError> {
        if !self.granted(C::HostRead, PLUGIN_DATA_ROOT) {
            return Err(self.deny(C::HostRead));
        }
        bounds::identifier(key).map_err(|_| BrokerError::InvalidInput("invalid key".into()))?;
        let bytes = match self.fs_read_inner(Self::kv_file()) {
            Ok(bytes) => bytes,
            Err(BrokerError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        let values: BTreeMap<String, Vec<u8>> = serde_json::from_slice(&bytes)
            .map_err(|_| BrokerError::Io("invalid key-value store".into()))?;
        let result = values.get(key).cloned();
        if result
            .as_ref()
            .is_some_and(|v| v.len() > MAX_KV_VALUE_BYTES)
        {
            return Err(BrokerError::payload("value", MAX_KV_VALUE_BYTES));
        }
        Ok(result)
    }

    fn kv_set_inner(&mut self, entry: BrokerKvEntry) -> Result<(), BrokerError> {
        if !self.granted(C::HostWrite, PLUGIN_DATA_ROOT) {
            return Err(self.deny(C::HostWrite));
        }
        self.check(&entry)?;
        bounds::identifier(&entry.key)
            .map_err(|_| BrokerError::InvalidInput("invalid key".into()))?;
        // HostWrite grants internal read-modify-write but never exposes read data.
        let file = Self::kv_file();
        let dir = self.root(&file, true)?;
        let mut values: BTreeMap<String, Vec<u8>> =
            match read_store(&dir, &file.path, self.limits.payload_bytes) {
                Ok(bytes) if bytes.len() <= self.limits.payload_bytes => {
                    serde_json::from_slice(&bytes)
                        .map_err(|_| BrokerError::Io("invalid key-value store".into()))?
                }
                Ok(_) => {
                    return Err(BrokerError::payload("store", self.limits.payload_bytes));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
                Err(e) => return Err(io(e)),
            };
        if values.len() >= MAX_KV_ENTRIES && !values.contains_key(&entry.key) {
            return Err(BrokerError::InvalidInput("key-value store full".into()));
        }
        values.insert(entry.key, entry.value);
        let bytes =
            serde_json::to_vec(&values).map_err(|_| BrokerError::Io("encoding failed".into()))?;
        self.fs_write_inner(BrokerFileWrite { file, bytes })
    }

    fn session_history_inner<T, F>(&mut self, limit: u32, mut project: F) -> Result<T, BrokerError>
    where
        T: Serialize,
        F: FnMut(&[Message]) -> Result<T, BrokerError>,
    {
        if !self.granted(C::HostRead, SESSION_HISTORY_ROOT) {
            return Err(self.deny(C::HostRead));
        }
        if !(1..=MAX_HISTORY_MESSAGES).contains(&limit) {
            return Err(BrokerError::InvalidInput(
                "history limit must be 1..256".into(),
            ));
        }
        let session = self
            .session
            .clone()
            .ok_or_else(|| BrokerError::Unavailable("session unavailable".into()))?;
        let history = self
            .context
            .as_ref()
            .and_then(|c| c.session_history.clone())
            .ok_or_else(|| BrokerError::Unavailable("history unavailable".into()))?;
        let mut result = None;
        history
            .with_history(&session, &mut |messages| {
                result = Some(project(
                    &messages[messages.len().saturating_sub(limit as usize)..],
                ));
            })
            .map_err(|_| BrokerError::Unavailable("history unavailable".into()))?;
        let snapshot = match result {
            Some(result) => result?,
            None => project(&[])?,
        };
        self.check(&snapshot)?;
        Ok(snapshot)
    }

    fn complete_inner(
        &mut self,
        request: BrokerCompletionRequest,
    ) -> Result<BrokerCompletionResponse, BrokerError> {
        if !self.tool_phase {
            return Err(BrokerError::NotAvailableInPhase);
        }
        if !self.has_capability(C::Model) {
            return Err(BrokerError::CapabilityDenied(C::Model));
        }
        if request.messages.len() > MAX_COMPLETION_MESSAGES {
            return Err(BrokerError::payload("messages", MAX_COMPLETION_MESSAGES));
        }
        if request.max_output_tokens == 0 {
            return Err(BrokerError::InvalidInput(
                "max output tokens must be positive".into(),
            ));
        }
        bounds::bounded(&request, self.limits.payload_bytes)
            .map_err(|_| BrokerError::payload("completion input", self.limits.payload_bytes))?;
        if request.max_output_tokens
            > self
                .limits
                .model_max_output_tokens
                .min(BrokerLimits::MAX_MODEL_OUTPUT_TOKENS)
        {
            return Err(BrokerError::LimitReached("model output token limit".into()));
        }
        let model = self
            .context
            .as_ref()
            .and_then(|context| context.model.clone())
            .ok_or_else(|| BrokerError::Unavailable("no model service is attached".into()))?;
        let invocation = self
            .invocation
            .clone()
            .ok_or(BrokerError::NotAvailableInPhase)?;
        let runtime = self
            .runtime
            .clone()
            .ok_or_else(|| BrokerError::Unavailable("async runtime unavailable".into()))?;
        let request = smith_module::ModuleModelRequest {
            system: request.system,
            messages: request
                .messages
                .into_iter()
                .map(|message| (message.role.into(), message.text))
                .collect(),
            max_output_tokens: request.max_output_tokens,
        };
        if let Some(context) = &self.context
            && request.input_tokens_upper_bound() > context.max_input_tokens
        {
            return Err(BrokerError::LimitReached("model input limit".into()));
        }
        if invocation.cancel.is_cancelled() {
            return Err(BrokerError::Unavailable("model call cancelled".into()));
        }
        let sequence = self
            .model_health
            .reserve_model_call(
                &invocation.session,
                invocation.turn.as_ref(),
                self.limits.model_max_calls_per_turn,
            )
            .ok_or_else(|| BrokerError::LimitReached("model calls per turn limit".into()))?;
        let timeout = self
            .limits
            .model_deadline
            .min(BrokerLimits::MAX_MODEL_DEADLINE);
        let attribution = smith_module::ModuleModelInvocation {
            module_id: self.module_id.clone(),
            deadline: agent_runtime_core::clock::Deadline::after(
                invocation.clock.as_ref(),
                timeout.as_millis() as u64,
            ),
            context: invocation,
            sequence,
        };
        let result = runtime.block_on(async move {
            tokio::time::timeout(timeout, model.complete(request, attribution)).await
        });
        let response = result
            .map_err(|_| BrokerError::Unavailable("model service deadline exceeded".into()))?
            .map_err(|error| match error.kind {
                agent_runtime_core::error::ErrorKind::Limit => {
                    BrokerError::LimitReached("model input limit".into())
                }
                agent_runtime_core::error::ErrorKind::Serialization => {
                    BrokerError::payload("completion response", self.limits.payload_bytes)
                }
                _ => BrokerError::Unavailable("model request failed".into()),
            })?;
        let response = BrokerCompletionResponse {
            text: response.text,
            finish_reason: response.finish_reason,
            usage: usage_counters(&response.usage),
        };
        bounds::bounded(&response, self.limits.payload_bytes)
            .map_err(|_| BrokerError::payload("completion response", self.limits.payload_bytes))?;
        Ok(response)
    }
}

fn io(error: std::io::Error) -> BrokerError {
    if error.kind() == std::io::ErrorKind::NotFound {
        BrokerError::NotFound
    } else {
        BrokerError::Io("confined file operation failed".into())
    }
}

fn tracing_log(level: BrokerLogLevel, module: &str, message_bytes: usize) {
    match level {
        BrokerLogLevel::Trace => {
            tracing::trace!(
                module,
                message_bytes,
                "extension module log (content withheld)"
            )
        }
        BrokerLogLevel::Debug => {
            tracing::debug!(
                module,
                message_bytes,
                "extension module log (content withheld)"
            )
        }
        BrokerLogLevel::Info => {
            tracing::info!(
                module,
                message_bytes,
                "extension module log (content withheld)"
            )
        }
        BrokerLogLevel::Warning => {
            tracing::warn!(
                module,
                message_bytes,
                "extension module log (content withheld)"
            )
        }
        BrokerLogLevel::Error => {
            tracing::error!(
                module,
                message_bytes,
                "extension module log (content withheld)"
            )
        }
    }
}

fn confined_options(write: bool) -> OpenOptions {
    let mut options = OpenOptions::new();
    if write {
        options.write(true).create(true);
    } else {
        options.read(true);
    }
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(
            (rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOFOLLOW).bits() as i32,
        );
    }
    options
}

fn open_regular(dir: &Dir, path: &str, write: bool) -> Result<cap_std::fs::File, BrokerError> {
    let mut file = dir.open_with(path, &confined_options(write)).map_err(io)?;
    if !file.metadata().map_err(io)?.is_file() {
        return Err(BrokerError::InvalidInput("regular file required".into()));
    }
    if write {
        file.set_len(0).map_err(io)?;
        file.flush().map_err(io)?;
    }
    Ok(file)
}

fn read_store(dir: &Dir, path: &str, maximum: usize) -> Result<Vec<u8>, std::io::Error> {
    let mut bytes = Vec::new();
    let file = dir.open_with(path, &confined_options(false))?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("regular file required"));
    }
    file.take((maximum + 1) as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;
