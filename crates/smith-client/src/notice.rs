//! Client-neutral notice labels and placement.

use std::borrow::Cow;
use std::collections::BTreeSet;

use smith_config::resolve::ImageInput;
use smith_runtime::client::{BudgetCategory, SmithEvent, SmithEventKind};

use crate::format::compact_tokens;

/// Successful automatic summaries only. Idle and handoff have separate notices.
pub fn automatic_summary_notice(record: &agent_runtime_core::usage::UsageRecord) -> Option<String> {
    use agent_runtime_core::usage::SummaryReason;
    let report = record.provenance.summary.as_ref()?;
    (!record.provenance.failed
        && matches!(
            report.reason,
            SummaryReason::InsideTurn | SummaryReason::AfterTurn
        ))
    .then(|| smith_runtime::rotation::summary_notice(report.tokens_before, report.tokens_after))
}

/// Don't repeat the generic fallback line for a remembered plan switch.
pub fn account_fallback_notice(
    event: &SmithEventKind,
    reports: &smith_runtime::rotation::AccountReports,
) -> Option<String> {
    if let SmithEventKind::ModelFallback {
        from_provider,
        reason: smith_runtime::client::ModelFallbackReason::QuotaExhausted,
        ..
    } = event
        && reports.take_plan_switch(from_provider)
    {
        return None;
    }
    model_fallback_notice(event)
}

/// The same fallback decision text for interactive, replay, and headless output.
pub fn model_fallback_notice(event: &SmithEventKind) -> Option<String> {
    let SmithEventKind::ModelFallback {
        from_provider,
        from_model,
        to_provider,
        to_model,
        candidate_index,
        total_candidates,
        reason,
        elapsed_ms,
        first_response_timeout_ms,
    } = event
    else {
        return None;
    };
    use smith_runtime::client::ModelFallbackReason;
    let reason = match reason {
        ModelFallbackReason::FirstResponseTimeout => format!(
            "no response within {}",
            crate::status::render_elapsed(std::time::Duration::from_millis(
                first_response_timeout_ms.unwrap_or(*elapsed_ms)
            ))
        ),
        ModelFallbackReason::CredentialRejected => {
            return Some(format!(
                "{from_provider} rejected its key. Continuing with {to_provider}/{to_model}. Replace the key with: smith setup credential --provider {from_provider}"
            ));
        }
        ModelFallbackReason::QuotaExhausted => "usage limit reached".to_owned(),
        ModelFallbackReason::TransientFailure => "provider retries exhausted".to_owned(),
        ModelFallbackReason::Unavailable => "provider or credential source unavailable".to_owned(),
        ModelFallbackReason::Incompatible => "model cannot serve this request".to_owned(),
    };
    Some(format!(
        "model fallback: {from_provider}/{from_model} ({reason}); trying {to_provider}/{to_model} ({}/{total_candidates})",
        candidate_index.saturating_add(1)
    ))
}

/// Whether a notice records an event or only answers a keypress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticePersistence {
    /// Retained in the conversation transcript.
    Transcript,
    /// Shown in the hint row until the next keypress.
    Feedback,
}

