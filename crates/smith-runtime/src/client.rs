//! Versioned Smith client protocol projected from canonical Agent Runtime.
//!
//! The canonical event journal and execution state stay in Agent Runtime. This
//! module owns the presentation contract consumed by terminal, headless, GPUI,
//! Forge, and embedded clients. Projection is deterministic and carries only
//! fields already bounded by the canonical event contract.
#![allow(missing_docs)]

use std::collections::BTreeMap;
use std::pin::Pin;

use agent_runtime::registry::{Fingerprint, RegistryId, RegistryRevision};
use agent_runtime::runtime::SessionHandle;
use agent_runtime_core::cancel::CancelReason;
use agent_runtime_core::clock::Timestamp;
use agent_runtime_core::content::InternalTurnSource;
use agent_runtime_core::delegation::WorkspacePolicy;
use agent_runtime_core::error::RuntimeError;
use agent_runtime_core::event::EventEnvelope as CanonicalEvent;
use agent_runtime_core::goal::GoalProjection;
use agent_runtime_core::ids::{
    AttemptId, CacheOperationId, ChildId, EventId, InteractionRequestId, QuestionId, RequestId,
    SessionId, SteerId, ToolCallId, TurnId,
};
use agent_runtime_core::interaction::{InteractionOutcomeKind, InteractionSensitivity};
use agent_runtime_core::manifest::{ActivatedCapability, SegmentId, SegmentKind, SummaryCoverage};
use agent_runtime_core::metadata::Metadata;
use agent_runtime_core::provider::{
    CacheAvailabilityEvidence, CacheIdentity, FinishReason, ModelId, ProviderAttemptPurpose,
    ProviderError, RateLimitSnapshot,
};
use agent_runtime_core::steer::SteerDiscardReason;
use agent_runtime_core::usage::UsageRecord;
use futures_core::Stream;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use agent_runtime_core::event::{
    BudgetCategory, CacheOperationOutcome, CacheOperationReason, CacheState, ChildPhase,
    ChildRecoveryState, CompactionReason, EstimationConfidence, GoalUpdateCause, LimitKind,
    ModelFallbackReason, PlanItemProjection, PlanItemStatus, PlanSensitivity, TurnFinish,
};

/// Current Smith client protocol revision.
pub const SMITH_CLIENT_PROTOCOL_VERSION: u32 = 1;
/// Oldest client protocol revision this build accepts.
pub const MIN_SUPPORTED_SMITH_CLIENT_PROTOCOL_VERSION: u32 = 1;

macro_rules! smith_id {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

smith_id!(SmithSessionId);
smith_id!(SmithToolCallId);
smith_id!(SmithChildId);
smith_id!(SmithInteractionRequestId);

/// Stable approval request projection for Smith clients. Raw arguments,
/// credentials, and unbounded resource values are deliberately absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmithApprovalRequest {
    pub protocol_version: u32,
    pub request_id: String,
    pub tool: String,
    pub operation: String,
    pub permissions: Vec<String>,
    pub resource_kind: String,
    pub resource_id: String,
    pub risk: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Smith-client decision for an out-of-band approval request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmithApprovalDecision {
    AllowOnce,
    Deny,
}

/// Metadata-only Smith client interaction request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmithInteractionRequest {
    pub protocol_version: u32,
    pub request: SmithInteractionRequestId,
    pub call: SmithToolCallId,
    pub question_count: u8,
    pub sensitivity: String,
}

/// Smith-owned usage projection. Its nested counters retain Agent Runtime's
/// stable value types during protocol v1 while the outer contract belongs to
/// Smith.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmithUsage {
    pub record: UsageRecord,
}

/// Public source found by provider-hosted web search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmithHostedSource {
    /// Source title, when the provider reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Source URL.
    #[serde(default)]
    pub url: String,
}

/// What a provider-hosted search step did when it was not a search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SmithHostedSearchAction {
    /// Opened a page.
    OpenPage {
        /// Page URL, when the provider reported one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    /// Searched for text within a page.
    FindInPage {
        /// Page URL, when the provider reported one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        /// Text sought, when the provider reported it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pattern: Option<String>,
    },
}

/// Smith-owned event envelope. `schema_version` preserves the canonical wire
/// value for existing machine-output compatibility; the Smith protocol version
/// is negotiated with [`SMITH_CLIENT_PROTOCOL_VERSION`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SmithEvent {
    pub schema_version: u32,
    pub seq: u64,
    pub id: EventId,
    pub session: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<TurnId>,
    pub timestamp: Timestamp,
    pub payload: SmithEventKind,
    #[serde(default, skip_serializing_if = "Metadata::is_empty")]
    pub metadata: Metadata,
}

impl SmithEvent {
    /// Constructs a Smith event for deterministic client fixtures.
    pub fn new(
        seq: u64,
        id: EventId,
        session: SessionId,
        turn: Option<TurnId>,
        timestamp: Timestamp,
        payload: SmithEventKind,
    ) -> Self {
        Self {
            schema_version: agent_runtime_core::event::SCHEMA_VERSION,
            seq,
            id,
            session,
            turn,
            timestamp,
            payload,
            metadata: Metadata::new(),
        }
    }

    /// Projects one canonical envelope without changing its identity or order.
    pub fn project(canonical: &CanonicalEvent) -> Result<Self, ClientProjectionError> {
        let value = serde_json::to_value(canonical)?;
        Ok(serde_json::from_value(value)?)
    }

