//! Select at a request boundary, never while a stream is being consumed.
use super::*;
use crate::pool::RotationMode;
use agent_runtime_core::content::Role;

/// Safe for machine output. Positions are zero-based, just like `account`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AccountSwitch {
    /// Outgoing position.
    pub from: usize,
    /// Incoming position.
    pub to: usize,
    /// Outgoing alias.
    pub from_id: String,
    /// Incoming alias.
    pub to_id: String,
    /// Time the temporary selection expires.
    pub until_ms: Option<u64>,
}

#[derive(Default, Debug)]
struct Reports {
    notices: Vec<String>,
    summarized: Option<String>,
    summarizing: bool,
    plan_switches: BTreeMap<String, usize>,
    session: Option<String>,
    switches: Vec<AccountSwitch>,
    timestamp: Option<fn(u64) -> String>,
    changed: Arc<tokio::sync::Notify>,
}

/// Shared display channel even when only a fallback or child has a pool.
#[derive(Debug, Default, Clone)]
pub struct AccountReports(Arc<Mutex<Reports>>);

impl AccountReports {
    pub(crate) fn set_session(&self, session: String) {
        self.0.lock().expect("reports").session = Some(session);
    }

    pub(super) fn session(&self) -> Option<String> {
        self.0.lock().expect("reports").session.clone()
    }

    /// A specific plan reset replaces the generic quota fallback line.
    pub fn take_plan_switch(&self, provider: &str) -> bool {
        let mut reports = self.0.lock().expect("reports");
        let count = reports.plan_switches.entry(provider.into()).or_default();
        if *count == 0 {
            return false;
        }
        *count -= 1;
        true
    }

    pub(super) fn plan_switch(&self, provider: &str, reset: u64, next: &str, announce: bool) {
        *self
            .0
            .lock()
            .expect("reports")
            .plan_switches
            .entry(provider.into())
            .or_default() += 1;
        if announce {
            self.plan_notice(provider, reset, next);
        }
    }

    pub(crate) async fn auxiliary_switch(
        &self,
        state: &crate::pool_state::ActiveAccounts,
        provider: &str,
        login: &str,
        now: u64,
        reset: u64,
        next: &str,
    ) {
        if let Some(session) = self.session()
            && state.claim(provider, login, now, &session, "notice").await
        {
            self.plan_notice(provider, reset, next);
        }
    }

    pub(crate) fn summarized(&self, before: u64, after: u64) {
        self.0.lock().expect("reports").summarized = Some(format!(
            " (chat summarized: {} → {})",
            rounded(before),
            rounded(after)
        ));
    }

    /// Notes are being written and the conversation waits for them.
    pub fn summarizing(&self) -> bool {
        self.0.lock().expect("reports").summarizing
    }

    /// Mark the wait until the guard goes, also when the user interrupts it.
    pub fn begin_summary(&self) -> Summarizing {
        self.0.lock().expect("reports").summarizing = true;
        Summarizing(self.clone())
    }

    fn plan_notice(&self, provider: &str, reset: u64, next: &str) {
        let mut reports = self.0.lock().expect("reports");
        let time = reports
            .timestamp
            .map_or_else(|| reset.to_string(), |f| f(reset));
        let time = time.get(11..16).unwrap_or(&time);
        let suffix = reports.summarized.take().unwrap_or_default();
        reports.notices.push(format!(
            "{provider} is used up until {time}. Continuing with {next}{suffix}."
        ));
        reports.changed.notify_one();
    }

    // Preflight, the main model and children can all see the same broken
    // profile before the session begins draining startup notices.
    pub(crate) fn warn_fallback(&self, reason: &str) {
        self.notice(format!(
            "warning: continuing without shared fallback: {reason}"
        ));
    }

    pub(crate) fn notice(&self, line: String) {
        let mut reports = self.0.lock().expect("reports");
        if !reports.notices.contains(&line) {
            reports.notices.push(line);
            reports.changed.notify_one();
        }
    }

