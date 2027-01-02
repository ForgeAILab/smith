//! The history projector stays the same. Only the policy for the next cut
//! follows the actual planner, including a fallback inside a tool round.
use super::*;
use agent_runtime::context::RequestSizer;
use agent_runtime::harness::{
    ComponentDescriptor, SEMANTIC_SUMMARY_COMPONENT_ID, TurnCommitHook, TurnCommitPatch,
    TurnCommitView, protected_semantic_summary_from_state,
};
use agent_runtime::runtime::{SemanticIdleCompactionAdmission, SessionHandle};
use agent_runtime_core::event::{EventEnvelope, RuntimeEvent};
use agent_runtime_core::usage::UsageDelta;
use async_trait::async_trait;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Default)]
pub(crate) struct Selection {
    index: AtomicUsize,
    pub(super) routes: Vec<Arc<fallback::Alternative>>,
}
impl Selection {
    pub(super) fn new(routes: &[Arc<fallback::Alternative>]) -> Self {
        Self {
            routes: routes.to_vec(),
            index: AtomicUsize::new(0),
        }
    }
    pub(crate) fn current(&self) -> Option<&fallback::Alternative> {
        self.index
            .load(Ordering::Acquire)
            .checked_sub(1)
            .and_then(|i| self.routes.get(i))
            .map(AsRef::as_ref)
    }
}

#[derive(Debug)]
pub(super) struct Window {
    pub(super) planned: AtomicUsize,
    pub(super) full: Arc<SemanticSummaryCoordinator>,
    pub(super) automatic: Arc<SemanticSummaryCoordinator>,
    pub(super) manual: Arc<SemanticSummaryCoordinator>,
}

#[derive(Debug)]
pub(crate) struct Handoff {
    pub(super) selection: Arc<Selection>,
    pub(super) windows: Vec<Window>,
    pub(super) instructions: Arc<crate::summary::SummaryInstructions>,
    pub(super) accounts: Option<Auxiliary>,
    pub(super) above: u64,
    pub(super) explicit: bool,
    pub(super) attempted: Mutex<Option<(usize, usize)>>,
}

impl EventObserver for Handoff {
    fn observe(&self, event: &EventEnvelope) {
        let index = match &event.payload {
            RuntimeEvent::ContextPlanned { .. } => {
                let index = self.selection.index.load(Ordering::Acquire);
                self.windows[index].planned.fetch_add(1, Ordering::Relaxed);
                return;
            }
            RuntimeEvent::ModelProfileResolved {
                provider, model, ..
            } => self
                .selection
                .routes
                .iter()
                .position(|r| r.policy.provider_name == *provider && r.policy.model == *model)
                .map_or(0, |i| i + 1),
            RuntimeEvent::TurnCompleted { .. } | RuntimeEvent::TurnStarted => 0,
            _ => return,
        };
        self.selection.index.store(index, Ordering::Release);
    }
}

#[async_trait]
impl TurnCommitHook for Handoff {
    fn descriptor(&self) -> ComponentDescriptor {
        TurnCommitHook::descriptor(self.windows[0].full.as_ref())
    }
    fn flat_summary(&self) -> Option<&SemanticSummaryCoordinator> {
        let index = self.selection.index.load(Ordering::Acquire);
        let window = &self.windows[index];
        // The first estimate on this model after startup has no usage correction.
        Some(if self.instructions.is_manual() {
            &window.manual
        } else if self.instructions.uses_full_window() || window.planned.load(Ordering::Relaxed) < 2
        {
            &window.full
        } else {
            &window.automatic
        })
    }
    async fn after_commit(&self, view: &TurnCommitView) -> Result<TurnCommitPatch, RuntimeError> {
        self.flat_summary()
            .expect("summary coordinator")
            .after_commit(view)
            .await
    }
}