    /// Projects a canonical envelope without ever dropping its causal slot.
    ///
    /// A payload added by a newer Agent Runtime becomes `Unknown`; if an
    /// otherwise malformed projection is encountered, the original envelope
    /// identity, sequence, timestamp, turn, and bounded metadata are retained.
    pub fn project_or_unknown(canonical: &CanonicalEvent) -> Self {
        Self::project(canonical).unwrap_or_else(|_| Self {
            schema_version: canonical.schema_version,
            seq: canonical.seq,
            id: canonical.id.clone(),
            session: canonical.session.clone(),
            turn: canonical.turn.clone(),
            timestamp: canonical.timestamp,
            payload: SmithEventKind::Unknown,
            metadata: canonical.metadata.clone(),
        })
    }

    /// Attaches client presentation metadata.
    pub fn with_metadata(mut self, metadata: Metadata) -> Self {
        self.metadata = metadata;
        self
    }
}

/// Smith-owned presentation vocabulary.
///
/// Every canonical variant used by Smith is mirrored. Future payloads read from a
/// newer journal deserialize as `Unknown` without losing their causal slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SmithEventKind {
    /// A provider-hosted web search or page step and its public sources.
    HostedSearch {
        /// Page action, absent for a plain search.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<SmithHostedSearchAction>,
        /// Query, when the provider reported one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        /// Sources found by the search, empty when none were reported.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sources: Vec<SmithHostedSource>,
    },
    SessionStarted,
    TurnStarted,
    TurnSteerCommitted {
        steer: SteerId,
        ordinal: u64,
    },
    TurnSteerDiscarded {
        steer: SteerId,
        ordinal: u64,
        reason: SteerDiscardReason,
    },
    InternalTurnStarted {
        source: InternalTurnSource,
    },
    RegistrySnapshotSealed {
        snapshot: Fingerprint,
        entries: u32,
    },
    ScopedViewDerived {
        snapshot: Fingerprint,
        view: Fingerprint,
        visible_entries: u32,
    },
    ModelProfileResolved {
        provider: String,
        model: ModelId,
        profile: Fingerprint,
    },
    ModelFallback {
        from_provider: String,
        from_model: ModelId,
        to_provider: String,
        to_model: ModelId,
        candidate_index: usize,
        total_candidates: usize,
        reason: ModelFallbackReason,
        elapsed_ms: u64,
        first_response_timeout_ms: Option<u64>,
    },
    CapabilityRetrievalPerformed {
        resolver_revision: RegistryRevision,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index_revision: Option<RegistryRevision>,
        candidates: Vec<RegistryId>,
    },
    CapabilitiesActivated {
        epoch: u32,
        activation: Vec<ActivatedCapability>,
    },
    ContextPlanned {
        context: Fingerprint,
        cache_plan: Fingerprint,
        segment_count: u32,
        totals: BTreeMap<SegmentKind, u32>,
        #[serde(default)]
        input_tokens: u32,
        input_budget_tokens: u32,
        reserved_tokens: u32,
        confidence: EstimationConfidence,
        /// Images replaced because the model does not accept image input.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        images_text_only: Option<u32>,
        /// Images replaced because they fall outside the inline window.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        images_windowed: Option<u32>,
    },
    ContextCompacted {
        context: Fingerprint,
        reason: CompactionReason,
        evicted: Vec<SegmentId>,
        summaries: Vec<SummaryCoverage>,
        reclaimed_tokens: u32,
    },
    PlanUpdated {
        revision: u64,
        sensitivity: PlanSensitivity,
        counts: BTreeMap<String, u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        items: Option<Vec<PlanItemProjection>>,
    },
    GoalUpdated {
        cause: GoalUpdateCause,
        sensitivity: PlanSensitivity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal: Option<GoalProjection>,
    },
    CachePlanChanged {
        cache_plan: Fingerprint,
        preserved_prefix_tokens: u32,
        invalidated_prefix_tokens: u32,
        provider_cache_supported: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_divergence: Option<agent_runtime_core::event::RequestDivergence>,
    },
    BudgetFailure {
        category: BudgetCategory,
        requested_tokens: u32,
        limit_tokens: u32,
    },
    ProviderAttemptStarted {
        request: RequestId,
        attempt: AttemptId,
        index: u32,
        model: String,
    },
    /// A turn is running on an installed coding agent rather than Smith's own
    /// loop. Surfaces carry this so a harness turn is never mistaken for one
    /// Smith executed itself.
    ExternalSessionStarted {
        session: String,
    },
    /// Assistant prose from a harness turn.
    ExternalText {
        text: String,
    },
    /// Reasoning from a harness turn.
    ExternalReasoning {
        text: String,
    },
    /// A tool the installed agent ran itself.
    ///
    /// Smith did not dispatch it, did not approve it, and cannot vouch for it,
    /// so it is deliberately distinct from `ToolCallRequested`.
    ///
    /// `detail` is what the agent reported the call was: for Claude Code the
    /// tool-use input, for Codex the completed item. It is the only account
    /// of the call that exists -- there is no canonical tool history to read
    /// it back from, because the runtime never dispatched it -- so it is
    /// carried here rather than dropped, and every field a client displays is
    /// selected and bounded by a reviewed projector. Absent in events
    /// projected from a journal written before it was carried.
    ExternalToolInvoked {
        id: String,
        name: String,
        #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
        detail: serde_json::Value,
    },
    /// The outcome of a tool the installed agent ran itself.
    ///
    /// `detail` is the agent's own account of the outcome; see
    /// [`Self::ExternalToolInvoked`].
    ExternalToolCompleted {
        id: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
        detail: serde_json::Value,
    },
    TextDelta {
        request: RequestId,
        attempt: AttemptId,
        text: String,
    },
    ReasoningDelta {
        request: RequestId,
        attempt: AttemptId,
        text: String,
        redacted: bool,
    },
    ProviderAttemptOutputCommitted {
        request: RequestId,
        attempt: AttemptId,
    },
    ProviderAttemptOutputDiscarded {
        request: RequestId,
        attempt: AttemptId,
    },
    ToolCallRequested {
        call: ToolCallId,
        name: String,
        argument_keys: Vec<String>,
        argument_fingerprint: Fingerprint,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        arguments: Option<Value>,
    },
    InteractionRequested {
        request: InteractionRequestId,
        call: ToolCallId,
        question_count: u8,
        sensitivity: InteractionSensitivity,
    },
    InteractionResolved {
        request: InteractionRequestId,
        call: ToolCallId,
        outcome: InteractionOutcomeKind,
    },
    ToolCallCompleted {
        call: ToolCallId,
        name: String,
        is_error: bool,
    },
    Downgrade {
        capability: String,
        detail: String,
    },
    Usage {
        record: UsageRecord,
    },
    CacheObservation {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<RequestId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<AttemptId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_plan: Option<Fingerprint>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_identity: Option<CacheIdentity>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        read_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        write_tokens: Option<u64>,
    },
    CacheStateChanged {
        request: RequestId,
        attempt: AttemptId,
        cache_plan: Fingerprint,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_identity: Option<CacheIdentity>,
        state: CacheState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_read_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        observed_read_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        observed_write_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        missed_tokens: Option<u64>,
        confidence: EstimationConfidence,
    },
    CacheOperationPrepared {
        operation: CacheOperationId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<RequestId>,
        identity: CacheIdentity,
        purpose: ProviderAttemptPurpose,
    },
    CacheOperationRejected {
        operation: CacheOperationId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<RequestId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<AttemptId>,
        identity: CacheIdentity,
        purpose: ProviderAttemptPurpose,
        reason: CacheOperationReason,
    },
    CacheOperationStarted {
        operation: CacheOperationId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<RequestId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<AttemptId>,
        identity: CacheIdentity,
        purpose: ProviderAttemptPurpose,
    },
    CacheOperationCompleted {
        operation: CacheOperationId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<RequestId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<AttemptId>,
        identity: CacheIdentity,
        purpose: ProviderAttemptPurpose,
        outcome: CacheOperationOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<CacheOperationReason>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        metrics: BTreeMap<String, u64>,
    },
    CacheAvailabilityEvidenceRecorded {
        evidence: CacheAvailabilityEvidence,
    },
    CacheOperationSuspended {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<RequestId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<AttemptId>,
        identity: CacheIdentity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation: Option<CacheOperationId>,
        reason: CacheOperationReason,
    },
    RateLimitObservation {
        attempt: AttemptId,
        snapshot: RateLimitSnapshot,
    },
    ProviderAttemptFinished {
        attempt: AttemptId,
        /// Zero-based position of the finished attempt, when supplied by the
        /// current Agent Runtime. Older event payloads omit this metadata.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
        /// Configured total number of attempts, including the first, when
        /// supplied by the current Agent Runtime.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_attempts: Option<u32>,
        finish: FinishReason,
        retryable: bool,
        /// The attempt's own account of an error finish. Older Agent Runtime
        /// revisions omit it; a client must treat absence as "no cause
        /// reported", never as "the attempt succeeded".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<ProviderError>,
        /// Effective wait before an admitted next attempt. `Some(0)` denotes
        /// an immediate admitted retry; `None` denotes no admitted retry.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_delay_ms: Option<u64>,
    },
    LimitReached {
        limit: LimitKind,
    },
    Error {
        error: RuntimeError,
    },
    TurnCompleted {
        finish: TurnFinish,
        #[serde(default = "default_true", skip_serializing_if = "is_true")]
        visible_output: bool,
    },
    ChildSpawned {
        child: ChildId,
        workspace: WorkspacePolicy,
        max_turns: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deadline_ms: Option<u64>,
    },
    ChildProgress {
        child: ChildId,
        phase: ChildPhase,
    },
    ChildNeedsInput {
        child: ChildId,
        child_session: SessionId,
        turn: TurnId,
        call: ToolCallId,
        request: InteractionRequestId,
        question_ids: Vec<QuestionId>,
        sensitivity: InteractionSensitivity,
    },
    ChildCompleted {
        child: ChildId,
        result: String,
    },
    ChildLimitReached {
        child: ChildId,
        limit: LimitKind,
    },
    ChildStopped {
        child: ChildId,
        reason: CancelReason,
    },
    ChildFailed {
        child: ChildId,
        error: RuntimeError,
    },
    SessionShutdown,
    #[serde(other)]
    Unknown,
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

