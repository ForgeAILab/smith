//! Metadata preflight and deferred provider construction for model alternatives.

use super::*;
use agent_runtime_core::provider::{
    ModelDescriptor, ProviderCallContext, ProviderErrorKind, ProviderRequest, ProviderStream,
};
use async_trait::async_trait;
use tokio::sync::OnceCell;

/// Model-bound policy retained for event projection and per-binding reporting.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelFallbackPolicy {
    /// Configured provider identity.
    pub provider_name: String,
    /// Concrete wire adapter.
    pub provider_kind: String,
    /// Validated endpoint, when the adapter has one.
    pub endpoint: Option<String>,
    /// Model identity selected on activation.
    pub model: ModelId,
    /// Enforced catalog/profile metadata.
    pub model_profile: ResolvedModelProfile,
    /// Selected named context window.
    pub context_window: Option<String>,
    /// Available named windows for this model.
    pub context_windows: Vec<String>,
    /// Typed reasoning selection.
    pub reasoning: ReasoningRuntimePolicy,
    /// Context reserves and budgets.
    pub context_policy: ContextPolicy,
    /// Structural compaction policy.
    pub compaction_policy: CompactionPolicy,
    /// Per-request generation ask.
    pub max_output_tokens: Option<u32>,
    /// Effective candidate startup budget.
    pub first_response_timeout_ms: Option<u64>,
}

#[derive(Default)]
pub(super) struct PreparedFallbacks {
    pub(super) alternatives: Vec<Arc<Alternative>>,
    pub(super) routes: Vec<agent_runtime::runtime::ModelRoute>,
    pub(super) policies: Vec<ModelFallbackPolicy>,
    pub(super) observers: Vec<Arc<dyn EventObserver>>,
}

/// Reuse the same lazy bindings as the turn planner for one-shot calls. No
/// credential is acquired until a selected alternative actually runs.
#[derive(Debug)]
pub(crate) struct Alternative {
    pub(crate) provider: Arc<dyn Provider>,
    pub(crate) policy: ModelFallbackPolicy,
    declaration: ResolvedProvider,
    label: String,
}

#[derive(Debug)]
pub(crate) struct Auxiliary {
    accounts: crate::pool_state::ActiveAccounts,
    primary: ResolvedProvider,
    choices: Vec<Arc<Alternative>>,
    clock: Arc<dyn Clock>,
    reports: crate::rotation::AccountReports,
}

impl Auxiliary {
    pub(super) fn new(
        request: &RuntimeRequest,
        primary: &ResolvedProvider,
        choices: &[Arc<Alternative>],
    ) -> Option<Self> {
        if choices.is_empty() || primary.kind.value != KIND_OPENAI_COMPATIBLE {
            return None;
        }
        Some(Self {
            accounts: request.active_accounts.clone()?,
            primary: primary.clone(),
            choices: choices.to_vec(),
            clock: request
                .clock
                .clone()
                .unwrap_or_else(|| Arc::new(SystemClock)),
            reports: request.account_reports.clone(),
        })
    }

    pub(super) async fn remembered(&self, session: &str, explicit: Option<&str>) -> Option<usize> {
        let now = self.clock.now().as_millis();
        let state = self.accounts.reload().await;
        let (login, _) = state.login_reset(&self.primary, now, true)?;
        if let Some(model) = explicit
            && !state.probed(&self.primary.name.value, &login, session, model)
        {
            return None;
        }
        self.choices
            .iter()
            .position(|c| state.login_reset(&c.declaration, now, true).is_none())
            .map(|i| i + 1)
    }

    pub(crate) async fn select(&self, images: bool) -> Option<&Alternative> {
        let now = self.clock.now().as_millis();
        let state = self.accounts.reload().await;
        let (login, at) = state.login_reset(&self.primary, now, true)?;
        let choice = self.choices.iter().find(|c| {
            (!images
                || c.policy.endpoint.is_some()
                    && c.policy
                        .model_profile
                        .input_modalities
                        .contains(&Modality::Image))
                && state.login_reset(&c.declaration, now, true).is_none()
        })?;
        self.reports
            .auxiliary_switch(
                &state,
                &self.primary.name.value,
                &login,
                now,
                at,
                &choice.label,
            )
            .await;
        Some(choice)
    }
}