    /// Format provider reset times in the user's time zone.
    pub fn reporting(&self, timestamp: fn(u64) -> String) {
        self.0.lock().expect("reports").timestamp = Some(timestamp);
    }

    /// Wake the headless writer even while the replay is waiting for output.
    pub async fn notices_ready(&self) {
        let changed = self.0.lock().expect("reports").changed.clone();
        changed.notified().await;
    }

    /// Pending terminal lines, once each.
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().expect("reports").notices)
    }
}

/// The conversation waits for its notes while this lives.
#[derive(Debug)]
pub struct Summarizing(AccountReports);
impl Drop for Summarizing {
    fn drop(&mut self) {
        self.0.0.lock().expect("reports").summarizing = false;
    }
}

/// The line for a summary that made room, for a terminal.
pub fn summary_notice(before: u64, after: u64) -> String {
    format!(
        "Summarized earlier work: {} → {} tokens. The full chat stays on disk.",
        rounded(before),
        rounded(after)
    )
}

fn rounded(tokens: u64) -> String {
    if tokens < 1000 {
        tokens.to_string()
    } else {
        format!("{}k", (tokens + 500) / 1000)
    }
}

impl SharedPool {
    /// Use the host's local time formatting without coupling providers to a UI.
    pub fn reporting(&self, timestamp: fn(u64) -> String) {
        self.reports.reporting(timestamp);
    }

    /// Wait for a pending account notice.
    pub async fn notices_ready(&self) {
        self.reports.notices_ready().await;
    }

    /// Pending terminal lines, once each.
    pub fn take_notices(&self) -> Vec<String> {
        self.reports.take_notices()
    }
    /// Switches for structured output.
    pub fn switches(&self) -> Vec<AccountSwitch> {
        self.reports.0.lock().expect("reports").switches.clone()
    }
    fn time(&self, ms: u64) -> String {
        self.reports
            .0
            .lock()
            .expect("reports")
            .timestamp
            .map_or_else(|| ms.to_string(), |f| f(ms))
    }
    fn notify(&self, line: String) {
        let mut reports = self.reports.0.lock().expect("reports");
        reports.notices.push(line);
        reports.changed.notify_one();
    }
    fn announce(&self, from: usize, reason: &str) {
        let (switch, provider) = self.read(|p| {
            (
                AccountSwitch {
                    from,
                    to: p.active_position(),
                    from_id: p.members()[from].id.clone(),
                    to_id: p.members()[p.active_position()].id.clone(),
                    until_ms: p.until,
                },
                p.provider().to_owned(),
            )
        });
        let name = if provider == "chatgpt" {
            "ChatGPT"
        } else {
            &provider
        };
        self.notify(format!(
            "{name} account {} {reason}. Continuing with {}.",
            switch.from_id, switch.to_id
        ));
        self.reports
            .0
            .lock()
            .expect("reports")
            .switches
            .push(switch);
    }
}