/// Client projection failure. It contains no canonical event body.
#[derive(Debug, thiserror::Error)]
#[error(
    "canonical event could not be projected to Smith client protocol v{SMITH_CLIENT_PROTOCOL_VERSION}"
)]
pub struct ClientProjectionError {
    #[source]
    source: serde_json::Error,
}

impl From<serde_json::Error> for ClientProjectionError {
    fn from(source: serde_json::Error) -> Self {
        Self { source }
    }
}

/// Smith client event stream.
pub type SmithEventStream = Pin<Box<dyn Stream<Item = SmithEvent> + Send>>;

/// Bounded host notification, separate from canonical event sequence numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleNotification {
    /// Root session receiving the notification.
    pub session: String,
    /// Installed plugin name, supplied by the host rather than guest text.
    pub plugin: String,
    /// Ordered untrusted notices, each at most 4096 bytes.
    pub notices: Vec<String>,
    /// Host diagnostic when this module's watcher schedule was stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_reason: Option<String>,
}

impl ModuleNotification {
    /// Text for an immediate transcript notice.
    pub fn display_text(&self) -> String {
        let text = self.stopped_reason.as_ref().map_or_else(
            || self.notices.join("\n"),
            |reason| format!("watcher stopped: {reason}"),
        );
        let text: String = text
            .chars()
            .filter(|character| {
                (!character.is_control() || matches!(*character, '\n' | '\t'))
                    && !matches!(
                        *character,
                        '\u{200b}'..='\u{200f}'
                            | '\u{202a}'..='\u{202e}'
                            | '\u{2060}'..='\u{206f}'
                            | '\u{feff}'
                    )
            })
            .collect();
        format!("{}: {text}", self.plugin)
    }
}

