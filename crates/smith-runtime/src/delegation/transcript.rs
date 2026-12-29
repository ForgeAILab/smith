use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use agent_runtime::delegation::{ChildHistorySnapshot, DelegationCoordinator};
use agent_runtime_core::artifact::{
    ArtifactId, ArtifactProvenance, ArtifactRead, ArtifactRef, ArtifactRetention,
    ArtifactSensitivity, ArtifactStore, ArtifactWrite, MAX_ARTIFACT_READ_BYTES,
};
use agent_runtime_core::content::{ContentPart, Message, Role};
use agent_runtime_core::error::{ErrorKind, RuntimeError};
use agent_runtime_core::event::RuntimeEvent;
use agent_runtime_core::ids::{ChildId, ToolCallId};
use agent_runtime_core::tool::{InvocationContext, ToolOutcome};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::journal::DefaultRedactor;
use crate::tool_output::ToolOutputContextPolicy;

const MAX_SNAPSHOTS: usize = 16;
const DEFAULT_PAGE_SIZE: usize = 20;
const MAX_PAGE_SIZE: usize = 100;
const SUMMARY_BYTES: usize = 4096;
const EXCERPT_CHARS: usize = 120;

/// One visible canonical content part. Call identities pair invocations and results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChildTranscriptEntry {
    /// Message/part position within the pinned canonical history.
    pub id: String,
    /// Conversation author: user, assistant, or tool.
    pub role: String,
    /// Visible content kind, including reasoning and tool invocation/result.
    pub kind: String,
    /// A one-line excerpt, full entry text, or a notice identifying an artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Credential-redacted call identity shared by the invocation and its result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// Credential-redacted tool name for invocation/result entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Credential-redacted canonical invocation arguments when inline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Value>,
    /// Whether the canonical tool result reported an error.
    #[serde(default)]
    pub is_error: bool,
    /// Requesting-parent-owned reference to the complete redacted entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<ArtifactRef>,
}

/// A bounded diagnostic read. Cursors pin one immutable historical snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChildTranscriptPage {
    /// Direct child whose history was authorized for this read.
    pub child_id: String,
    /// Runtime session owning the canonical conversation.
    pub child_session_id: String,
    /// Observed lifecycle state at read time, independent of snapshot age.
    pub state: String,
    /// First live event sequence beyond the pinned history boundary.
    pub watermark: u64,
    /// Chronological within a page, with the newest page returned first.
    pub entries: Vec<ChildTranscriptEntry>,
    /// Opaque continuation for older entries in this snapshot, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Explicit retained-history or artifact limitations affecting this page.
    pub unavailable: Vec<String>,
    /// Explains an empty search result without echoing the search string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl ChildTranscriptPage {
    fn fits(&self, budget: usize) -> Result<bool, RuntimeError> {
        let outcome = ToolOutcome::json(serde_json::to_value(self).map_err(serialization)?);
        Ok(serde_json::to_vec(&outcome).map_err(serialization)?.len() <= budget)
    }
}

/// Applies the ordinary display policy without mutating canonical child history.
/// Internal instruction messages and reasoning continuation secrets never leave it.
pub fn project_child_transcript_history(
    history: &[Message],
    redactor: &DefaultRedactor,
) -> Vec<Message> {
    history
        .iter()
        .filter(|message| message.role != Role::System)
        .map(|message| Message {
            role: message.role,
            content: visible_parts(&message.content, redactor),
        })
        .filter(|message| !message.content.is_empty())
        .collect()
}

