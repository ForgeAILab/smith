//! Runtime emits a fixed downgrade category. Keep it for machine consumers,
//! adding the safe route and cause as presentation metadata on that event.
use super::*;
use agent_runtime_core::event::{EventEnvelope, RuntimeEvent};
use agent_runtime_core::metadata::MetaValue;
use agent_runtime_core::observer::EventObserver;

pub(super) fn reason(model: &str, error: &RuntimeError) -> String {
    match error.metadata.get("summary.failure") {
        Some(MetaValue::Text(value)) => value.clone(),
        _ => format!("{model}: {:?} ({:?})", error.kind, error.class),
    }
}

#[derive(Debug, Default)]
pub(crate) struct Diagnostic(Mutex<Option<String>>);
impl Diagnostic {
    pub(super) fn record(&self, model: &str, error: Option<&RuntimeError>) {
        *self.0.lock().expect("summary diagnostic") = error.map(|err| reason(model, err));
    }
    pub(crate) fn enrich(&self, event: &mut EventEnvelope) {
        if let RuntimeEvent::Downgrade { capability, detail } = &event.payload
            && capability == "semantic_summary"
            && detail.starts_with("summary_model_unavailable")
            && let Some(reason) = self.0.lock().expect("summary diagnostic").as_ref()
        {
            event.metadata.insert("summary.failure", reason.clone());
        }
    }
}

#[derive(Debug)]
pub(crate) struct Observed(pub Arc<Diagnostic>, pub Arc<dyn EventObserver>);
impl EventObserver for Observed {
    fn observe(&self, event: &EventEnvelope) {
        if matches!(event.payload, RuntimeEvent::Downgrade { .. }) {
            let mut copy = event.clone();
            self.0.enrich(&mut copy);
            self.1.observe(&copy);
        } else {
            self.1.observe(event);
        }
    }
}