/// Event adapter over one canonical Agent Runtime session.
#[derive(Debug, Clone)]
pub struct SmithSession {
    canonical: SessionHandle,
    module_notifications: tokio::sync::broadcast::Sender<ModuleNotification>,
}

impl SmithSession {
    pub(crate) fn new(canonical: SessionHandle) -> Self {
        let (module_notifications, _) = tokio::sync::broadcast::channel(64);
        Self {
            canonical,
            module_notifications,
        }
    }

    /// Stable session identity.
    pub fn id(&self) -> SmithSessionId {
        SmithSessionId::new(self.canonical.id().as_str())
    }

    /// Subscribes to the Smith-owned deterministic event projection.
    pub fn events(&self) -> SmithEventStream {
        Box::pin(
            self.canonical
                .subscribe()
                .map(|canonical| SmithEvent::project_or_unknown(&canonical)),
        )
    }

    /// Subscribes to immediate module notifications without altering canonical events.
    pub fn module_notifications(&self) -> tokio::sync::broadcast::Receiver<ModuleNotification> {
        self.module_notifications.subscribe()
    }

    pub(crate) fn module_notification_sender(
        &self,
    ) -> tokio::sync::broadcast::Sender<ModuleNotification> {
        self.module_notifications.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    use agent_runtime::provider::fake::FakeProvider;
    use agent_runtime::runtime::{RuntimeBuilder, StartSession};
    use agent_runtime_core::approval::AllowAll;
    use agent_runtime_core::content::UserInput;
    use agent_runtime_core::event::RuntimeEvent;
    use agent_runtime_testkit::scenarios::fake_model_profile;

    #[test]
    fn every_runtime_event_projects_to_a_known_kind() {
        use agent_runtime_core::content::InternalTurnSensitivity;
        use agent_runtime_core::provider::{
            CacheEvidenceKind, CacheEvidenceSource, PromptCacheControl, RateLimitWindow,
        };
        use agent_runtime_core::usage::{Provenance, UsageDelta, UsageSource};

        let cache_identity = CacheIdentity::legacy(
            Fingerprint::of("profile"),
            "provider",
            ModelId::new("model"),
            Vec::new(),
            PromptCacheControl::Implicit,
        );
        let mut rate_limits = RateLimitSnapshot::new();
        rate_limits.push(RateLimitWindow {
            used_percent: Some(82.0),
            ..RateLimitWindow::new("requests")
        });

        macro_rules! assert_projections {
            ($($variant:ident $({ $($field:ident: $value:expr),* $(,)? })?),* $(,)?) => {
                let samples = [$(RuntimeEvent::$variant $({ $($field: $value),* })?),*];
                for payload in samples {
                    // The same list constructs samples and exhaustively matches
                    // the runtime enum except disabled LCM, so a new variant
                    // requires a new sample.
                    match &payload {
                        $(RuntimeEvent::$variant $({ $($field: _),* })? => {}),*,
                        RuntimeEvent::LcmLifecycle { .. } => panic!("Smith does not enable LCM"),
                    }
                    let canonical = CanonicalEvent::new(
                        1,
                        EventId::new("event"),
                        SessionId::new("session"),
                        Some(TurnId::new("turn")),
                        Timestamp::ZERO,
                        payload,
                    );
                    let projected = SmithEvent::project(&canonical).unwrap_or_else(|error| {
                        panic!("{:?} failed projection: {error}", canonical.payload)
                    });
                    assert!(
                        !matches!(projected.payload, SmithEventKind::Unknown),
                        "{:?} projected to Unknown",
                        canonical.payload,
                    );
                    if let RuntimeEvent::ContextPlanned {
                        images_text_only,
                        images_windowed,
                        ..
                    } = canonical.payload
                    {
                        let SmithEventKind::ContextPlanned {
                            images_text_only: projected_text_only,
                            images_windowed: projected_windowed,
                            ..
                        } = projected.payload
                        else {
                            panic!("context plan was not preserved");
                        };
                        assert_eq!(projected_text_only, Some(images_text_only));
                        assert_eq!(projected_windowed, Some(images_windowed));
                    }
                }
            };
        }

        assert_projections!(
            HostedSearch {
                action: None,
                query: Some("rust docs".into()),
                sources: vec![agent_runtime_core::provider::HostedSource {
                    title: Some("Rust".into()),
                    url: "https://doc.rust-lang.org/".into(),
                }],
            },
            SessionStarted,
            TurnStarted,
            TurnSteerCommitted {
                steer: SteerId::new("steer"),
                ordinal: 1,
            },
            TurnSteerDiscarded {
                steer: SteerId::new("steer"),
                ordinal: 1,
                reason: SteerDiscardReason::Cancelled,
            },
            InternalTurnStarted {
                source: InternalTurnSource {
                    kind: "goal".into(),
                    id: "goal".into(),
                    revision: RegistryRevision::new("v1"),
                    sensitivity: InternalTurnSensitivity::Public,
                    goal: None,
                },
            },
            RegistrySnapshotSealed {
                snapshot: Fingerprint::of("snapshot"),
                entries: 1,
            },
            ScopedViewDerived {
                snapshot: Fingerprint::of("snapshot"),
                view: Fingerprint::of("view"),
                visible_entries: 1,
            },
            ModelProfileResolved {
                provider: "provider".into(),
                model: ModelId::new("model"),
                profile: Fingerprint::of("profile"),
            },
            ModelFallback {
                from_provider: "provider".into(),
                from_model: ModelId::new("model"),
                to_provider: "backup".into(),
                to_model: ModelId::new("backup-model"),
                candidate_index: 1,
                total_candidates: 2,
                reason: ModelFallbackReason::FirstResponseTimeout,
                elapsed_ms: 30000,
                first_response_timeout_ms: Some(30000),
            },
            CapabilityRetrievalPerformed {
                resolver_revision: RegistryRevision::new("v1"),
                index_revision: Some(RegistryRevision::new("v1")),
                candidates: vec![RegistryId::skill("skill")],
            },
            CapabilitiesActivated {
                epoch: 1,
                activation: vec![ActivatedCapability::new(
                    RegistryId::skill("skill"),
                    RegistryRevision::new("v1"),
                )],
            },
            ContextPlanned {
                context: Fingerprint::of("context"),
                cache_plan: Fingerprint::of("cache"),
                segment_count: 1,
                totals: BTreeMap::from([(SegmentKind::new("history"), 100)]),
                input_tokens: 100,
                input_budget_tokens: 1_000,
                reserved_tokens: 100,
                confidence: EstimationConfidence::Exact,
                capability_overflow_tokens: None,
                images_text_only: 2,
                images_windowed: 3,
            },
            ContextCompacted {
                context: Fingerprint::of("context"),
                reason: CompactionReason::BudgetExceeded,
                evicted: vec![SegmentId::new("history")],
                summaries: Vec::new(),
                reclaimed_tokens: 100,
            },
            PlanUpdated {
                revision: 1,
                sensitivity: PlanSensitivity::Public,
                counts: BTreeMap::from([("pending".into(), 1)]),
                items: Some(vec![PlanItemProjection {
                    id: "item".into(),
                    text: "task".into(),
                    status: PlanItemStatus::Pending,
                    reason: None,
                }]),
            },
            GoalUpdated {
                cause: GoalUpdateCause::Cleared,
                sensitivity: PlanSensitivity::Public,
                goal: None,
            },
            CachePlanChanged {
                cache_plan: Fingerprint::of("cache"),
                preserved_prefix_tokens: 100,
                invalidated_prefix_tokens: 0,
                provider_cache_supported: true,
                first_changed_fragment: None,
                request_divergence: None,
            },
            BudgetFailure {
                category: BudgetCategory::Context,
                requested_tokens: 130_000,
                limit_tokens: 124_000,
            },
            ProviderAttemptStarted {
                request: RequestId::new("request"),
                attempt: AttemptId::new("attempt"),
                index: 0,
                model: "model".into(),
            },
            TextDelta {
                request: RequestId::new("request"),
                attempt: AttemptId::new("attempt"),
                text: "text".into(),
            },
            ReasoningDelta {
                request: RequestId::new("request"),
                attempt: AttemptId::new("attempt"),
                text: "reasoning".into(),
                redacted: false,
            },
            ProviderAttemptOutputCommitted {
                request: RequestId::new("request"),
                attempt: AttemptId::new("attempt"),
            },
            ProviderAttemptOutputDiscarded {
                request: RequestId::new("request"),
                attempt: AttemptId::new("attempt"),
            },
            ExternalText {
                text: "text".into(),
            },
            ExternalReasoning {
                text: "reasoning".into(),
            },
            ExternalSessionStarted {
                session: "external".into(),
            },
            ExternalToolInvoked {
                id: "tool".into(),
                name: "Read".into(),
                detail: serde_json::json!({"file_path": "README.md"}),
            },
            ExternalToolCompleted {
                id: "tool".into(),
                ok: true,
                detail: serde_json::json!("contents"),
            },
            ToolCallRequested {
                call: ToolCallId::new("call"),
                name: "tool".into(),
                argument_keys: vec!["key".into()],
                argument_fingerprint: Fingerprint::of("arguments"),
                arguments: Some(serde_json::json!({"key": "value"})),
            },
            InteractionRequested {
                request: InteractionRequestId::new("interaction"),
                call: ToolCallId::new("call"),
                question_count: 1,
                sensitivity: InteractionSensitivity::Public,
            },
            InteractionResolved {
                request: InteractionRequestId::new("interaction"),
                call: ToolCallId::new("call"),
                outcome: InteractionOutcomeKind::Answered,
            },
            ToolCallCompleted {
                call: ToolCallId::new("call"),
                name: "tool".into(),
                is_error: false,
            },
            Downgrade {
                capability: "capability".into(),
                detail: "unavailable".into(),
            },
            Usage {
                record: UsageRecord {
                    source: UsageSource::ProviderAttempt,
                    provenance: Provenance::default(),
                    delta: UsageDelta::new(),
                },
            },
            CacheObservation {
                request: Some(RequestId::new("request")),
                attempt: Some(AttemptId::new("attempt")),
                cache_plan: Some(Fingerprint::of("cache")),
                cache_identity: Some(cache_identity.clone()),
                read_tokens: Some(100),
                write_tokens: Some(0),
            },
            CacheStateChanged {
                request: RequestId::new("request"),
                attempt: AttemptId::new("attempt"),
                cache_plan: Fingerprint::of("cache"),
                cache_identity: Some(cache_identity.clone()),
                state: CacheState::WarmObserved,
                expected_read_tokens: Some(100),
                observed_read_tokens: Some(100),
                observed_write_tokens: Some(0),
                missed_tokens: Some(0),
                confidence: EstimationConfidence::Exact,
            },
            CacheOperationPrepared {
                operation: CacheOperationId::new("operation"),
                request: Some(RequestId::new("request")),
                identity: cache_identity.clone(),
                purpose: ProviderAttemptPurpose::CacheKeepalive,
            },
            CacheOperationRejected {
                operation: CacheOperationId::new("operation"),
                request: Some(RequestId::new("request")),
                attempt: Some(AttemptId::new("attempt")),
                identity: cache_identity.clone(),
                purpose: ProviderAttemptPurpose::CacheKeepalive,
                reason: CacheOperationReason::BudgetExceeded,
            },
            CacheOperationStarted {
                operation: CacheOperationId::new("operation"),
                request: Some(RequestId::new("request")),
                attempt: Some(AttemptId::new("attempt")),
                identity: cache_identity.clone(),
                purpose: ProviderAttemptPurpose::CacheKeepalive,
            },
            CacheOperationCompleted {
                operation: CacheOperationId::new("operation"),
                request: Some(RequestId::new("request")),
                attempt: Some(AttemptId::new("attempt")),
                identity: cache_identity.clone(),
                purpose: ProviderAttemptPurpose::CacheKeepalive,
                outcome: CacheOperationOutcome::Completed,
                reason: None,
                metrics: BTreeMap::from([("read_tokens".into(), 100)]),
            },
            CacheAvailabilityEvidenceRecorded {
                evidence: CacheAvailabilityEvidence {
                    source: CacheEvidenceSource::Stream,
                    kind: CacheEvidenceKind::Observation,
                    identity: cache_identity.clone(),
                    request: Some(RequestId::new("request")),
                    attempt: Some(AttemptId::new("attempt")),
                    operation: None,
                    ordering: 1,
                    read_tokens: Some(100),
                    write_tokens: Some(0),
                    refresh_cause: None,
                    guaranteed_until: None,
                    refreshed: None,
                    resource: None,
                    exists: None,
                },
            },
            CacheOperationSuspended {
                request: Some(RequestId::new("request")),
                attempt: Some(AttemptId::new("attempt")),
                identity: cache_identity,
                operation: Some(CacheOperationId::new("operation")),
                reason: CacheOperationReason::CacheMiss,
            },
            RateLimitObservation {
                attempt: AttemptId::new("attempt"),
                snapshot: rate_limits,
            },
            ProviderAttemptFinished {
                attempt: AttemptId::new("attempt"),
                index: Some(0),
                max_attempts: Some(3),
                finish: FinishReason::Stop,
                retryable: false,
                error: None,
                retry_delay_ms: None,
            },
            LimitReached {
                limit: LimitKind::ProviderAttempts,
            },
            Error {
                error: RuntimeError::internal("failed"),
            },
            TurnCompleted {
                finish: TurnFinish::Completed,
                visible_output: true,
            },
            ChildSpawned {
                child: ChildId::new("child"),
                workspace: WorkspacePolicy::SharedProject,
                max_turns: 1,
                max_tokens: Some(1_000),
                deadline_ms: Some(1_000),
            },
            ChildProgress {
                child: ChildId::new("child"),
                phase: ChildPhase::TurnStarted,
            },
            ChildNeedsInput {
                child: ChildId::new("child"),
                child_session: SessionId::new("child-session"),
                turn: TurnId::new("child-turn"),
                call: ToolCallId::new("call"),
                request: InteractionRequestId::new("interaction"),
                question_ids: vec![QuestionId::new("question")],
                sensitivity: InteractionSensitivity::Public,
            },
            ChildCompleted {
                child: ChildId::new("child"),
                result: "done".into(),
            },
            ChildLimitReached {
                child: ChildId::new("child"),
                limit: LimitKind::Output,
            },
            ChildStopped {
                child: ChildId::new("child"),
                reason: CancelReason::UserRequested,
            },
            ChildFailed {
                child: ChildId::new("child"),
                error: RuntimeError::internal("failed"),
            },
            SessionShutdown,
        );
    }

    #[test]
    fn hosted_search_projection_preserves_sources_and_defaults() {
        let canonical = CanonicalEvent::new(
            1,
            EventId::new("event"),
            SessionId::new("session"),
            Some(TurnId::new("turn")),
            Timestamp::ZERO,
            RuntimeEvent::HostedSearch {
                action: None,
                query: Some("rust docs".into()),
                sources: vec![
                    agent_runtime_core::provider::HostedSource {
                        title: Some("Rust".into()),
                        url: "https://doc.rust-lang.org/".into(),
                    },
                    agent_runtime_core::provider::HostedSource {
                        title: None,
                        url: "https://docs.rs/".into(),
                    },
                ],
            },
        );
        let projected = SmithEvent::project(&canonical).unwrap();
        assert_eq!(
            projected.payload,
            SmithEventKind::HostedSearch {
                action: None,
                query: Some("rust docs".into()),
                sources: vec![
                    SmithHostedSource {
                        title: Some("Rust".into()),
                        url: "https://doc.rust-lang.org/".into(),
                    },
                    SmithHostedSource {
                        title: None,
                        url: "https://docs.rs/".into(),
                    },
                ],
            }
        );
        assert_eq!(
            serde_json::to_value(&projected).unwrap(),
            serde_json::to_value(&canonical).unwrap()
        );
        let kind: SmithEventKind =
            serde_json::from_value(serde_json::json!({"event": "hosted_search"})).unwrap();
        assert_eq!(
            kind,
            SmithEventKind::HostedSearch {
                action: None,
                query: None,
                sources: Vec::new(),
            }
        );
    }

    #[test]
    fn hosted_search_projection_preserves_page_actions_and_optional_fields() {
        use agent_runtime_core::provider::HostedSearchAction;

        for (action, expected) in [
            (
                HostedSearchAction::OpenPage {
                    url: Some("https://blog.rust-lang.org/releases/".into()),
                },
                SmithHostedSearchAction::OpenPage {
                    url: Some("https://blog.rust-lang.org/releases/".into()),
                },
            ),
            (
                HostedSearchAction::OpenPage { url: None },
                SmithHostedSearchAction::OpenPage { url: None },
            ),
            (
                HostedSearchAction::FindInPage {
                    url: Some("https://docs.rs/".into()),
                    pattern: Some("Rust".into()),
                },
                SmithHostedSearchAction::FindInPage {
                    url: Some("https://docs.rs/".into()),
                    pattern: Some("Rust".into()),
                },
            ),
            (
                HostedSearchAction::FindInPage {
                    url: None,
                    pattern: None,
                },
                SmithHostedSearchAction::FindInPage {
                    url: None,
                    pattern: None,
                },
            ),
        ] {
            let canonical = CanonicalEvent::new(
                1,
                EventId::new("event"),
                SessionId::new("session"),
                Some(TurnId::new("turn")),
                Timestamp::ZERO,
                RuntimeEvent::HostedSearch {
                    action: Some(action),
                    query: None,
                    sources: Vec::new(),
                },
            );
            let projected = SmithEvent::project(&canonical).unwrap();
            assert_eq!(
                projected.payload,
                SmithEventKind::HostedSearch {
                    action: Some(expected),
                    query: None,
                    sources: Vec::new(),
                }
            );
            assert_eq!(
                serde_json::to_string(&projected).unwrap(),
                serde_json::to_string(&canonical).unwrap()
            );
        }
        for wire in [
            serde_json::json!({"type":"open_page"}),
            serde_json::json!({"type":"find_in_page"}),
        ] {
            let action: SmithHostedSearchAction = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(action).unwrap(), wire);
        }
    }