fn visible_parts(parts: &[ContentPart], redactor: &DefaultRedactor) -> Vec<ContentPart> {
    parts
        .iter()
        .filter_map(|part| match part {
            ContentPart::Text { text } => Some(ContentPart::text(redact_text(text, redactor))),
            ContentPart::Audio {
                url,
                duration_seconds,
                transcript,
            } => Some(ContentPart::Audio {
                url: redact_text(url, redactor),
                duration_seconds: *duration_seconds,
                transcript: transcript
                    .as_deref()
                    .map(|text| redact_text(text, redactor)),
            }),
            ContentPart::Image { url, detail } => Some(ContentPart::Image {
                url: redact_text(url, redactor),
                detail: detail
                    .as_deref()
                    .map(|detail| redact_text(detail, redactor)),
            }),
            ContentPart::ToolCall(call) => {
                let mut call = smith_tools::display::executed_call(call).into_owned();
                call.id = ToolCallId::new(redact_text(call.id.as_str(), redactor));
                call.name = redact_text(&call.name, redactor);
                call.arguments = redactor.redacted_clone(&call.arguments);
                Some(ContentPart::ToolCall(call))
            }
            ContentPart::Reasoning { redacted: true, .. } => None,
            ContentPart::Reasoning { text, .. } => Some(ContentPart::Reasoning {
                text: redact_text(text, redactor),
                redacted: false,
                signature: None,
                producer: None,
            }),
            ContentPart::ToolResult(result) => {
                let mut result = result.clone();
                result.call_id = ToolCallId::new(redact_text(result.call_id.as_str(), redactor));
                result.name = redact_text(&result.name, redactor);
                result.content = visible_parts(&result.content, redactor);
                Some(ContentPart::ToolResult(result))
            }
        })
        .collect()
}

fn redact_text(text: &str, redactor: &DefaultRedactor) -> String {
    match redactor.redacted_clone(&Value::String(text.to_owned())) {
        Value::String(text) => text,
        _ => String::new(),
    }
}

// Keep the same indices for every mode. Index only visible parts and defer
// projection (including expanded tool results) until the read needs them.
enum Source<'a> {
    Observation(&'a agent_runtime_core::event::EventEnvelope),
    Part(usize, usize, Role, &'a ContentPart),
}

fn sources(snapshot: &ChildHistorySnapshot) -> Vec<Source<'_>> {
    let mut entries = Vec::new();
    let mut observations = snapshot.retained_events.iter().collect::<Vec<_>>();
    observations.sort_by_key(|observation| (observation.history_index, observation.event.seq));
    let mut observations = observations
        .into_iter()
        .filter(|o| is_retained_observation(&o.event.payload))
        .peekable();
    for (index, message) in snapshot.history.iter().enumerate() {
        while let Some(observation) = observations.next_if(|o| o.history_index <= index) {
            entries.push(Source::Observation(&observation.event));
        }
        if message.role == Role::System {
            continue;
        }
        for (part_index, part) in message.content.iter().enumerate() {
            if !matches!(part, ContentPart::Reasoning { redacted: true, .. }) {
                entries.push(Source::Part(index, part_index, message.role, part));
            }
        }
    }
    entries.extend(observations.map(|o| Source::Observation(&o.event)));
    entries
}

impl Source<'_> {
    fn id(&self) -> String {
        match self {
            Self::Observation(event) => format!("e{}", event.seq),
            Self::Part(message, part, ..) => format!("m{message}:p{part}"),
        }
    }

    fn project(&self, redactor: &DefaultRedactor) -> Option<ChildTranscriptEntry> {
        let (role, part) = match self {
            Self::Observation(event) => return observed_entry(event, redactor),
            Self::Part(_, _, role, part) => (role, *part),
        };
        let role = match role {
            Role::System => return None,
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        };
        let part = visible_parts(std::slice::from_ref(part), redactor).pop()?;
        let mut entry = ChildTranscriptEntry {
            id: self.id(),
            role: role.into(),
            kind: String::new(),
            text: None,
            call_id: None,
            tool_name: None,
            arguments: None,
            is_error: false,
            artifact: None,
        };
        match part {
            ContentPart::Text { text } => {
                entry.kind = "text".into();
                entry.text = Some(text);
            }
            ContentPart::Reasoning { text, .. } => {
                entry.kind = "reasoning".into();
                entry.text = Some(text);
            }
            ContentPart::Audio { url, .. } => {
                entry.kind = "audio".into();
                entry.text = Some(url);
            }
            ContentPart::Image { url, .. } => {
                entry.kind = "image".into();
                entry.text = Some(url);
            }
            ContentPart::ToolCall(call) => {
                entry.kind = "tool_call".into();
                entry.call_id = Some(call.id.to_string());
                entry.tool_name = Some(call.name);
                entry.arguments = Some(call.arguments);
            }
            ContentPart::ToolResult(result) => {
                entry.kind = "tool_result".into();
                entry.call_id = Some(result.call_id.to_string());
                entry.tool_name = Some(result.name);
                entry.is_error = result.is_error;
                entry.text = Some(
                    if result
                        .content
                        .iter()
                        .all(|part| matches!(part, ContentPart::Text { .. }))
                    {
                        result
                            .content
                            .iter()
                            .filter_map(ContentPart::as_text)
                            .collect::<Vec<_>>()
                            .join("\n")
                    } else {
                        serde_json::to_string(&result.content).expect("content parts serialize")
                    },
                );
            }
        }
        Some(entry)
    }
}