/// A notice kind fixes its existing label and persistence.
///
/// Feedback is reserved for user keypresses that change nothing. Runtime,
/// provider, child, monitor, and recovery reports remain transcript notices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeKind {
    /// Transcript notice labelled `monitor`.
    Monitor,
    /// Transcript notice labelled `marker`.
    Marker,
    /// Transcript notice labelled `account`.
    Account,
    /// Transcript notice labelled `sub-agent`.
    SubAgent,
    /// Transcript notice labelled `local`.
    Local,
    /// Transcript notice labelled `reasoning`.
    Reasoning,
    /// Transcript notice labelled `cache`.
    Cache,
    /// Transcript notice labelled `turn`.
    Turn,
    /// Transcript notice labelled `stale`.
    Stale,
    /// Transcript notice labelled `review`.
    Review,
    /// Transcript notice labelled `resume`.
    Resume,
    /// Transcript notice labelled `questionnaire`.
    Questionnaire,
    /// Transcript notice labelled `provider`.
    Provider,
    /// Transcript notice labelled `limit`.
    Limit,
    /// Transcript notice labelled `budget`.
    Budget,
    /// Transcript notice labelled `downgrade`.
    Downgrade,
    /// Transcript notice labelled `changes`.
    Changes,
    /// Transcript notice labelled `approval`.
    Approval,
    /// Transcript notice labelled `smith`.
    Smith,
    /// Transcript notice labelled `goal`.
    Goal,
    /// Transcript notice labelled `context`.
    Context,
    /// Transcript notice labelled `mcp`.
    Mcp,
    /// Transcript notice labelled `profile`.
    Profile,
    /// Transcript notice labelled `background`.
    Background,
    /// Transcript notice labelled `details`.
    Details,
    /// Transcript notice labelled `retry`.
    Retry,
    /// Transcript notice labelled `integrity`.
    Integrity,
    /// Transcript notice labelled `stream`.
    Stream,
    /// Transcript notice labelled `capabilities`.
    Capabilities,
    /// Transcript notice labelled `started`.
    Started,
    /// Transcript notice labelled `recovered`.
    Recovered,
    /// Transcript notice labelled `resuming`.
    Resuming,
    /// Transcript notice labelled `interrupted`.
    Interrupted,
    /// Transcript notice labelled `needs input`.
    NeedsInput,
    /// Transcript notice labelled `stopped`.
    Stopped,
    /// Transcript notice labelled `agents`.
    Agents,
    /// Transcript notice labelled `session restored`.
    SessionRestored,
    /// Transcript notice labelled `recovery`.
    Recovery,
    /// Transcript notice labelled `help`.
    Help,
    /// Transcript notice labelled `undo`.
    Undo,
    /// Transcript notice labelled `redo`.
    Redo,
    /// Transcript notice labelled `revert`.
    Revert,
    /// A named monitor, retaining the `monitor:<name>` label.
    NamedMonitor(String),
    /// Keypress feedback labelled `smith`.
    CommandRefused,
    /// Keypress feedback labelled `goal`.
    GoalRefused,
    /// Refused exact child resume, labelled `agent`.
    AgentResumeRefused,
    /// Keypress feedback labelled `resume`.
    SessionUnchanged,
    /// Keypress feedback labelled `account`.
    AccountUnchanged,
    /// Keypress feedback labelled `clipboard`.
    Clipboard,
    /// Keypress feedback labelled `background`.
    BackgroundUnavailable,
    /// Keypress feedback labelled `smith`.
    OverlayBlocked,
}

impl NoticeKind {
    /// The existing source wording, independent of the client rendering it.
    pub fn label(&self) -> Cow<'_, str> {
        Cow::Borrowed(match self {
            Self::Monitor => "monitor",
            Self::Marker => "marker",
            Self::Account | Self::AccountUnchanged => "account",
            Self::SubAgent => "sub-agent",
            Self::Local => "local",
            Self::Reasoning => "reasoning",
            Self::Cache => "cache",
            Self::Turn => "turn",
            Self::Stale => "stale",
            Self::Review => "review",
            Self::Resume | Self::SessionUnchanged => "resume",
            Self::Questionnaire => "questionnaire",
            Self::Provider => "provider",
            Self::Limit => "limit",
            Self::Budget => "budget",
            Self::Downgrade => "downgrade",
            Self::Changes => "changes",
            Self::Approval => "approval",
            Self::Smith | Self::CommandRefused | Self::OverlayBlocked => "smith",
            Self::Goal | Self::GoalRefused => "goal",
            Self::AgentResumeRefused => "agent",
            Self::Context => "context",
            Self::Mcp => "mcp",
            Self::Profile => "profile",
            Self::Background | Self::BackgroundUnavailable => "background",
            Self::Details => "details",
            Self::Retry => "retry",
            Self::Integrity => "integrity",
            Self::Stream => "stream",
            Self::Capabilities => "capabilities",
            Self::Started => "started",
            Self::Recovered => "recovered",
            Self::Resuming => "resuming",
            Self::Interrupted => "interrupted",
            Self::NeedsInput => "needs input",
            Self::Stopped => "stopped",
            Self::Agents => "agents",
            Self::SessionRestored => "session restored",
            Self::Recovery => "recovery",
            Self::Help => "help",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::Revert => "revert",
            Self::Clipboard => "clipboard",
            Self::NamedMonitor(name) => return Cow::Owned(format!("monitor:{name}")),
        })
    }

    /// Where this kind belongs; callers cannot override it.
    pub fn persistence(&self) -> NoticePersistence {
        match self {
            Self::CommandRefused
            | Self::GoalRefused
            | Self::AgentResumeRefused
            | Self::SessionUnchanged
            | Self::AccountUnchanged
            | Self::Clipboard
            | Self::BackgroundUnavailable
            | Self::OverlayBlocked => NoticePersistence::Feedback,
            _ => NoticePersistence::Transcript,
        }
    }
}