impl SmithRuntime {
    pub(crate) async fn prepare_handoff(&self, session: &SessionHandle, resume: bool) {
        let Some(hook) = &self.handoff else { return };
        let policy = self.policy();
        let fallback = match &hook.accounts {
            Some(accounts) => {
                accounts
                    .remembered(
                        session.id().as_str(),
                        hook.explicit.then_some(policy.model.as_str()),
                    )
                    .await
            }
            None => None,
        };
        if !resume && fallback.is_none() {
            return;
        }
        let index = fallback.unwrap_or(0);
        let (profile, context, kind) = if let Some(i) = index.checked_sub(1) {
            let route = &hook.selection.routes[i].policy;
            (
                &route.model_profile,
                &route.context_policy,
                &route.provider_kind,
            )
        } else {
            (
                &policy.model_profile,
                &policy.context_policy,
                &policy.provider_kind,
            )
        };
        let window = ContextBudget::from_limits(&profile.limits, context).input_budget as u64;
        let sizer = crate::image_sizing::SmithRequestSizer::for_provider_and_model(
            kind,
            profile.model.as_str(),
        );
        let prior = session
            .snapshot()
            .extension_state
            .get(SEMANTIC_SUMMARY_COMPONENT_ID)
            .and_then(|s| protected_semantic_summary_from_state(s, UsageDelta::new()).ok());
        let mut count = prior.as_ref().map_or(0, |s| {
            let chars = s.body.as_str().chars().count()
                + s.attachments
                    .iter()
                    .map(|a| a.label.chars().count() + a.text.chars().count() + 4)
                    .sum::<usize>();
            chars.div_ceil(4) as u64 + 4
        });
        let len = session.with_history(|history| {
            for (i, message) in history.iter().enumerate() {
                if prior.as_ref().is_none_or(|s| {
                    i >= s.omit_prefix || s.retained_users.binary_search(&i).is_ok()
                }) {
                    count += u64::from(sizer.size_message(message));
                }
            }
            history.len()
        });
        if !due(
            count,
            window.saturating_sub(policy.system_prompt.len() as u64 / 4),
            fallback.is_some(),
            hook.above,
        ) {
            return;
        }
        // A resume followed by submission is a single boundary, even on failure.
        if hook
            .attempted
            .lock()
            .expect("handoff")
            .replace((len, index))
            == Some((len, index))
        {
            return;
        }
        hook.selection.index.store(index, Ordering::Release);
        let guard = hook.instructions.full_window();
        let result = session
            .try_semantic_compaction(crate::summary::HANDOFF, 0)
            .await;
        drop(guard);
        hook.selection.index.store(0, Ordering::Release);
        match result {
            Ok(SemanticIdleCompactionAdmission::Accepted {
                summary: Some(_), ..
            }) => {
                if let Some(record) = session
                    .snapshot()
                    .usage
                    .records()
                    .iter()
                    .rev()
                    .find(|r| r.provenance.purpose.as_deref() == Some(crate::summary::HANDOFF))
                    && let Some(report) = &record.provenance.summary
                {
                    let (before, after) = (report.tokens_before, report.tokens_after);
                    if fallback.is_some() {
                        self.account_reports.summarized(before, after);
                    } else {
                        self.account_reports
                            .notice(crate::rotation::summary_notice(before, after));
                    }
                }
            }
            Err(error) => {
                tracing::warn!(kind=?error.kind,"handoff summary not admitted; preserving history")
            }
            _ => {}
        }
    }
}

fn due(tokens: u64, window: u64, remembered: bool, above: u64) -> bool {
    tokens > window || (remembered && above != 0 && tokens > above)
}

#[test]
fn only_proactive_handoffs_obey_the_user_threshold() {
    assert!(!due(100_000, 200_000, true, 100_000));
    assert!(due(100_001, 200_000, true, 100_000));
    assert!(!due(180_000, 200_000, true, 0));
    assert!(!due(180_000, 200_000, false, 100_000));
    assert!(due(400_000, 200_000, false, 0));
    assert!(due(400_000, 200_000, true, 0));
}