fn is_retained_observation(event: &RuntimeEvent) -> bool {
    matches!(
        event,
        RuntimeEvent::ExternalToolInvoked { .. }
            | RuntimeEvent::ExternalToolCompleted { .. }
            | RuntimeEvent::HostedSearch { .. }
    )
}

fn observed_entry(
    event: &agent_runtime_core::event::EventEnvelope,
    redactor: &DefaultRedactor,
) -> Option<ChildTranscriptEntry> {
    let mut entry = ChildTranscriptEntry {
        id: format!("e{}", event.seq),
        role: "assistant".into(),
        kind: String::new(),
        text: None,
        call_id: None,
        tool_name: None,
        arguments: None,
        is_error: false,
        artifact: None,
    };
    match &event.payload {
        RuntimeEvent::ExternalToolInvoked { id, name, detail } => {
            entry.kind = "external_tool_call".into();
            entry.call_id = Some(redact_text(id, redactor));
            entry.tool_name = Some(redact_text(name, redactor));
            entry.arguments = Some(redactor.redacted_clone(detail));
        }
        RuntimeEvent::ExternalToolCompleted { id, ok, detail } => {
            entry.kind = "external_tool_result".into();
            entry.role = "tool".into();
            entry.call_id = Some(redact_text(id, redactor));
            entry.is_error = !ok;
            entry.text = Some(redactor.redacted_clone(detail).to_string());
        }
        RuntimeEvent::HostedSearch {
            action,
            query,
            sources,
        } => {
            entry.kind = "hosted_search".into();
            entry.arguments = Some(redactor.redacted_clone(&serde_json::json!({
                "action": action,
                "query": query,
                "sources": sources,
            })));
        }
        _ => return None,
    }
    Some(entry)
}

