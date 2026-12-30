//! Credential parsing, resolution, pooling, and renewal.

use super::*;
use smith_config::resolve::ResolvedMcpTransport;

/// Collects every deduplicated environment variable name referenced via
/// `CredentialRef::Env` across a resolved configuration (primary provider and
/// pool, command-provider env, fallback routes, web-search credentials,
/// checkpoint key credential, and MCP server credentials).
pub fn resolved_credential_env_vars(config: &ResolvedConfig) -> Arc<[String]> {
    let mut vars = BTreeSet::new();
    collect_config_credential_env_vars(config, &mut vars);
    Arc::from(vars.into_iter().collect::<Vec<_>>())
}

/// Collects every deduplicated environment variable name referenced via
/// `CredentialRef::Env` across a runtime request, including its primary config
/// and any pre-resolved vision, advisor, compaction, and child profile configs.
pub fn request_credential_env_vars(request: &RuntimeRequest) -> Arc<[String]> {
    let mut vars = BTreeSet::new();
    collect_config_credential_env_vars(&request.config, &mut vars);
    if let Some(vision) = &request.vision_profile {
        collect_config_credential_env_vars(&vision.config, &mut vars);
    }
    if let Some(advisor) = &request.advisor_profile {
        collect_config_credential_env_vars(&advisor.config, &mut vars);
    }
    if let Some(compaction) = &request.compaction_profile {
        collect_config_credential_env_vars(&compaction.config, &mut vars);
    }
    for child in &request.child_profiles {
        collect_config_credential_env_vars(&child.config, &mut vars);
        if let Some(vision) = &child.vision_profile {
            collect_config_credential_env_vars(&vision.config, &mut vars);
        }
    }
    Arc::from(vars.into_iter().collect::<Vec<_>>())
}

fn collect_config_credential_env_vars(config: &ResolvedConfig, vars: &mut BTreeSet<String>) {
    for reference in &config.provider.credentials {
        collect_parsed_credential_ref(&reference.value, vars);
    }
    if let Some(command) = &config.provider.command {
        collect_mcp_values(&command.env, vars);
    }
    for fallback in &config.fallback.models {
        collect_config_credential_env_vars(&fallback.config, vars);
    }
    if let Some(api_key) = &config.web.search.api_key {
        collect_credential_ref(&api_key.value, vars);
    }
    if let Some(checkpoint_key) = &config.persistence.checkpoint_key_credential {
        collect_parsed_credential_ref(&checkpoint_key.value, vars);
    }
    for server in config.mcp.servers.values() {
        collect_mcp_values(&server.env, vars);
        match &server.transport {
            ResolvedMcpTransport::Stdio { .. } => {}
            ResolvedMcpTransport::StreamableHttp {
                credential,
                headers,
                ..
            } => {
                if let Some(credential) = credential {
                    collect_parsed_credential_ref(&credential.value, vars);
                }
                collect_mcp_values(headers, vars);
            }
        }
    }
}

fn collect_mcp_values(values: &BTreeMap<String, Sourced<McpValue>>, vars: &mut BTreeSet<String>) {
    for value in values.values() {
        match &value.value {
            McpValue::Credential(reference) => collect_parsed_credential_ref(reference, vars),
            McpValue::Literal(_) => {}
        }
    }
}

fn collect_parsed_credential_ref(reference: &str, vars: &mut BTreeSet<String>) {
    if let Ok(parsed) = CredentialRef::parse(reference) {
        collect_credential_ref(&parsed, vars);
    }
}

fn collect_credential_ref(reference: &CredentialRef, vars: &mut BTreeSet<String>) {
    match reference {
        CredentialRef::Env { variable } => {
            vars.insert(variable.clone());
        }
        CredentialRef::Keychain { .. }
        | CredentialRef::AuthFile { .. }
        | CredentialRef::SessionJson { .. }
        | CredentialRef::File { .. } => {}
    }
}