    #[test]
    fn canonical_projection_preserves_identity_and_known_payloads() {
        let canonical = CanonicalEvent::new(
            7,
            EventId::new("event-7"),
            SessionId::new("session"),
            Some(TurnId::new("turn")),
            Timestamp(9),
            RuntimeEvent::TextDelta {
                request: RequestId::new("request"),
                attempt: AttemptId::new("attempt"),
                text: "hello".into(),
            },
        );
        let projected = SmithEvent::project(&canonical).unwrap();
        assert_eq!(projected.seq, canonical.seq);
        assert_eq!(projected.id, canonical.id);
        assert!(matches!(
            projected.payload,
            SmithEventKind::TextDelta { ref text, .. } if text == "hello"
        ));
    }

    /// A failed attempt's own error must survive projection: it is the only
    /// cause a limit terminal turn ever reports, so dropping it here would
    /// strand the headless result and the TUI with a causeless limit.
    #[test]
    fn a_failed_attempt_s_error_survives_projection() {
        let canonical = CanonicalEvent::new(
            9,
            EventId::new("event-9"),
            SessionId::new("session"),
            Some(TurnId::new("turn")),
            Timestamp(11),
            RuntimeEvent::ProviderAttemptFinished {
                attempt: AttemptId::new("attempt"),
                index: Some(0),
                max_attempts: Some(3),
                finish: agent_runtime_core::provider::FinishReason::Error,
                retryable: true,
                error: Some(agent_runtime_core::provider::ProviderError::new(
                    agent_runtime_core::provider::ProviderErrorKind::Server,
                    "upstream 503",
                )),
                retry_delay_ms: Some(200),
            },
        );
        let projected = SmithEvent::project(&canonical).unwrap();
        let serialized = serde_json::to_value(&projected).unwrap();
        assert_eq!(SMITH_CLIENT_PROTOCOL_VERSION, 1);
        assert_eq!(serialized["schema_version"], canonical.schema_version);
        assert_eq!(serialized["payload"]["index"], 0);
        assert_eq!(serialized["payload"]["max_attempts"], 3);
        assert_eq!(serialized["payload"]["retry_delay_ms"], 200);
        match projected.payload {
            SmithEventKind::ProviderAttemptFinished {
                index: Some(0),
                max_attempts: Some(3),
                retry_delay_ms: Some(200),
                error: Some(error),
                retryable: true,
                ..
            } => assert_eq!(error.message, "upstream 503"),
            payload => panic!("unexpected payload: {payload:?}"),
        }
    }