impl smith_module::VisionFallback for Auxiliary {
    fn select<'a>(
        &'a self,
        current: &'a smith_module::VisionBinding,
    ) -> futures_util::future::BoxFuture<'a, Option<smith_module::VisionBinding>> {
        Box::pin(async move {
            let choice = self.select(true).await?;
            Some(smith_module::VisionBinding {
                provider: choice.provider.clone(),
                provider_name: choice.policy.provider_name.clone(),
                model: choice.policy.model.clone(),
                endpoint: choice.policy.endpoint.clone()?,
                output_token_cap: choice.policy.max_output_tokens.unwrap_or(1024).min(1024),
                usage: current.usage.clone(),
                fallback: None,
            })
        })
    }
}

#[derive(Debug)]
struct DeferredProvider {
    request: Box<RuntimeRequest>,
    profile: ResolvedModelProfile,
    adapter: provider::Adapter,
    inner: OnceCell<Arc<dyn Provider>>,
}

impl DeferredProvider {
    async fn acquire(&self) -> Result<&Arc<dyn Provider>, ProviderError> {
        self.inner
            .get_or_try_init(|| async {
                let prepared = provider::prepare(&self.request)
                    .await
                    .map_err(preparation_error)?;
                if prepared.profile.profile != self.profile {
                    return Err(ProviderError::new(
                        ProviderErrorKind::BadRequest,
                        "fallback metadata changed while acquiring the provider",
                    ));
                }
                provider::construct_runtime(
                    &self.request,
                    prepared.adapter,
                    prepared.endpoint,
                    prepared.secret,
                    &prepared.profile.profile,
                    &prepared.reasoning,
                    prepared.command.map(|command| command.provider),
                )
                .map(|stage| stage.provider)
                .map_err(preparation_error)
            })
            .await
    }
}

fn preparation_error(error: FactoryError) -> ProviderError {
    match error {
        FactoryError::Credential(_)
        | FactoryError::CredentialTask
        | FactoryError::CredentialTimeout { .. }
        | FactoryError::MissingHostPolicy { .. } => ProviderError::new(
            ProviderErrorKind::Unavailable,
            "configured fallback provider or credential source is unavailable",
        ),
        FactoryError::ChatGptAuth(_) | FactoryError::XaiAuth(_) => ProviderError::new(
            ProviderErrorKind::Auth,
            "configured fallback login is invalid",
        ),
        _ => ProviderError::new(
            ProviderErrorKind::BadRequest,
            "configured fallback provider failed local validation",
        ),
    }
}

#[async_trait]
impl Provider for DeferredProvider {
    async fn prepare_request(
        &self,
        request: &ProviderRequest,
        ctx: &ProviderCallContext,
    ) -> Result<(), ProviderError> {
        self.acquire().await?.prepare_request(request, ctx).await
    }
    fn describe(&self) -> Vec<ModelDescriptor> {
        vec![ModelDescriptor {
            id: self.profile.model.clone(),
            display_name: self.profile.model.to_string(),
            vendor: self.request.config.provider.kind.value.clone(),
            capabilities: self.profile.capabilities.clone(),
        }]
    }

    fn capabilities(&self, model: &ModelId) -> Option<Capabilities> {
        (model == &self.profile.model).then(|| self.profile.capabilities.clone())
    }

    fn pre_output_replay_safe(&self, request: &ProviderRequest) -> bool {
        if let Some(provider) = &self.request.provider {
            return provider.pre_output_replay_safe(request);
        }
        self.adapter != provider::Adapter::CommandJsonl
            && request.hosted_tools.iter().all(|tool| {
                matches!(
                    tool,
                    agent_runtime_core::provider::HostedTool::WebSearch { .. }
                )
            })
    }

