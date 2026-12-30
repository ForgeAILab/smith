//! Login-wide plan limits, checked at dispatch (not just when building a host).
use super::*;
use crate::pool::RotationMode;
use crate::pool_state::{ActiveAccounts, inline_login};
use smith_config::resolve::Layer;

#[derive(Debug)]
pub(super) struct Plan {
    accounts: ActiveAccounts,
    endpoint: String,
    provider: String,
    inline: Option<String>,
    explicit: Option<String>,
    next: Option<String>,
}

impl PooledProvider {
    pub(crate) fn with_plan(mut self, request: &crate::factory::RuntimeRequest) -> Self {
        let config = &request.config;
        let provider = &config.provider;
        if let Some(accounts) = &request.active_accounts
            && provider.kind.value == smith_config::model::KIND_OPENAI_COMPATIBLE
            && (!provider.credentials.is_empty() || provider.api_key.is_some())
        {
            self.plan = Some(Arc::new(Plan {
                accounts: accounts.clone(),
                endpoint: provider
                    .base_url
                    .as_ref()
                    .map(|v| v.value.clone())
                    .unwrap_or_default(),
                provider: provider.name.value.clone(),
                inline: provider.api_key.as_ref().map(|v| inline_login(&v.value)),
                explicit: (request.surface != crate::factory::HostSurface::Child
                    && config.model.source.layer >= Layer::CommandLine)
                    .then(|| config.model.value.clone()),
                next: config.fallback.models.first().map(|m| {
                    m.profile
                        .clone()
                        .unwrap_or_else(|| m.config.provider.name.value.clone())
                }),
            }));
        }
        self
    }

    pub(super) async fn plan_attempt(
        &self,
        plan: &Arc<Plan>,
        ctx: &ProviderCallContext,
    ) -> Attempt {
        let state = plan.accounts.reload().await;
        let now = self.now_ms();
        let (login, alternative) = self.pool.write(|p| {
            let login = plan
                .inline
                .clone()
                .unwrap_or_else(|| p.active().expect("credential").reference.clone());
            // Do not offer another known-spent member. The per-turn exclusion
            // is cleared at the next request boundary, not saved as a swap.
            for position in 0..p.members().len() {
                if position != p.active_position()
                    && state
                        .used_until(&plan.provider, &p.members()[position].reference, now)
                        .is_some()
                {
                    p.failed.insert(position);
                }
            }
            let alternative =
                !p.pinned && p.mode != RotationMode::Off && !p.eligible_others(now).is_empty();
            (login, alternative)
        });
        let session = self
            .pool
            .reports
            .session()
            .unwrap_or_else(|| ctx.session.to_string());
        let reset = state.used_until(&plan.provider, &login, now);
        let explicit = if let (Some(_), Some(model)) = (reset, &plan.explicit) {
            state
                .claim(
                    &plan.provider,
                    &login,
                    now,
                    &session,
                    &format!("model:{model}"),
                )
                .await
        } else {
            false
        };
        Attempt {
            skip: reset.is_some() && !explicit && (alternative || plan.next.is_some()),
            reset,
            probe: reset.is_some(),
            login,
            session,
            plan: plan.clone(),
            clock: self.clock.clone(),
            reports: self.pool.reports.clone(),
        }
    }
}

pub(super) struct Attempt {
    skip: bool,
    pub(super) reset: Option<u64>,
    probe: bool,
    login: String,
    session: String,
    plan: Arc<Plan>,
    clock: Arc<dyn Clock>,
    reports: AccountReports,
}

impl Attempt {
    pub(super) fn skipped(&self) -> Option<u64> {
        self.reset.filter(|_| self.skip)
    }

    pub(super) fn has_fallback(&self) -> bool {
        self.plan.next.is_some()
    }

    async fn save(&self, reset: Option<u64>) {
        let now = self.clock.now().as_millis();
        let p = &self.plan;
        if p.accounts
            .set_reset(&p.provider, &self.login, reset, now)
            .await
            .is_err()
        {
            tracing::warn!("could not update plan reset");
        }
    }

    pub(super) async fn record(&mut self, error: &mut ProviderError) {
        let p = &self.plan;
        let now = self.clock.now().as_millis();
        if let Some(at) = smith_config::catalog::zai_reset_ms(&p.endpoint, &error.message, now) {
            error.limit_resets_at_ms = Some(at);
            self.reset = Some(at);
            self.save(Some(at)).await;
            if !self.probe
                && let Some(model) = &p.explicit
            {
                p.accounts
                    .claim(
                        &p.provider,
                        &self.login,
                        now,
                        &self.session,
                        &format!("model:{model}"),
                    )
                    .await;
            }
        }
    }

    pub(super) async fn first_notice(&self) -> bool {
        self.plan
            .accounts
            .claim(
                &self.plan.provider,
                &self.login,
                self.clock.now().as_millis(),
                &self.session,
                "notice",
            )
            .await
    }

    pub(super) async fn fallback(&self) {
        if let (Some(next), Some(reset)) = (&self.plan.next, self.reset) {
            self.reports
                .plan_switch(&self.plan.provider, reset, next, self.first_notice().await);
        }
    }

    pub(super) async fn observe(&mut self, event: &mut ProviderStreamEvent, progress: bool) {
        match event {
            ProviderStreamEvent::Error { error }
                if error.kind == ProviderErrorKind::LimitExhausted =>
            {
                self.record(error).await;
                if !progress {
                    self.fallback().await;
                }
            }
            ProviderStreamEvent::Finish { .. } if self.probe => {
                self.save(None).await;
            }
            _ => {}
        }
    }
}