    /// An older Agent Runtime revision omits the error field entirely; the
    /// projection must read that as "no cause reported", not fail.
    #[test]
    fn an_attempt_without_a_reported_error_still_projects() {
        let value = serde_json::json!({
            "event": "provider_attempt_finished",
            "attempt": "att-1",
            "finish": "error",
            "retryable": true,
        });
        let kind: SmithEventKind = serde_json::from_value(value).unwrap();
        assert!(matches!(
            kind,
            SmithEventKind::ProviderAttemptFinished {
                error: None,
                index: None,
                max_attempts: None,
                retry_delay_ms: None,
                ..
            }
        ));
    }

    /// The only account of a tool an installed agent ran is what the agent
    /// reported: the runtime dispatched nothing, so there is no canonical
    /// tool history a client could read the call back from. Dropping the
    /// detail here left every such row with a name and nothing else.
    #[test]
    fn an_installed_agent_s_reported_tool_detail_survives_projection() {
        let canonical = CanonicalEvent::new(
            8,
            EventId::new("event-8"),
            SessionId::new("session"),
            Some(TurnId::new("turn")),
            Timestamp(10),
            RuntimeEvent::ExternalToolInvoked {
                id: "toolu_1".into(),
                name: "Read".into(),
                detail: serde_json::json!({"file_path": "/repo/README.md"}),
            },
        );
        let projected = SmithEvent::project(&canonical).unwrap();
        assert!(matches!(
            projected.payload,
            SmithEventKind::ExternalToolInvoked { ref detail, .. }
                if detail["file_path"] == "/repo/README.md"
        ));

        let completed = CanonicalEvent::new(
            9,
            EventId::new("event-9"),
            SessionId::new("session"),
            Some(TurnId::new("turn")),
            Timestamp(11),
            RuntimeEvent::ExternalToolCompleted {
                id: "toolu_1".into(),
                ok: true,
                detail: serde_json::json!("1\thello"),
            },
        );
        let projected = SmithEvent::project(&completed).unwrap();
        assert!(matches!(
            projected.payload,
            SmithEventKind::ExternalToolCompleted { ref detail, .. }
                if detail == "1\thello"
        ));
    }