    fn requires_nonempty_assistant_content(&self) -> bool {
        self.request.provider.as_ref().map_or(
            self.adapter == provider::Adapter::AnthropicMessages,
            |provider| provider.requires_nonempty_assistant_content(),
        )
    }

    fn replays_prior_reasoning(&self) -> bool {
        self.request.provider.as_ref().map_or(
            self.adapter == provider::Adapter::OpenAiCompatible,
            |provider| provider.replays_prior_reasoning(),
        )
    }

    fn loads_abilities_in_place(&self) -> bool {
        self.request.provider.as_ref().map_or(
            self.adapter == provider::Adapter::OpenAiCompatible,
            |provider| provider.loads_abilities_in_place(),
        )
    }

    async fn stream(
        &self,
        request: ProviderRequest,
        context: ProviderCallContext,
    ) -> Result<ProviderStream, ProviderError> {
        self.acquire().await?.stream(request, context).await
    }
}

// A shared profile is optional. An explicit list, including one that
// overrides a shared profile, must still validate every entry.
pub(super) fn prepare(
    request: &RuntimeRequest,
) -> futures_util::future::BoxFuture<'_, Result<PreparedFallbacks, FactoryError>> {
    Box::pin(async move {
        let fallback = &request.config.fallback;
        let reason = if let Some(warning) = &fallback.warning {
            warning.clone()
        } else {
            let error = match prepare_inner(request).await {
                Ok(routes) => return Ok(routes),
                Err(error) => error,
            };
            match fallback.models.as_slice() {
                [candidate] => match &candidate.profile {
                    Some(name) => format!("`{name}`: {error}"),
                    None => return Err(error),
                },
                _ => return Err(error),
            }
        };
        request.account_reports.warn_fallback(&reason);
        Ok(PreparedFallbacks::default())
    })
}

pub(super) async fn prepare_for_run(
    request: &mut RuntimeRequest,
) -> Result<PreparedFallbacks, FactoryError> {
    let prepared = prepare(request).await?;
    if prepared.routes.is_empty() && !request.config.fallback.models.is_empty() {
        // Plan probes, reasoning and the first-response timer must all see the
        // routes that actually built, not the original declaration.
        request.config.fallback = Default::default();
    }
    Ok(prepared)
}

