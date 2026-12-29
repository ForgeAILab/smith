//! Local account measurements. Indexed only by configured position, never by claims.

use std::sync::Mutex;
use std::time::Instant;

use super::usage::{UsageResponse, fetch_usage};
use super::*;
use crate::rotation::{PoolCredentialSource, SharedPool};

/// A display-only observation. Never serialized or included in debug output.
#[derive(Clone, Default)]
pub struct UsageReading {
    pub(super) plan: Option<&'static str>,
    measured: Option<(RateLimitSnapshot, u64)>,
    failed: bool,
}

impl UsageReading {
    /// Decode a bounded usage response for display, independently of a session.
    pub fn from_payload(body: &[u8], observed_ms: u64) -> Result<Self, ChatGptAuthError> {
        if body.len() > MAX_OAUTH_RESPONSE_BYTES {
            return Err(ChatGptAuthError::ResponseTooLarge);
        }
        let mut reading = Self::default();
        reading.complete(Some(usage::usage_from_json(body)?), observed_ms);
        Ok(reading)
    }

    /// Measured windows and observation time (Unix ms), including stale evidence.
    pub fn measurement(&self) -> Option<(&RateLimitSnapshot, u64)> {
        self.measured.as_ref().map(|(s, at)| (s, *at))
    }

    /// The most recent lookup failed to report consumption.
    pub fn failed(&self) -> bool {
        self.failed
    }

    pub(super) fn complete(&mut self, response: Option<UsageResponse>, now: u64) {
        self.failed = true;
        if let Some(response) = response {
            self.plan = response.plan.or(self.plan);
            if measured(&response.snapshot) {
                self.measured = Some((response.snapshot, now));
                self.failed = false;
            }
        }
    }
}

fn measured(snapshot: &RateLimitSnapshot) -> bool {
    snapshot.windows.iter().any(|w| w.used_percent.is_some())
}

#[derive(Default)]
struct Slot {
    reading: UsageReading,
    revision: u64,
    attempted: Option<Instant>,
    pending: bool,
    done: Arc<tokio::sync::Notify>,
}

impl Slot {
    fn begin(&mut self, now: Instant) -> Option<u64> {
        if self.pending
            || self
                .attempted
                .is_some_and(|at| now.duration_since(at) < Duration::from_secs(60))
        {
            return None;
        }
        self.pending = true;
        self.attempted = Some(now);
        Some(self.revision)
    }

    fn finish(&mut self, revision: u64, response: Option<UsageResponse>, now: u64) {
        self.pending = false;
        self.done.notify_waiters();
        if self.revision == revision {
            self.reading.complete(response, now);
        } else if let Some(response) = response {
            // Headers received during the GET win, but carry no plan.
            self.reading.plan = response.plan.or(self.reading.plan);
        }
    }
}

/// The same source used for attempts. Probing a member must never switch to it.
pub(crate) enum UsageSource {
    Single(Arc<dyn ProviderCredentialSource>),
    Pool(SharedPool, Arc<PoolCredentialSource>),
}

/// Session-local, independent of whether rotation is configured.
pub struct ChatGptUsage {
    source: UsageSource,
    target: ProviderCredentialTarget,
    slots: Vec<Mutex<Slot>>,
    changed: std::sync::atomic::AtomicBool,
}

impl fmt::Debug for ChatGptUsage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChatGptUsage([redacted])")
    }
}

impl ChatGptUsage {
    pub(crate) fn new(source: UsageSource, target: ProviderCredentialTarget) -> Arc<Self> {
        let count = match &source {
            UsageSource::Single(_) => 1,
            UsageSource::Pool(pool, _) => pool.read(|p| p.members().len()),
        };
        Arc::new(Self {
            source,
            target,
            slots: (0..count).map(|_| Mutex::default()).collect(),
            changed: false.into(),
        })
    }

    pub(super) fn active(&self) -> usize {
        match &self.source {
            UsageSource::Single(_) => 0,
            UsageSource::Pool(pool, _) => pool.read(|p| p.active_position()),
        }
    }

    /// Local picker and status projection for a configured slot.
    pub fn reading(&self, position: usize) -> UsageReading {
        self.slots
            .get(position)
            .map(|s| s.lock().expect("usage poisoned").reading.clone())
            .unwrap_or_default()
    }

    /// Wake even an otherwise idle terminal after a background update.
    pub fn take_changed(&self) -> bool {
        self.changed
            .swap(false, std::sync::atomic::Ordering::AcqRel)
    }