    #[test]
    fn unknown_future_payloads_deserialize_as_a_compatible_event() {
        let value = serde_json::json!({
            "schema_version": 999,
            "seq": 1,
            "id": "event-1",
            "session": "session",
            "timestamp": 0,
            "payload": {"event": "future_runtime_event", "bounded": true}
        });
        let event: SmithEvent = serde_json::from_value(value).unwrap();
        assert_eq!(event.payload, SmithEventKind::Unknown);
    }

    #[test]
    fn durable_replay_projects_identically_to_the_live_envelope() {
        let canonical = CanonicalEvent::new(
            11,
            EventId::new("event-11"),
            SessionId::new("session"),
            Some(TurnId::new("turn")),
            Timestamp(15),
            RuntimeEvent::TurnCompleted {
                finish: TurnFinish::Completed,
                visible_output: true,
            },
        );
        let durable = serde_json::to_vec(&canonical).unwrap();
        let replayed: CanonicalEvent = serde_json::from_slice(&durable).unwrap();
        assert_eq!(
            SmithEvent::project_or_unknown(&canonical),
            SmithEvent::project_or_unknown(&replayed)
        );
    }

    #[test]
    fn module_notice_display_keeps_the_host_label_without_terminal_controls() {
        let notice = ModuleNotification {
            session: "root".into(),
            plugin: "fixture-plugin".into(),
            notices: vec!["line\n\u{1b}[2J\u{202e}untrusted".into()],
            stopped_reason: None,
        };
        let display = notice.display_text();
        assert!(display.starts_with("fixture-plugin: line\n"));
        assert!(!display.contains('\u{1b}'));
        assert!(!display.contains('\u{202e}'));
    }