async fn prepare_inner(request: &RuntimeRequest) -> Result<PreparedFallbacks, FactoryError> {
    let mut result = PreparedFallbacks::default();
    for (index, candidate) in request.config.fallback.models.iter().enumerate() {
        let mut route = RuntimeRequest::new((*candidate.config).clone(), HostSurface::Child);
        // A deferred route may itself have another candidate behind it.
        route
            .config
            .fallback
            .models
            .extend(request.config.fallback.models.get(index + 1).cloned());
        route.workspace = request.workspace.clone();
        route.approval = request.approval.clone();
        route.credentials = request.credentials.clone();
        route.transport = request.transport.clone();
        route.credential_timeout_ms = request.credential_timeout_ms;
        route.catalog_sources = request.catalog_sources.clone();
        route.model_catalog = request.model_catalog.clone();
        route.persistence_redactor = request.persistence_redactor.clone();
        route.clock = request.clock.clone();
        route.rotation = request.rotation.clone();
        route.active_accounts = request.active_accounts.clone();
        route.account_reports = request.account_reports.clone();
        route.credential_pool =
            if route.config.provider.name.value == request.config.provider.name.value {
                request.credential_pool.clone()
            } else {
                provider::credential_pool_for(&route)
            };
        route.provider = request
            .fallback_providers
            .get(&(
                route.config.provider.name.value.clone(),
                route.config.model.value.clone(),
            ))
            .cloned();
        route.modules = modules::for_config(&request.modules, &route.config);
        route.built_in_tools = request.built_in_tools;
        route.web_search_session = request.web_search_session.clone();
        if route.config.provider.name.value != request.config.provider.name.value
            && let Some(snapshot) = &route.model_catalog
            && let Some(source) = crate::model_catalog::runtime_catalog_source(
                snapshot,
                &route.config.provider.name.value,
                &route.config.provider.kind.value,
                route
                    .config
                    .provider
                    .base_url
                    .as_ref()
                    .map(|url| url.value.as_str()),
            )
        {
            route.catalog_sources.push(source);
        }
        let at_source = |error: FactoryError| {
            FactoryError::Runtime(RuntimeError::config(format!(
                "{}: {error}",
                candidate.source
            )))
        };
        provider::validate_pool_references(&route).map_err(at_source)?;
        let prepared = provider::prepare_metadata(&route)
            .await
            .map_err(at_source)?;
        let timeout = candidate
            .first_response_timeout_ms
            .as_ref()
            .map(|timeout| timeout.value);
        let hosted = web::hosted_tools(
            &route,
            prepared.profile.profile.capabilities.hosted_web_search,
        );
        let endpoint_identity = provider::cache_endpoint_identity(
            &prepared.provider_name,
            &prepared.provider_kind,
            prepared.endpoint.as_deref(),
            provider::active_credential_reference(&route).as_deref(),
        );
        let lazy = Arc::new(DeferredProvider {
            request: Box::new(route),
            profile: prepared.profile.profile.clone(),
            adapter: prepared.adapter,
            inner: OnceCell::new(),
        });
        let backoff = Arc::new(crate::provider_backoff::ProviderBackoff::new(lazy.clone()));
        let mut builder = RuntimeBuilder::new(prepared.model.clone())
            // The candidate plans images at its own provider's rates, as the
            // primary and child routes do.
            .request_sizer(Arc::new(
                crate::image_sizing::SmithRequestSizer::for_provider_and_model(
                    &prepared.provider_kind,
                    prepared.model.as_str(),
                ),
            ))
            .provider(backoff.clone())
            .provider_name(prepared.provider_name.clone())
            .model_profile(prepared.profile.profile.clone())
            .loop_config(prepared.loop_config.clone())
            .hosted_tools(hosted)
            .context_policy(prepared.context_policy.clone())
            .compactor(StructuralCompactor::new(prepared.compaction_policy.clone()))
            .cache_capability(
                endpoint_identity
                    .as_ref()
                    .map(|_| {
                        ProviderCacheCapability::from_contract(
                            RegistryRevision::new(CACHE_CAPABILITY_REVISION),
                            prepared.provider_name.clone(),
                            prepared.profile.profile.capabilities.cache_contract(),
                        )
                    })
                    .unwrap_or_else(|| {
                        ProviderCacheCapability::none(
                            RegistryRevision::new(CACHE_CAPABILITY_REVISION),
                            prepared.provider_name.clone(),
                        )
                    }),
            )
            .clock(
                request
                    .clock
                    .clone()
                    .unwrap_or_else(|| Arc::new(SystemClock)),
            );
        if let Some(identity) = endpoint_identity {
            builder = builder.cache_endpoint_identity(identity);
        }
        let runtime = builder
            .build()
            .map_err(FactoryError::Runtime)
            .map_err(at_source)?;
        result.routes.push(runtime.model_route(timeout));
        result.observers.push(backoff);
        let policy = ModelFallbackPolicy {
            provider_name: prepared.provider_name,
            provider_kind: prepared.provider_kind,
            endpoint: prepared.endpoint,
            model: prepared.model,
            model_profile: prepared.profile.profile,
            context_window: prepared.context_window.active.map(|window| window.name),
            context_windows: prepared.context_window.available,
            reasoning: prepared.reasoning,
            context_policy: prepared.context_policy,
            compaction_policy: prepared.compaction_policy,
            max_output_tokens: prepared.loop_config.max_output_tokens,
            first_response_timeout_ms: timeout,
        };
        result.alternatives.push(Arc::new(Alternative {
            provider: lazy,
            declaration: candidate.config.provider.clone(),
            label: candidate
                .profile
                .clone()
                .unwrap_or_else(|| policy.provider_name.clone()),
            policy: policy.clone(),
        }));
        result.policies.push(policy);
    }
    Ok(result)
}