    pub(super) fn observe(&self, position: usize, snapshot: &RateLimitSnapshot) {
        if !measured(snapshot) {
            return;
        }
        let mut slot = self.slots[position].lock().expect("usage poisoned");
        slot.revision += 1;
        slot.reading.measured = Some((snapshot.clone(), SystemClock.now().as_millis()));
        slot.reading.failed = false;
        self.changed
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Start a bounded, best-effort refresh without waiting for a lease or HTTP.
    pub fn refresh(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let active = self.active();
        let mut pending = Vec::new();
        for (position, slot) in self.slots.iter().enumerate() {
            if let Some(revision) = slot.lock().expect("usage poisoned").begin(Instant::now()) {
                pending.push((position, revision));
            }
        }
        if pending.is_empty() {
            return;
        }
        pending.sort_by_key(|(position, _)| *position != active);
        let monitor = self.clone();
        handle.spawn(async move {
            // Serialize acquisitions so renewals never race one another in the auth file.
            for (position, revision) in pending {
                // Slow earlier members may have queued this one for a while.
                // Throttle from its actual start, not just the picker opening.
                monitor.slots[position]
                    .lock()
                    .expect("usage poisoned")
                    .attempted = Some(Instant::now());
                monitor.update(position, revision).await;
            }
        });
    }

    /// A reserve must be checked synchronously, not in a background task
    /// that can finish after the inference request has spent it.
    pub(crate) async fn refresh_before_request(self: &Arc<Self>, position: usize) {
        let wait = {
            let mut slot = self.slots[position].lock().expect("usage poisoned");
            if let Some(revision) = slot.begin(Instant::now()) {
                let monitor = self.clone();
                // Keep the pending flag and all waiters live even if the
                // initiating turn is cancelled during this bounded request.
                tokio::spawn(async move {
                    monitor.update(position, revision).await;
                });
            }
            if !slot.pending {
                return;
            }
            slot.done.clone().notified_owned()
        };
        // A picker/startup refresh might already be measuring this login.
        let _ = tokio::time::timeout(Duration::from_secs(11), wait).await;
    }

    async fn update(&self, position: usize, revision: u64) {
        let result = tokio::time::timeout(Duration::from_secs(10), self.fetch(position))
            .await
            .ok()
            .flatten();
        let now = SystemClock.now().as_millis();
        let mut slot = self.slots[position].lock().expect("usage poisoned");
        if slot.revision == revision
            && let Some(response) = &result
            && measured(&response.snapshot)
            && let UsageSource::Pool(pool, _) = &self.source
        {
            pool.write(|p| p.measure(position, response.snapshot.clone(), now));
        }
        slot.finish(revision, result, now);
        self.changed
            .store(true, std::sync::atomic::Ordering::Release);
    }

    async fn fetch(&self, position: usize) -> Option<UsageResponse> {
        let source = match &self.source {
            UsageSource::Single(source) => source.clone(),
            UsageSource::Pool(pool, sources) => {
                let reference = pool.read(|p| p.members()[position].reference.clone());
                sources.member_source(position, &reference).await.ok()?
            }
        };
        let lease = source
            .acquire(
                &self.target,
                CHATGPT_CREDENTIAL_MINIMUM_VALIDITY_MS,
                &Cancellation::new(),
                Deadline::never(),
            )
            .await
            .ok()?;
        fetch_usage(lease.secret().expose(), lease.account()?)
            .await
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_runtime_core::provider_credential::StaticProviderCredentialSource;
    use serde_json::json;

    fn sample() -> UsageResponse {
        usage::usage_from_json(br#"{"plan_type":"business","rate_limit":{"primary_window":{"limit_window_seconds":18000,"used_percent":24}}}"#).unwrap()
    }

    #[test]
    fn failed_lookup_and_throttle_keep_a_real_measurement_and_its_time() {
        let mut slot = Slot::default();
        let t = Instant::now();
        let rev = slot.begin(t).unwrap();
        slot.finish(rev, None, 100);
        assert!(slot.reading.failed());
        assert!(slot.reading.measurement().is_none());
        assert!(slot.begin(t + Duration::from_secs(59)).is_none());
        let rev = slot.begin(t + Duration::from_secs(60)).unwrap();
        assert!(slot.begin(t + Duration::from_secs(180)).is_none());
        slot.finish(rev, Some(sample()), 60_100);
        assert!(!slot.reading.failed());
        slot.finish(rev, None, 120_100);
        assert!(slot.reading.failed());
        let (snapshot, when) = slot.reading.measurement().unwrap();
        assert_eq!(when, 60_100);
        assert_eq!(snapshot.windows.len(), 1);
        assert_eq!(snapshot.windows[0].used_percent, Some(24.0));
        assert_eq!(slot.reading.plan, Some("Business"));
    }

    #[test]
    fn reply_beats_a_stale_fetch_but_uses_its_plan() {
        let source = Arc::new(StaticProviderCredentialSource::new(Secret::new("fixture")));
        let monitor = ChatGptUsage::new(
            UsageSource::Single(source),
            ProviderCredentialTarget::new("chatgpt").unwrap(),
        );
        let revision = monitor.slots[0]
            .lock()
            .unwrap()
            .begin(Instant::now())
            .unwrap();
        let snapshot = codex_rate_limit_snapshot(&[
            ("x-codex-secondary-used-percent".into(), "37".into()),
            ("x-codex-secondary-window-minutes".into(), "10080".into()),
        ]);
        monitor.observe(0, &snapshot);
        monitor.slots[0]
            .lock()
            .unwrap()
            .finish(revision, Some(sample()), 100);
        let reading = monitor.reading(0);
        assert_eq!(reading.plan, Some("Business"));
        assert!(!reading.failed());
        assert_eq!(reading.measurement().unwrap().0, &snapshot);
        assert!(monitor.take_changed());
        assert!(!monitor.take_changed());
        assert!(!format!("{monitor:?}").contains("Business"));
    }

    #[test]
    fn server_plan_is_bounded_and_never_rendered_verbatim() {
        for bad in [
            json!("pro\u{1b}[2J"),
            json!("X".repeat(1024)),
            json!({"label":"pro"}),
            json!("unknown"),
        ] {
            let body = serde_json::json!({"plan_type":bad,"rate_limit":{"primary_window":{"used_percent":8}}});
            let reading = UsageReading::from_payload(body.to_string().as_bytes(), 10).unwrap();
            assert_eq!(reading.plan, None);
            assert!(reading.measurement().is_some());
        }
    }
}