    #[tokio::test]
    async fn two_client_sessions_do_not_leak_events() {
        async fn session(reply: &str) -> (SessionHandle, SmithSession) {
            let runtime = RuntimeBuilder::new(ModelId::new("fake"))
                .model_profile(fake_model_profile())
                .provider(Arc::new(FakeProvider::text_reply(reply)))
                .approval(Arc::new(AllowAll))
                .build()
                .unwrap();
            let canonical = runtime
                .start_session(StartSession::new())
                .await
                .expect("a session");
            let client = SmithSession::new(canonical.clone());
            (canonical, client)
        }

        async fn turn(
            canonical: &SessionHandle,
            client: &SmithSession,
            prompt: &str,
        ) -> Vec<SmithEvent> {
            let mut events = client.events();
            canonical
                .send(UserInput::text(prompt))
                .expect("accepted turn");
            let mut observed = Vec::new();
            loop {
                let event = tokio::time::timeout(Duration::from_secs(2), events.next())
                    .await
                    .expect("event timeout")
                    .expect("event stream");
                let terminal = matches!(event.payload, SmithEventKind::TurnCompleted { .. });
                observed.push(event);
                if terminal {
                    return observed;
                }
            }
        }

        let (canonical_a, client_a) = session("alpha").await;
        let (canonical_b, client_b) = session("beta").await;
        let (events_a, events_b) = tokio::join!(
            turn(&canonical_a, &client_a, "one"),
            turn(&canonical_b, &client_b, "two")
        );
        assert_ne!(client_a.id(), client_b.id());
        assert!(
            events_a
                .iter()
                .all(|event| event.session.as_str() == client_a.id().as_str())
        );
        assert!(
            events_b
                .iter()
                .all(|event| event.session.as_str() == client_b.id().as_str())
        );
        assert!(events_a.iter().any(
            |event| matches!(&event.payload, SmithEventKind::TextDelta { text, .. } if text == "alpha")
        ));
        assert!(events_b.iter().any(
            |event| matches!(&event.payload, SmithEventKind::TextDelta { text, .. } if text == "beta")
        ));
        canonical_a.shutdown().await.unwrap();
        canonical_b.shutdown().await.unwrap();
    }
}