/// The credential source an adapter leases from.
///
/// With a pool this reads whichever member is active at the moment of the
/// attempt, which is what makes a rotation take effect without rebuilding the
/// adapter. The already-resolved secret seeds the active member's source so it
/// is not read from the credential service twice at startup.
pub(super) fn credential_source(
    request: &RuntimeRequest,
    pool: Option<&SharedPool>,
    secret: Secret,
) -> Arc<dyn ProviderCredentialSource> {
    match (pool, request.credentials.clone()) {
        (Some(pool), Some(resolver)) => {
            let source = PoolCredentialSource::new(
                pool.clone(),
                Arc::new(StaticMemberSources::new(resolver)),
            );
            let active = pool.read(CredentialPool::active_position);
            source.seed(
                active,
                Arc::new(StaticProviderCredentialSource::new(secret)),
            );
            Arc::new(source) as Arc<dyn ProviderCredentialSource>
        }
        // No pool, or nothing to resolve one with: the session has a single
        // secret and it is already in hand.
        _ => Arc::new(StaticProviderCredentialSource::new(secret))
            as Arc<dyn ProviderCredentialSource>,
    }
}

/// The credential source for a browser-login adapter.
///
/// With a pool, each member is its own renewable source persisting to its own
/// reference; the already-built active source is seeded so the startup secret
/// is not read from the credential service twice. Without one, the active
/// source is the whole story — exactly the pre-pool behavior.
pub(super) fn renewable_credential_source<B: RenewableBundle>(
    request: &RuntimeRequest,
    pool: Option<&SharedPool>,
    target: &ProviderCredentialTarget,
    refresher: Arc<dyn BundleRefresher<B>>,
    active: Arc<dyn ProviderCredentialSource>,
) -> (
    Arc<dyn ProviderCredentialSource>,
    Option<Arc<PoolCredentialSource>>,
) {
    match (pool, request.credentials.clone()) {
        (Some(pool), Some(resolver)) => {
            let members = RenewableMemberSources::new(
                resolver,
                target.clone(),
                refresher,
                request.persistence_redactor.clone(),
            );
            let source = PoolCredentialSource::new(pool.clone(), Arc::new(members));
            let position = pool.read(CredentialPool::active_position);
            source.seed(position, active);
            let source = Arc::new(source);
            (source.clone(), Some(source))
        }
        _ => (active, None),
    }
}

/// The reference whose secret authorizes this session's first attempt.
///
/// With a pool this is the *remembered active* member, not the first declared
/// one: a session resumed on the second account must authenticate as the
/// second account, not lease the first account's secret from the active
/// position until an invalidation happens to correct it.
pub(in crate::factory) fn active_credential_reference(request: &RuntimeRequest) -> Option<String> {
    if let Some(pool) = credential_pool_for(request)
        && let Some(reference) =
            pool.read(|pool| pool.active().map(|member| member.reference.clone()))
    {
        return Some(reference);
    }
    request
        .config
        .provider
        .credential()
        .map(|reference| reference.value.clone())
}

/// Shared runtime state for pools and individually metered logins.
pub(in crate::factory) fn credential_pool_for(request: &RuntimeRequest) -> Option<SharedPool> {
    let provider = &request.config.provider;
    if !provider.has_pool()
        && provider.kind.value != KIND_CHATGPT_RESPONSES
        && !provider.accounts.iter().any(|(_, r)| *r > 0)
    {
        return None;
    }
    Some(request.credential_pool.clone().unwrap_or_else(|| {
        let now = request
            .clock
            .as_ref()
            .map_or_else(|| SystemClock.now(), |c| c.now())
            .as_millis();
        let mut pool = SharedPool::new(CredentialPool::configured(
            provider,
            request.active_accounts.as_ref(),
            now,
        ));
        pool.reports = request.account_reports.clone();
        pool
    }))
}

/// Child routes get independent mutable request state, but the same preference,
/// temporary-swap store and notice channel. A child profile can pin its own id.
pub(in crate::factory) fn inherit_accounts(
    parent: &RuntimeRequest,
    child: &mut RuntimeRequest,
) -> Result<(), FactoryError> {
    child.clock = parent.clock.clone();
    child.active_accounts = parent.active_accounts.clone();
    child.account_reports = parent.account_reports.clone();
    if child.config.provider.name.value == parent.config.provider.name.value
        && child.config.provider.account.is_none()
    {
        child
            .config
            .provider
            .account
            .clone_from(&parent.config.provider.account);
    }
    validate_pool_references(child)?;
    child.credential_pool = credential_pool_for(child);
    Ok(())
}