/// Format only projected, redacted content, never raw history or artifact bytes.
fn summarize(entry: &mut ChildTranscriptEntry, query: Option<&str>) -> bool {
    let text = entry
        .text
        .take()
        .or_else(|| entry.arguments.take().map(|v| v.to_string()))
        .unwrap_or_default();
    entry.text = match query {
        None => Some(excerpt(&text, 0, EXCERPT_CHARS)),
        Some(query) => [
            Some(text.as_str()),
            entry.tool_name.as_deref(),
            entry.call_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        .find_map(|field| {
            // A lowercased byte offset need not be a boundary in the original.
            let folded = field.to_lowercase();
            let at = folded.find(query)?;
            let mut remaining = at;
            let start = field
                .chars()
                .take_while(|c| {
                    let width = c.to_lowercase().map(char::len_utf8).sum::<usize>();
                    if remaining < width {
                        return false;
                    }
                    remaining -= width;
                    true
                })
                .count();
            Some(excerpt(field, start.saturating_sub(36), EXCERPT_CHARS))
        }),
    };
    for field in [&mut entry.tool_name, &mut entry.call_id]
        .into_iter()
        .flatten()
    {
        *field = excerpt(field, 0, 64);
    }
    entry.text.is_some()
}

fn excerpt(text: &str, start: usize, limit: usize) -> String {
    let mut chars = text.chars().skip(start);
    let mut line = String::new();
    if start > 0 {
        line.push('…');
    }
    line.extend(chars.by_ref().take(limit).map(|c| {
        if c.is_whitespace() || c.is_control() {
            ' '
        } else {
            c
        }
    }));
    if chars.next().is_some() {
        line.push('…');
    }
    line
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct TranscriptOptions {
    cursor: Option<String>,
    page_size: Option<usize>,
    query: Option<String>,
    entry: Option<String>,
}

#[derive(Debug, Clone)]
struct Snapshot {
    token: String,
    history: Arc<ChildHistorySnapshot>,
    query: Option<String>,
}

/// Read-only projection and parent-owned artifact access for child conversations.
/// The small snapshot cache bounds retained reads; expired cursors fail explicitly.
#[derive(Debug)]
pub struct ChildTranscriptReader {
    store: Option<Arc<dyn ArtifactStore>>,
    redactor: DefaultRedactor,
    policy: ToolOutputContextPolicy,
    snapshots: Mutex<VecDeque<Snapshot>>,
    next_snapshot: AtomicU64,
}

impl ChildTranscriptReader {
    /// Shares the root's artifact storage, credential registry, and output budget.
    pub fn new(
        store: Option<Arc<dyn ArtifactStore>>,
        redactor: DefaultRedactor,
        policy: ToolOutputContextPolicy,
    ) -> Self {
        Self {
            store,
            redactor,
            policy,
            snapshots: Mutex::new(VecDeque::new()),
            next_snapshot: AtomicU64::new(1),
        }
    }

    pub(super) fn inline_budget(&self, ctx: &InvocationContext) -> usize {
        (self.policy.inline_bytes as usize).min(ctx.output_limit)
    }

    /// The cut-off `agent wait` shares with automatic delivery, so an
    /// unrequested report never grows past the 4 KiB report budget.
    pub(super) fn reply_budget(&self, ctx: &InvocationContext) -> usize {
        (self.policy.child_reply_inline_bytes() as usize).min(ctx.output_limit)
    }

    /// Reads the newest visible steps, or the next older page of the same
    /// snapshot, without executing work or acknowledging a completion.
    pub async fn page(
        &self,
        coordinator: &DelegationCoordinator,
        child: &ChildId,
        cursor: Option<&str>,
        page_size: Option<usize>,
        ctx: &InvocationContext,
    ) -> Result<ChildTranscriptPage, RuntimeError> {
        self.read(
            coordinator,
            child,
            TranscriptOptions {
                cursor: cursor.map(str::to_owned),
                page_size,
                ..Default::default()
            },
            ctx,
        )
        .await
    }

    pub(super) async fn read(
        &self,
        coordinator: &DelegationCoordinator,
        child: &ChildId,
        options: TranscriptOptions,
        ctx: &InvocationContext,
    ) -> Result<ChildTranscriptPage, RuntimeError> {
        // Resolve authority before touching cached content or protected storage.
        let status = coordinator.status(child)?;
        if status.parent != ctx.session {
            return Err(RuntimeError::new(
                ErrorKind::Approval,
                "only the owning root session may read a child transcript",
            ));
        }
        let page_size = options.page_size.unwrap_or(DEFAULT_PAGE_SIZE);
        if options.query.is_some() && options.entry.is_some() {
            return Err(RuntimeError::tool(
                "use either transcript query or entry, not both",
            ));
        }
        let query = options.query.map(|query| query.to_lowercase());
        if query.as_deref() == Some("") {
            return Err(RuntimeError::tool("transcript query must not be empty"));
        }
        if !(1..=MAX_PAGE_SIZE).contains(&page_size) {
            return Err(RuntimeError::tool("transcript page_size must be 1..=100"));
        }
        let (pinned, offset) = if let Some(cursor) = options.cursor.as_deref() {
            let (token, offset) = cursor
                .rsplit_once(':')
                .and_then(|(token, offset)| offset.parse::<usize>().ok().map(|n| (token, n)))
                .ok_or_else(|| RuntimeError::tool("invalid transcript cursor"))?;
            let snapshot = self
                .snapshots
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .find(|candidate| candidate.token == token)
                .cloned()
                .ok_or_else(|| RuntimeError::tool("transcript cursor expired; start a new read"))?;
            if snapshot.history.status.child != *child
                || snapshot.history.status.parent != ctx.session
            {
                return Err(RuntimeError::tool(
                    "transcript cursor belongs to another child",
                ));
            }
            if query.is_some() && query != snapshot.query {
                return Err(RuntimeError::tool(
                    "transcript cursor belongs to another search",
                ));
            }
            (snapshot, offset)
        } else {
            let snapshot = Arc::new(coordinator.child_history(child).await?);
            let ordinal = self.next_snapshot.fetch_add(1, Ordering::Relaxed);
            let token = agent_runtime::registry::hex_digest(&Sha256::digest(format!(
                "{}:{}:{ordinal}:{}",
                ctx.session, child, snapshot.next_event_sequence
            )));
            let pinned = Snapshot {
                token,
                history: snapshot,
                query,
            };
            (pinned, 0)
        };
        let snapshot = &pinned.history;
        let sources = sources(snapshot);
        if offset > sources.len() {
            return Err(RuntimeError::tool(
                "transcript cursor offset is out of range",
            ));
        }
        let mut page = ChildTranscriptPage {
            child_id: child.to_string(),
            child_session_id: snapshot.status.session.to_string(),
            state: super::tool::status_json(&status)["state"]
                .as_str()
                .unwrap_or("unknown")
                .to_owned(),
            watermark: snapshot.next_event_sequence,
            entries: Vec::new(),
            next_cursor: None,
            note: None,
            unavailable: snapshot
                .unavailable_reason
                .iter()
                .map(|reason| {
                    redact_text(reason, &self.redactor)
                        .chars()
                        .take(512)
                        .collect()
                })
                .collect(),
        };
        let budget = if options.entry.is_some() {
            self.inline_budget(ctx)
        } else {
            self.inline_budget(ctx).min(SUMMARY_BYTES)
        };
        if let Some(id) = options.entry {
            // A cursor pins the history, not which entry in it may be opened.
            let mut entry = sources
                .iter()
                .find(|source| source.id() == id)
                .and_then(|source| source.project(&self.redactor))
                .ok_or_else(|| RuntimeError::tool("transcript entry not found"))?;
            self.expand_archived_result(&mut entry, snapshot, &mut page.unavailable)
                .await;
            page.entries.push(entry);
            if !page.fits(budget)? {
                self.offload_entry(&mut page.entries[0], snapshot, ctx)
                    .await?;
            }
        } else {
            let query = pinned.query.as_deref();
            // Count from the end of the pinned history, not from the end of
            // the matches: a search may skip many sources between two hits.
            let mut boundaries = Vec::new();
            for (index, source) in sources.iter().rev().enumerate().skip(offset) {
                let Some(mut entry) = source.project(&self.redactor) else {
                    continue;
                };
                let warnings = page.unavailable.len();
                self.expand_archived_result(&mut entry, snapshot, &mut page.unavailable)
                    .await;
                if !summarize(&mut entry, query) {
                    page.unavailable.truncate(warnings);
                    continue;
                }
                // Only another visible match warrants a cursor. Try the page
                // without one first so the oldest match can use all 4 KiB.
                boundaries.push((index, warnings));
                page.entries.push(entry);
                if page.entries.len() > page_size || !page.fits(budget)? {
                    // Drop the oldest row and its warnings. The cursor itself
                    // may displace another row, so check the actual wire size.
                    while let Some((resume, warnings)) = boundaries.pop() {
                        page.entries.pop();
                        page.unavailable.truncate(warnings);
                        if page.entries.is_empty() {
                            return Err(RuntimeError::tool(
                                "transcript output budget is too small for a readable entry",
                            ));
                        }
                        page.next_cursor = Some(format!("{}:{resume}", pinned.token));
                        if page.fits(budget)? {
                            break;
                        }
                    }
                    break;
                }
            }
            page.entries.reverse();
            if query.is_some() && page.entries.is_empty() {
                page.note = Some("No matching entries in the accessible transcript.".into());
            }
        }
        if !page.fits(budget)? {
            return Err(RuntimeError::tool(
                "transcript output budget is too small for history metadata",
            ));
        }
        // Single-entry and one-page reads should not evict active cursors.
        if page.next_cursor.is_some() && options.cursor.is_none() {
            let mut cache = self
                .snapshots
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.push_back(pinned);
            if cache.len() > MAX_SNAPSHOTS {
                cache.pop_front();
            }
        }
        Ok(page)
    }

    async fn offload_entry(
        &self,
        entry: &mut ChildTranscriptEntry,
        snapshot: &ChildHistorySnapshot,
        ctx: &InvocationContext,
    ) -> Result<(), RuntimeError> {
        let store = self.store.as_ref().ok_or_else(|| {
            RuntimeError::tool("complete transcript entry requires unavailable artifact storage")
        })?;
        let bytes = serde_json::to_vec(entry).map_err(serialization)?;
        let digest = agent_runtime::registry::hex_digest(&Sha256::digest(&bytes));
        let provenance = ArtifactProvenance::new(ctx.session.clone(), "child-transcript");
        let reference = store
            .put(ArtifactWrite {
                bytes,
                media_type: "application/json".into(),
                sensitivity: ArtifactSensitivity::Sensitive,
                retention: ArtifactRetention::Session,
                provenance,
                idempotency_key: format!(
                    "child-transcript:{}:{}:{digest}",
                    snapshot.status.session, entry.id
                ),
            })
            .await
            .map_err(|error| {
                RuntimeError::tool(format!("transcript artifact unavailable: {error}"))
            })?;
        entry.text = Some("Complete redacted entry: read artifact.id with artifact.read.".into());
        entry.arguments = None;
        entry.artifact = Some(reference);
        Ok(())
    }

    async fn expand_archived_result(
        &self,
        entry: &mut ChildTranscriptEntry,
        snapshot: &ChildHistorySnapshot,
        unavailable: &mut Vec<String>,
    ) {
        if entry.kind != "tool_result" {
            return;
        }
        let Some(id) = entry
            .text
            .as_deref()
            .and_then(|text| text.strip_prefix("[artifact id="))
            .and_then(|text| text.split_once(' '))
            .and_then(|(id, _)| ArtifactId::new(id).ok())
        else {
            return;
        };
        match self.read_archived_result(&id, snapshot).await {
            Ok(text) => entry.text = Some(text),
            Err(error) => {
                // A child's raw reference grants the parent no access. Never
                // present an inaccessible source id as a successful retrieval.
                let preview = entry
                    .text
                    .as_deref()
                    .and_then(|text| text.split_once('\n'))
                    .map(|(_, preview)| preview)
                    .unwrap_or_default();
                entry.text = Some(format!("Archived tool output is unavailable.\n{preview}"));
                unavailable.push(format!(
                    "{}: {}",
                    entry.id,
                    redact_text(&error.message, &self.redactor)
                ));
            }
        }
    }

    async fn read_archived_result(
        &self,
        id: &ArtifactId,
        snapshot: &ChildHistorySnapshot,
    ) -> Result<String, RuntimeError> {
        let store = self
            .store
            .as_ref()
            .ok_or_else(|| RuntimeError::tool("child artifact storage is unavailable"))?;
        let mut bytes = Vec::new();
        let mut offset = 0;
        let mut reference = None;
        loop {
            let request = ArtifactRead {
                session: snapshot.status.session.clone(),
                id: id.clone(),
                offset,
                limit: MAX_ARTIFACT_READ_BYTES,
            };
            let chunk = store.read(request.clone()).await.map_err(|error| {
                RuntimeError::tool(format!("child artifact unavailable: {error}"))
            })?;
            chunk
                .validate_for(&request)
                .map_err(|error| RuntimeError::tool(error.to_string()))?;
            if chunk.reference.provenance.session != snapshot.status.session
                || reference
                    .as_ref()
                    .is_some_and(|reference| reference != &chunk.reference)
            {
                return Err(RuntimeError::tool(
                    "child artifact ownership or content changed",
                ));
            }
            reference = Some(chunk.reference.clone());
            if chunk.reference.sensitivity == ArtifactSensitivity::Secret {
                return Err(RuntimeError::tool("child artifact is protected"));
            }
            if bytes.len().saturating_add(chunk.bytes.len())
                > crate::artifact::MAX_SMITH_ARTIFACT_BYTES
            {
                return Err(RuntimeError::tool(
                    "child artifact exceeds the storage bound",
                ));
            }
            bytes.extend_from_slice(&chunk.bytes);
            match chunk.next_offset {
                Some(next) if next > offset => offset = next,
                Some(_) => return Err(RuntimeError::tool("child artifact cursor did not advance")),
                None => break,
            }
        }
        let outcome: ToolOutcome = serde_json::from_slice(&bytes).map_err(serialization)?;
        if let Some(parts) = outcome.content.as_inline() {
            let safe = visible_parts(parts, &self.redactor);
            return serde_json::to_string(&serde_json::json!({
                "value": self.redactor.redacted_clone(&outcome.value),
                "content": safe,
                "is_error": outcome.is_error,
            }))
            .map_err(serialization);
        }
        Err(RuntimeError::tool(
            "nested archived tool output is unavailable",
        ))
    }
}

fn serialization(error: serde_json::Error) -> RuntimeError {
    RuntimeError::tool(format!(
        "transcript content could not be serialized: {error}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_runtime_core::clock::Timestamp;
    use agent_runtime_core::event::EventEnvelope;
    use agent_runtime_core::ids::{EventId, SessionId};

    fn event(seq: u64, payload: RuntimeEvent) -> EventEnvelope {
        EventEnvelope::new(
            seq,
            EventId::new(format!("e{seq}")),
            SessionId::new("child-session"),
            None,
            Timestamp::ZERO,
            payload,
        )
    }

    #[test]
    fn audio_stays_typed_and_redacted_in_child_history_and_entries() {
        let redactor = DefaultRedactor::new().with_secret("PRIVATE");
        let audio = ContentPart::Audio {
            url: "data:audio/wav;base64,PRIVATE".into(),
            duration_seconds: 2,
            transcript: Some("voice PRIVATE".into()),
        };
        let entry = Source::Part(1, 0, Role::User, &audio)
            .project(&redactor)
            .unwrap();
        assert_eq!(entry.kind, "audio");
        assert_eq!(
            entry.text.as_deref(),
            Some("data:audio/wav;base64,[redacted]")
        );
        assert!(
            matches!(visible_parts(&[audio], &redactor).as_slice(), [ContentPart::Audio {duration_seconds:2, transcript:Some(t),..}] if t == "voice [redacted]")
        );
    }

    #[test]
    fn transcript_search_only_sees_displayable_reasoning() {
        let redactor = DefaultRedactor::new().with_secret("TOP_SECRET");
        let reasoning = |redacted| ContentPart::Reasoning {
            text: "Explanation TOP_SECRET".into(),
            redacted,
            signature: Some("PRIVATE_SIGNATURE".into()),
            producer: None,
        };
        for (role, part) in [
            (Role::System, ContentPart::text("private instructions")),
            (Role::Assistant, reasoning(true)),
        ] {
            assert!(Source::Part(0, 0, role, &part).project(&redactor).is_none());
        }
        let visible = Source::Part(1, 0, Role::Assistant, &reasoning(false))
            .project(&redactor)
            .unwrap();
        assert_eq!(visible.text.as_deref(), Some("Explanation [redacted]"));
        for query in ["top_secret", "private_signature"] {
            assert!(!summarize(&mut visible.clone(), Some(query)));
        }
        assert!(summarize(&mut visible.clone(), Some("explanation")));
    }

    #[test]
    fn native_tool_observations_keep_their_reported_origin_and_redact_details() {
        let redactor = DefaultRedactor::new().with_secret("TOP_SECRET");
        let call = observed_entry(
            &event(2, RuntimeEvent::ExternalToolInvoked {
                id:"native-call".into(),
                name:"Read".into(),
                detail:serde_json::json!({"path":"TOP_SECRET/file", "api_key":"STRUCTURAL_SECRET"}),
            }),
            &redactor,
        ).unwrap();
        let result = observed_entry(
            &event(
                3,
                RuntimeEvent::ExternalToolCompleted {
                    id: "native-call".into(),
                    ok: false,
                    detail: serde_json::json!({"output":"TOP_SECRET evidence"}),
                },
            ),
            &redactor,
        )
        .unwrap();
        assert_eq!(call.kind, "external_tool_call");
        assert_eq!(result.kind, "external_tool_result");
        assert_eq!(call.call_id, result.call_id);
        assert!(result.is_error);
        assert_eq!(call.arguments.as_ref().unwrap()["api_key"], "[redacted]");
        assert!(!summarize(&mut call.clone(), Some("structural_secret")));
        assert!(summarize(&mut call.clone(), Some("file")));
        assert!(
            result
                .text
                .as_deref()
                .unwrap()
                .contains("[redacted] evidence")
        );
        let wire = serde_json::to_string(&[call, result]).unwrap();
        assert!(!wire.contains("TOP_SECRET") && !wire.contains("STRUCTURAL_SECRET"));
    }

    #[test]
    fn hosted_search_keeps_observed_metadata_and_ignores_unrelated_events() {
        let redactor = DefaultRedactor::new().with_secret("TOP_SECRET");
        let entry = observed_entry(
            &event(
                4,
                RuntimeEvent::HostedSearch {
                    action: None,
                    query: Some("TOP_SECRET query".into()),
                    sources: Vec::new(),
                },
            ),
            &redactor,
        )
        .unwrap();
        assert_eq!(entry.kind, "hosted_search");
        assert_eq!(entry.id, "e4");
        assert_eq!(entry.arguments.unwrap()["query"], "[redacted] query");
        assert!(observed_entry(&event(5, RuntimeEvent::TurnStarted), &redactor).is_none());
    }
}