impl PooledProvider {
    /// Provider requests ending in a tool result continue the same user turn.
    /// Preparation and streaming may both inspect a request, but never start
    /// two turns for the same request id.
    pub(super) async fn boundary(&self, request: &ProviderRequest, ctx: &ProviderCallContext) {
        let now = self.now_ms();
        let (state, first, cold) = self.pool.write(|p| {
            let fresh = p.last_request.as_ref() != Some(&ctx.request_id);
            if fresh
                && request
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.role != Role::System)
                    .is_none_or(|m| m.role != Role::Tool)
            {
                if p.failed.contains(&p.main) && p.is_eligible(p.main, now) {
                    p.set_active(p.main);
                }
                p.begin_turn();
            }
            let first = !p.started;
            let cold = p
                .last_at
                .is_none_or(|at| now.saturating_sub(at) >= p.cold_after_ms);
            p.started = true;
            p.last_at = Some(now);
            p.last_request = Some(ctx.request_id.clone());
            (
                if fresh || first {
                    p.state.clone()
                } else {
                    None
                },
                first,
                cold,
            )
        });
        let Some(state) = state else {
            return;
        };
        let state = state.reload().await;
        let change = self.pool.write(|p| {
            let refs = p
                .members()
                .iter()
                .map(|m| m.reference.clone())
                .collect::<Vec<_>>();
            let main = state.position_in(p.provider(), &refs).unwrap_or_default();
            let (pos, until) = state.current(p.provider(), &refs, now);
            let old = p.active_position();
            let manual = main != p.main || (p.until.is_some_and(|at| at > now) && until.is_none());
            let reserved = until.is_some() && state.reserved(p.provider());
            if let Some(at) = until {
                p.restore_cooldown(&state, main, at, now);
            }
            p.state = Some(state);
            if until.is_some() || first && (manual || cold || !p.is_eligible(old, now)) {
                if manual && until.is_none() {
                    p.choose(pos);
                } else if p.is_eligible(pos, now) && !p.failed.contains(&pos) {
                    p.set_active(pos);
                }
                p.main = main;
                p.until = until;
            }
            (old != p.active_position()).then_some((
                old,
                until,
                reserved.then(|| p.members()[main].reserve_percent),
            ))
        });
        if let Some((old, until, reserve)) = change {
            let reason = match (reserve, until) {
                (Some(r), _) => format!("has reached its reserve of {r}%"),
                (_, Some(at)) => format!("is used up until {}", self.pool.time(at)),
                _ => "is no longer selected".into(),
            };
            self.pool.announce(old, &reason);
        }
    }

    async fn check_usage(&self, pos: usize) {
        let now = self.now_ms();
        let monitor = self.pool.read(|p| {
            if p.pinned
                || p.members()[pos].reserve_percent == 0
                || p.readings
                    .get(&pos)
                    .is_some_and(|at| now.saturating_sub(*at) < 180_000)
            {
                return None;
            }
            p.usage.upgrade()
        });
        if let Some(monitor) = monitor {
            monitor.refresh_before_request(pos).await;
            if let Some(id) = self.pool.write(|p| {
                if !p.warned
                    && p.readings
                        .get(&pos)
                        .is_none_or(|at| now.saturating_sub(*at) >= 180_000)
                {
                    p.warned = true;
                    Some(p.members()[pos].id.clone())
                } else {
                    None
                }
            }) {
                self.pool.notify(format!("ChatGPT account {id}: usage unavailable; continuing without a fresh reserve reading."));
            }
        }
        self.pool.write(|p| p.check_windows(pos, self.now_ms()));
    }

    pub(super) async fn ready(&self) -> Result<(), ProviderError> {
        let active = self.pool.read(CredentialPool::active_position);
        if self.pool.read(|p| p.active().is_none()) {
            return Ok(());
        }
        self.check_usage(active).await;
        if self.pool.read(|p| !p.is_eligible(active, self.now_ms())) {
            self.rotate(false, None).await?;
        }
        Ok(())
    }

    pub(super) async fn rotate(
        &self,
        rejected: bool,
        plan: Option<&plan::Attempt>,
    ) -> Result<(), ProviderError> {
        let now = self.now_ms();
        let (mode, from) = self.pool.write(|p| {
            let from = p.active_position();
            p.failed.insert(from);
            (if p.pinned { RotationMode::Off } else { p.mode }, from)
        });
        if mode == RotationMode::Off {
            return Err(self.exhausted());
        }
        let others = self.pool.read(|p| p.eligible_others(now));
        for candidate in others {
            self.check_usage(candidate.position).await;
            if mode == RotationMode::Auto
                && self.pool.read(|p| p.is_eligible(candidate.position, now))
            {
                break;
            }
        }
        let mut offer = self
            .pool
            .read(|p| p.exhaustion_offer(now))
            .ok_or_else(|| self.exhausted())?;
        if rejected {
            offer.trigger = smith_host::rotation::RotationTrigger::CredentialRejected;
        }
        let next = match mode {
            RotationMode::Auto => offer.eligible[0].position,
            RotationMode::Ask => match self.policy.decide(&offer).await {
                RotationDecision::Switch { position }
                    if offer.eligible.iter().any(|m| m.position == position) =>
                {
                    position
                }
                _ => return Err(self.exhausted()),
            },
            RotationMode::Off => unreachable!(),
        };
        if let Some(plan) = plan {
            // The plan record already persists the cooldown. A second swap
            // would outlive a successful probe or an explicit choice.
            self.pool.write(|p| p.set_active(next));
            if let Some(at) = plan.reset {
                if plan.first_notice().await {
                    self.pool
                        .announce(from, &format!("is used up until {}", self.pool.time(at)));
                }
            } else {
                self.pool.announce(from, "is used up");
            }
            return Ok(());
        }
        if rejected {
            // Rejection has no quota reset. Exclude this member for the turn
            // without publishing a fictitious cooldown to other sessions.
            self.pool.write(|p| p.set_active(next));
            self.pool.announce(from, "was rejected");
            return Ok(());
        }
        let (state, provider, main, reference, until, reserve, reason) = self.pool.write(|p| {
            let at = p.cooling_until(from, now).unwrap_or(now);
            let reason = if p.reserves.get(&from).is_some_and(|t| *t > now) {
                format!(
                    "has reached its reserve of {}%",
                    p.members()[from].reserve_percent
                )
            } else {
                format!("is used up until {}", self.pool.time(at))
            };
            p.set_active(next);
            p.until = if next == p.main {
                None
            } else {
                p.cooling_until(p.main, now).or(Some(at))
            };
            (
                p.state.clone(),
                p.provider().to_owned(),
                p.members()[p.main].reference.clone(),
                p.members()[next].reference.clone(),
                p.until,
                p.reserves.get(&p.main).is_some_and(|at| *at > now),
                reason,
            )
        });
        if mode == RotationMode::Auto {
            self.pool.announce(from, &reason);
        }
        if let (Some(state), Some(until)) = (state, until)
            && state
                .swap(&provider, main, reference, until, reserve)
                .await
                .is_err()
        {
            self.pool
                .notify("Could not save temporary account selection.".into());
        }
        Ok(())
    }

    fn exhausted(&self) -> ProviderError {
        let now = self.now_ms();
        self.pool.read(|p| {
            let active = p.active().map_or("unknown", |a| a.label());
            let mut msg = format!("Account {active} is used up");
            for member in p.members() {
                if p.reserves.get(&member.position).is_none_or(|at| *at <= now) {
                    continue;
                }
                let id = &member.id;
                let percent = member.reserve_percent;
                msg.push_str(&format!(
                    "; {id} has reached its reserve of {percent}%. Use --account {id} or lower reserve_percent"
                ));
            }
            let reset = p.earliest_reset(now);
            if let Some(at) = reset {
                msg.push_str(&format!(". Earliest reset: {}", self.pool.time(at)));
            }
            let mut error = ProviderError::new(ProviderErrorKind::LimitExhausted, msg);
            error.limit_resets_at_ms = reset;
            error
        })
    }
}

impl CredentialPool {
    pub(crate) fn unknown_account(&self, user_dir: &std::path::Path) -> String {
        use smith_config::auth_file::OwnerOnlyAuthFile;
        if self.members().is_empty() {
            return "No accounts configured for this provider.".into();
        }
        let entries = self
            .members()
            .iter()
            .filter_map(|m| m.reference.strip_prefix("authfile:").map(String::from))
            .collect::<Vec<_>>();
        let saved = OwnerOnlyAuthFile::new(user_dir)
            .inspect(&entries)
            .unwrap_or_default();
        let choices = self
            .members()
            .iter()
            .map(|m| {
                let label = (|| {
                    let secret = saved.get(m.reference.strip_prefix("authfile:")?)?;
                    let bundle = crate::chatgpt::ChatGptTokenBundle::from_secret(secret).ok()?;
                    Some(
                        bundle
                            .local_account_label(&CredentialRef::parse(&m.reference).ok()?)
                            .masked(),
                    )
                })()
                .unwrap_or_default();
                format!("{}. {} {label}", m.position + 1, m.label())
            })
            .collect::<Vec<_>>();
        format!("Unknown account. Choose: {}", choices.join(", "))
    }
}