/// A labelled notice body, without terminal types or styles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Fixes both the label and placement.
    pub kind: NoticeKind,
    /// Existing notice wording.
    pub text: String,
}

/// Presentation-only memory of missing image-input metadata notices.
///
/// Retain this across runtime rebuilds so a model change can introduce a new
/// notice without repeating one for the same session and model.
#[derive(Debug, Default)]
pub struct ImageInputNotices {
    reported: BTreeSet<(String, String, String)>,
}

impl ImageInputNotices {
    /// Reports the first root-session plan that replaces an image on a model
    /// whose image-input metadata is unknown. Older plans without the count
    /// carry no evidence that an image was replaced.
    pub fn observe(
        &mut self,
        event: &SmithEvent,
        root_session: &str,
        provider: &str,
        model: &str,
        image_input: ImageInput,
    ) -> Option<Notice> {
        if event.session.as_str() != root_session || image_input != ImageInput::Unknown {
            return None;
        }
        let SmithEventKind::ContextPlanned {
            images_text_only: Some(count),
            ..
        } = &event.payload
        else {
            return None;
        };
        if *count == 0
            || !self.reported.insert((
                root_session.to_owned(),
                provider.to_owned(),
                model.to_owned(),
            ))
        {
            return None;
        }
        Some(Notice {
            kind: NoticeKind::Provider,
            text: format!(
                "{provider}/{model} has no image-input metadata, so images are sent as \
                 placeholders. Set [models.\"{provider}/{model}\"] input_modalities = \
                 [\"text\", \"image\"] if it accepts images."
            ),
        })
    }
}

/// Which token budget failed, with the requested and allowed counts.
pub fn budget_failure_text(
    category: BudgetCategory,
    requested_tokens: u32,
    limit_tokens: u32,
) -> String {
    let category = match category {
        BudgetCategory::Input => "input",
        BudgetCategory::Context => "context",
        BudgetCategory::Output => "output",
    };
    format!(
        "{category} budget exceeded · {} requested / {} allowed",
        compact_tokens(u64::from(requested_tokens)),
        compact_tokens(u64::from(limit_tokens)),
    )
}

#[cfg(test)]
mod tests;

/// Presentation memory of account-disabled hosted-search notices.
#[derive(Debug, Default)]
pub struct HostedSearchNotices {
    reported: BTreeSet<String>,
}

impl HostedSearchNotices {
    /// Reports a classified hosted-search rejection once per root session.
    pub fn observe(&mut self, event: &SmithEvent, root_session: &str) -> Option<Notice> {
        if event.session.as_str() != root_session {
            return None;
        }
        let SmithEventKind::ProviderAttemptFinished {
            error: Some(error), ..
        } = &event.payload
        else {
            return None;
        };
        if error.kind != agent_runtime_core::provider::ProviderErrorKind::Unsupported
            || error.message != "hosted web search is not enabled for this account"
            || !self.reported.insert(root_session.to_owned())
        {
            return None;
        }
        Some(Notice {
            kind: NoticeKind::Provider,
            text: "Hosted web search is unavailable for this organization.".into(),
        })
    }
}