/// Wraps `provider` so a spent account can offer to move to another one.
///
/// Outermost on purpose. Rotation replays the whole attempt, so it has to sit
/// outside the response-policy and reasoning-dialect decorators — a replay
/// that skipped them would produce a differently normalized turn than the one
/// it replaced.
pub(super) fn apply_credential_pool(
    request: &RuntimeRequest,
    provider: Arc<dyn Provider>,
    pool: Option<SharedPool>,
) -> Arc<dyn Provider> {
    // A single reserved login still needs request-boundary checks.
    let pool = match pool {
        Some(pool) => pool,
        None if request.active_accounts.is_some()
            && request.config.provider.kind.value == KIND_OPENAI_COMPATIBLE
            && (request.config.provider.api_key.is_some()
                || request.config.provider.credential().is_some()) =>
        {
            let mut pool = SharedPool::new(CredentialPool::configured(
                &request.config.provider,
                None,
                0,
            ));
            pool.reports = request.account_reports.clone();
            pool
        }
        None => return provider,
    };
    pool.write(|p| p.cold_after_ms = request.config.context.cache.inactivity_limit_ms.value);
    // No surface to ask means declining, which `HeadlessRotation` does while
    // recording the exhaustion for machine output.
    let policy = request
        .rotation
        .clone()
        .unwrap_or_else(|| Arc::new(HeadlessRotation::new()) as Arc<dyn RotationPolicy>);
    Arc::new(
        PooledProvider::new(
            provider,
            pool,
            policy,
            request
                .clock
                .clone()
                .unwrap_or_else(|| Arc::new(SystemClock) as Arc<dyn Clock>),
        )
        .with_plan(request),
    ) as Arc<dyn Provider>
}

/// Parses every declared pool member's reference, resolving none of them.
///
/// Parsing is free and offline; resolving opens the credential service and can
/// prompt. Checking shape for all members while reading the value of only the
/// active one is what lets a misconfigured pool fail early without turning
/// startup into one keychain prompt per account.
pub(in crate::factory) fn validate_pool_references(
    request: &RuntimeRequest,
) -> Result<(), FactoryError> {
    if let Some(selector) = &request.config.provider.account {
        let config = &request.config;
        let pool = CredentialPool::configured(&config.provider, None, 0);
        if pool.position(selector).is_none() {
            return Err(FactoryError::Runtime(RuntimeError::config(
                pool.unknown_account(&config.user_dir),
            )));
        }
    }
    for reference in &request.config.provider.credentials {
        CredentialRef::parse(&reference.value).map_err(|source| {
            FactoryError::CredentialReference {
                provider: request.config.provider.name.value.clone(),
                source,
            }
        })?;
    }
    Ok(())
}

/// Resolves a configured credential reference into a secret.
///
/// The resolver's backend is synchronous and may wait on an unlock prompt. A
/// dedicated thread keeps that wait off the executor; a bounded async receive
/// lets startup fail actionably even if the platform call itself cannot be
/// cancelled.
pub(in crate::factory) async fn secret(
    request: &RuntimeRequest,
    reference: &str,
) -> Result<Secret, FactoryError> {
    let provider = request.config.provider.name.value.clone();
    let reference =
        CredentialRef::parse(reference).map_err(|source| FactoryError::CredentialReference {
            provider: provider.clone(),
            source,
        })?;
    let resolver = request
        .credentials
        .clone()
        .ok_or_else(|| FactoryError::MissingHostPolicy {
            what: "credential resolver",
            message: format!(
                "provider `{provider}` configures the credential `{reference}`, and nothing was \
                 supplied that can resolve it"
            ),
        })?;

    let timeout_ms = request.credential_timeout_ms.max(1);
    let (sender, receiver) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("smith-credential-lookup".into())
        .spawn(move || {
            let _ = sender.send(resolver.resolve_blocking(&reference));
        })
        .map_err(|_| FactoryError::CredentialTask)?;

    match tokio::time::timeout(Duration::from_millis(timeout_ms), receiver).await {
        Ok(Ok(result)) => result.map_err(FactoryError::Credential),
        Ok(Err(_)) => Err(FactoryError::CredentialTask),
        Err(_) => Err(FactoryError::CredentialTimeout { timeout_ms }),
    }
}
