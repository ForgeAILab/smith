use super::*;
use crate::reasoning::ChatGptMode;
use agent_runtime::harness::SemanticSummaryPolicy;

/// Validates setup through the same factory input derivation used by
/// [`build`], without crossing the runtime-construction boundary.
pub async fn preflight(request: &RuntimeRequest) -> Result<FactoryPreflight, FactoryError> {
    authority::require_workspace(request)?;
    // Every member's reference is parsed before any provider I/O, not just the
    // one this session starts on. A pool whose second entry is malformed must
    // fail here, while the user is looking at setup — not in an hour, when the
    // first account is spent and rotation reaches for a reference that was
    // never going to work.
    provider::validate_pool_references(request)?;
    let _fallbacks = fallback::prepare(request).await?;
    let prepared = provider::prepare(request).await?;
    Ok(FactoryPreflight {
        provider_name: prepared.provider_name,
        provider_kind: prepared.provider_kind,
        endpoint: prepared.endpoint,
        credential: request
            .config
            .provider
            .credential()
            .map(|reference| reference.value.clone()),
        credentials: request
            .config
            .provider
            .credentials
            .iter()
            .map(|reference| reference.value.clone())
            .collect(),
        model: prepared.model,
        model_profile: prepared.profile.profile,
        context_policy: prepared.context_policy,
        command_implementation: prepared.command.and_then(|command| command.implementation),
    })
}

pub(super) fn prepare_prompt_stage(
    request: &RuntimeRequest,
    loop_config: &mut LoopConfig,
    chatgpt_mode: Option<ChatGptMode>,
) -> Result<PromptStage, FactoryError> {
    let agent_profile = &request.config.agent.profile;
    let project_instructions = request
        .system_prompt
        .is_none()
        .then(|| request.project_instructions.clone())
        .flatten();
    let limits = crate::capability_limits::CapabilityLimits::for_session(
        &agent_profile.capabilities,
        &request.capability_denials,
    );
    // Keep the handler registered for forced or restored questions, but only
    // advertise it when the same activation epoch can actually answer one.
    let interaction_ready = capabilities::questionnaire_eligible(request)
        && request
            .interaction
            .as_ref()
            .is_some_and(|broker| broker.readiness() == InteractionReadiness::Ready)
        && limits.admits(&agent_runtime::registry::RegistryId::tool(
            agent_runtime::harness::QUESTIONNAIRE_TOOL_NAME,
        ));
    let prompt_context = DynamicPromptContext {
        project_instructions: project_instructions.clone(),
        agent_profile: Some(AgentProfilePrompt {
            name: agent_profile.name.clone(),
            posture: request.config.agent.active_posture(),
            instructions: agent_profile
                .instructions
                .as_ref()
                .map(|instructions| instructions.value.clone()),
            revision: agent_profile.revision.clone(),
        }),
        todo_planning: capabilities::todo_planning_eligible(request)
            && limits.admits(&agent_runtime::registry::RegistryId::tool(
                agent_runtime::harness::WRITE_TODOS_TOOL_NAME,
            )),
        questionnaire: interaction_ready,
        delegation: capabilities::delegation_eligible(request)
            && limits.admits(&agent_runtime::registry::RegistryId::tool(
                crate::delegation::AGENT_TOOL_NAME,
            )),
        advisor: capabilities::advisor_eligible(request),
        chatgpt_mode,
        ..DynamicPromptContext::default()
    };
    let contributor = match request.system_prompt.clone() {
        Some(prompt) => SmithPromptContributor::override_prompt(prompt),
        None => SmithPromptContributor::new(&prompt_context),
    };
    let contributor = if matches!(request.surface, HostSurface::Child) {
        contributor.for_child()
    } else {
        contributor
    };
    let skills = request.skills.resolve().map_err(FactoryError::Runtime)?;
    for selected in &request.requested_skills {
        if request.config.harness.is_some() {
            return Err(FactoryError::Runtime(RuntimeError::config(
                "direct skill activation is unavailable on installed CLI backends; use their skill MCP bridge",
            )));
        }
        let current = skills
            .selection(&selected.name)
            .map_err(FactoryError::Runtime)?;
        if current != *selected {
            return Err(FactoryError::Runtime(RuntimeError::config(format!(
                "skill `{}` changed since selection; inspect `/skills` before invoking it again",
                selected.name
            ))));
        }
        if !limits.admits(&agent_runtime::registry::RegistryId::skill(&selected.name)) {
            return Err(FactoryError::Runtime(RuntimeError::config(format!(
                "skill `{}` is denied by this profile or session",
                selected.name
            ))));
        }
    }
    let memory = request
        .memory
        .clone()
        .map(|source| {
            let source: Arc<dyn MemorySource> = source;
            MemoryContributor::new(source)
        })
        .transpose()
        .map_err(FactoryError::Runtime)?;
    let rendered = render_fragments(contributor.fragments());

    // Product instructions enter the immutable context plan as independently
    // versioned fragments. Keeping this compatibility field populated would
    // send a second, unbudgeted copy through the legacy planner path.
    loop_config.system_prompt = None;

    Ok(PromptStage {
        interaction_ready,
        project_instructions,
        contributor,
        rendered,
        skills,
        memory,
    })
}

// A fallback has its own window, but never expands the retention limits of
// the primary. Apply the same sizing rule again when the token cap wins.
fn sized_policy(full: &SemanticSummaryPolicy, budget: u64) -> SemanticSummaryPolicy {
    let mut policy = full.clone();
    policy.input_budget_tokens = budget;
    policy.retain_user_tokens = policy.retain_user_tokens.min(budget / 10);
    policy.retain_exchange_tokens = policy
        .retain_exchange_tokens
        .map(|n| n.min((budget / 10).max(20_000).min(budget / 5)));
    policy
}

// Invert the coordinator's rounded-up percentage. The request planner
// and the summary writer still have the model's full input limit.
fn automatic_policy(full: &SemanticSummaryPolicy, above: u64) -> SemanticSummaryPolicy {
    let budget = above.saturating_mul(100) / u64::from(full.trigger_percent);
    if above != 0 && budget < full.input_budget_tokens {
        sized_policy(full, budget)
    } else {
        full.clone()
    }
}

fn prepare_summary_stage(
    request: &RuntimeRequest,
    route: provider::CompactionRoute,
    configured: Option<provider::CompactionRoute>,
    clock: Arc<dyn Clock>,
    alternatives: &[Arc<fallback::Alternative>],
    history: Arc<crate::session_history::LiveSessionHistory>,
) -> Result<Option<SummaryStage>, FactoryError> {
    let Some(config) = request.semantic_summary.clone() else {
        return Ok(None);
    };
    // The coordinator measures context pressure against a budget it cannot
    // discover for itself. Smith already refuses to guess a model's limits, so
    // the resolved input ceiling is the only honest source for it.
    let mut config = config;
    let limits = route.limits;
    if config.policy.input_budget_tokens == 0 {
        config.policy.input_budget_tokens = u64::from(limits.max_input_tokens);
    }
    let budget = config.policy.input_budget_tokens;
    config.policy.retain_user_tokens = config.policy.retain_user_tokens.min(budget / 10);
    config
        .policy
        .retain_exchange_tokens
        .get_or_insert_with(|| (budget / 10).max(20_000).min(budget / 5));
    if config.policy.max_usage_tokens == 0 {
        config.policy.max_usage_tokens =
            config.policy.input_budget_tokens + u64::from(config.max_output_tokens);
    }
    config.validate().map_err(FactoryError::Runtime)?;
    let store = request.artifact_store.clone().ok_or_else(|| {
        FactoryError::Runtime(RuntimeError::config(
            "semantic summaries require a protected artifact store for originals",
        ))
    })?;
    let selection = Arc::new(handoff::Selection::new(alternatives));
    let writer = |route: provider::CompactionRoute,
                  session: bool|
     -> Result<Arc<dyn SummaryModel>, RuntimeError> {
        let limits = route.limits;
        let output = config.max_output_tokens.min(limits.max_output_tokens);
        let mut model = SmithProviderSummaryModel::new(
            route.provider,
            route.provider_name,
            route.model,
            clock.clone(),
            output,
            config.timeout_ms,
        )?;
        model.input_tokens = limits
            .max_input_tokens
            .min(limits.context_tokens.saturating_sub(output));
        if session {
            model.selection = Some(selection.clone());
            model.chatgpt = request.config.provider.kind.value == KIND_CHATGPT_RESPONSES;
            model.alternatives = Auxiliary::new(request, &request.config.provider, alternatives);
        } else if let (Some(state), Some(binding)) =
            (&request.active_accounts, &request.compaction_profile)
        {
            model.login = Some((state.clone(), binding.config.provider.clone()));
        }
        Ok(Arc::new(
            model.with_instructions(config.instructions.clone()),
        ))
    };
    let summary_provider = summary_route_provider(
        &config,
        configured
            .as_ref()
            .map_or(&route.provider_name, |r| &r.provider_name),
    );
    let configured = match configured {
        Some(custom) => Some(writer(custom, false).map_err(FactoryError::Runtime)?),
        None => config.model.clone(),
    };
    let summary_model: Arc<dyn SummaryModel> = match (configured, writer(route, true)) {
        (Some(configured), Ok(session)) if configured.id() != session.id() => {
            Arc::new(SummaryModelWithFallback {
                configured,
                session,
            })
        }
        (Some(configured), Err(_)) => configured,
        (_, session) => session.map_err(FactoryError::Runtime)?,
    };
    let above = request.config.context.compact_above.value;
    let cap = |model: &str| {
        if model.starts_with(smith_config::cli_agents::CLI_MODEL_PREFIX) {
            0
        } else {
            above
        }
    };
    let automatic = automatic_policy(&config.policy, cap(&request.config.model.value));
    let policy = SemanticSummaryRuntimePolicy {
        purpose: agent_runtime::harness::SEMANTIC_SUMMARY_PURPOSE.into(),
        provider: summary_provider,
        model: summary_model.id().to_owned(),
        revision: automatic.revision.clone(),
        retain_user_tokens: automatic.retain_user_tokens,
        trigger_percent: automatic.trigger_percent,
        input_budget_tokens: automatic.input_budget_tokens,
        retain_exchange_tokens: automatic.retain_exchange_tokens,
        max_usage_tokens: automatic.max_usage_tokens,
        retention: automatic.retention,
    };
    let files = Arc::new(crate::summary::files::WorkingSet::new(
        request,
        history,
        config.policy.clone(),
    ));
    // A child must not use the parent's workspace or confer read evidence on it.
    let coordinator = |working, policy: SemanticSummaryPolicy| {
        let model = Arc::new(crate::summary::FilteredSummary(
            summary_model.clone(),
            request.secrets(),
            working,
            policy.input_budget_tokens,
        ));
        SemanticSummaryCoordinator::new(store.clone(), model, policy)
            .map(Arc::new)
            .map_err(FactoryError::Runtime)
    };
    let child = crate::delegation::ChildSummaries {
        automatic: coordinator(None, automatic_policy(&config.policy, above))?,
        cli: coordinator(None, config.policy.clone())?,
    };
    let window_for = |full: &SemanticSummaryPolicy, automatic| -> Result<_, FactoryError> {
        let mut manual = full.clone();
        manual.retain_exchange_tokens = Some(0);
        Ok(handoff::Window {
            planned: Default::default(),
            full: coordinator(Some(files.clone()), full.clone())?,
            automatic: coordinator(Some(files.clone()), automatic)?,
            manual: coordinator(Some(files.clone()), manual)?,
        })
    };
    let mut windows = vec![window_for(&config.policy, automatic)?];
    for route in alternatives {
        let window = u64::from(
            ContextBudget::from_limits(
                &route.policy.model_profile.limits,
                &route.policy.context_policy,
            )
            .input_budget,
        );
        let mut full = sized_policy(&config.policy, window);
        full.trigger_percent = 100;
        let automatic = automatic_policy(&full, cap(route.policy.model.as_str()));
        windows.push(window_for(&full, automatic)?);
    }
    let hook = Arc::new(handoff::Handoff {
        selection,
        windows,
        instructions: config.instructions.clone(),
        accounts: Auxiliary::new(request, &request.config.provider, alternatives),
        above: request.config.context.fallback_compact_above.value,
        explicit: request.config.model.source.layer >= smith_config::resolve::Layer::CommandLine,
        attempted: Default::default(),
    });
    Ok(Some(SummaryStage {
        coordinator: hook.windows[0].full.clone(),
        child,
        policy,
        files,
        hook,
    }))
}

/// Builds the runtime one resolved Smith run needs.
///
/// Async because credential resolution is: the platform credential service is
/// synchronous and may block on an unlock prompt, so it runs on a blocking
/// thread rather than on the executor a provider stream will share.
pub async fn build(harness: ResolvedHarness) -> Result<SmithRuntime, FactoryError> {
    let resolved = resolve::accept(harness);
    let mut harness_identity = resolved.identity;
    let mut harness_modules = resolved.modules;
    let mut harness_report = resolved.report;
    let mut request = resolved.request;

    // Host policy first. It costs nothing to check and everything to get wrong,
    // and failing here means a misconfigured run never reaches a keychain.
    let authority = authority::prepare(&request)?;
    provider::validate_pool_references(&request)?;
    request.credential_pool = provider::credential_pool_for(&request);
    if let Some(pool) = &request.credential_pool {
        request.account_reports = pool.reports.clone();
    }
    let redactor = request
        .persistence_redactor
        .get_or_insert_with(DefaultRedactor::default);
    let secrets = redactor.configure(&request.config);
    if let Some(resolver) = &mut request.credentials {
        resolver.set_sink(Arc::new(redactor.clone()));
    }
    let workspace = authority.workspace;
    let approval = authority.approval;
    request.workspace = Some(workspace.clone());
    let fallback::PreparedFallbacks {
        alternatives,
        routes: fallback_routes,
        policies: fallback_policies,
        observers: fallback_observers,
    } = fallback::prepare_for_run(&mut request).await?;
    let PreparedFactoryInputs {
        provider_name,
        provider_kind,
        adapter,
        endpoint,
        secret,
        model,
        profile,
        context_window,
        reasoning,
        output_budget,
        context_policy,
        compaction_policy,
        mut loop_config,
        command,
    } = provider::prepare(&request).await?;
    harness_identity = harness_identity.with_output_budget(&output_budget);
    harness_report.finalize_output_budget(&harness_identity, &output_budget);
    let agent_posture = request.config.agent.active_posture();
    let agent_profile = request.config.agent.profile.clone();
    let agent_profile_name = agent_profile.name.clone();
    let chatgpt_mode = loop_config
        .reasoning
        .as_ref()
        .and_then(|reasoning| reasoning.effort.as_deref())
        .and_then(|effort| ChatGptMode::for_effort(&provider_kind, effort));
    let prompt = prepare_prompt_stage(&request, &mut loop_config, chatgpt_mode)?;
    let config = &request.config;
    let cache_endpoint_identity = provider::cache_endpoint_identity(
        &provider_name,
        &provider_kind,
        endpoint.as_deref(),
        provider::active_credential_reference(&request).as_deref(),
    );

    // The only boundary the secret crosses.
    let provider_stage = provider::construct_runtime(
        &request,
        adapter,
        endpoint.clone(),
        secret,
        &profile.profile,
        &reasoning,
        command
            .as_ref()
            .map(|command| Arc::clone(&command.provider)),
    )?;
    let provider = provider_stage.provider;
    let session_history = Arc::new(crate::session_history::LiveSessionHistory::default());

    let clock: Arc<dyn Clock> = request
        .clock
        .clone()
        .unwrap_or_else(|| Arc::new(SystemClock));
    let vision_accounting = Arc::new(crate::vision::VisionAccounting::default());
    let vision = Box::pin(provider::prepare_vision_route(
        &request,
        vision_accounting.clone(),
        &alternatives,
    ))
    .await?;
    let child_profile_routes = Box::pin(provider::prepare_child_profile_routes(
        &request,
        prompt.project_instructions.as_ref(),
        session_history.clone(),
        vision_accounting.clone(),
    ))
    .await?;
    let advisor_route = Box::pin(provider::prepare_advisor_route(&request, &alternatives)).await?;
    // Built from the exact same routes `SmithChildFactory.profile_routes`
    // resolves below, so the model-facing `agent` tool can never advertise or
    // accept a profile name the factory would fail to route.
    let agent_tool_profiles: Vec<AgentToolProfile> = child_profile_routes
        .values()
        .map(|route| AgentToolProfile {
            name: route.agent_profile_name.clone(),
            revision: route.agent_profile_revision.clone(),
            provider: route.provider_name.clone(),
            model: route.model.clone(),
        })
        .collect();
    let configured = provider::prepare_compaction_route(&request).await?;
    let summary_route = provider::CompactionRoute {
        provider: provider.clone(),
        provider_name: provider_name.clone(),
        model: model.clone(),
        limits: profile.profile.limits,
    };
    let semantic_summary = prepare_summary_stage(
        &request,
        summary_route,
        configured,
        clock.clone(),
        &alternatives,
        session_history.clone(),
    )?;
    let web = web::prepare(
        &request,
        provider
            .capabilities(&model)
            .map(|caps| caps.hosted_web_search)
            .unwrap_or(false),
    )
    .await;
    let scrubbed_env_vars = provider::request_credential_env_vars(&request);
    if let Some(background) = &request.background_services {
        background
            .registry()
            .set_scrubbed_env_vars(Arc::clone(&scrubbed_env_vars));
    }
    let context_budget = ContextBudget::from_limits(&profile.profile.limits, &context_policy);
    let module_model = Arc::new(crate::module_model::ModuleModelService::new(
        crate::cli_agent::turn_execution(
            &request.config,
            request.smith_executable.as_deref(),
            secrets.clone(),
        ),
        provider.clone(),
        model.clone(),
        context_budget.input_budget,
    ));
    let module_plan = modules::prepare(
        &request,
        &web,
        provider_stage.image_binding.clone(),
        vision.as_ref().map(|vision| vision.binding.clone()),
        context_budget.input_budget,
        semantic_summary.is_some(),
        session_history.clone(),
        Some(module_model.clone()),
    )?;
    crate::harness::record_mounted_modules(
        &mut harness_identity,
        &mut harness_modules,
        &mut harness_report,
        modules::specs(&module_plan)?,
    )?;
    let audio_input = capabilities::audio_input(&profile.profile, &fallback_policies);
    let capabilities = capabilities::prepare(
        &request,
        audio_input.clone(),
        agent_tool_profiles,
        advisor_route,
        modules::tools(&module_plan),
    )?;
    if let Some(slot) = &capabilities.delegation_slot {
        session_history.set_delegation(slot);
    }
    let durability = persistence::prepare(&request).await?;

    let policy = assemble_policy(RuntimePolicy {
        fallback_models: fallback_policies,
        first_response_timeout_ms: config
            .fallback
            .first_response_timeout_ms
            .as_ref()
            .map(|timeout| timeout.value),
        modules: config.modules.clone(),
        user_dir: config.user_dir.clone(),
        harness: request.config.harness.clone(),
        agent_profile: agent_profile_name.clone(),
        agent_profile_revision: agent_profile.revision.clone(),
        agent_profile_uses: agent_profile.uses.value.clone(),
        agent_profile_source: agent_profile.posture.source.to_string(),
        agent_delegation: agent_profile.delegation.value,
        agent_delegation_source: agent_profile.delegation.source.to_string(),
        agent_profile_legacy: agent_profile.legacy,
        agent_posture,
        provider_name: provider_name.clone(),
        provider_kind: provider_kind.clone(),
        endpoint: endpoint.clone(),
        cache_endpoint_identity: cache_endpoint_identity.clone(),
        credential: config
            .provider
            .credential()
            .map(|reference| reference.value.clone()),
        approval_mode: config.approval.mode.value,
        model: model.clone(),
        model_profile: profile.profile.clone(),
        context_window: context_window
            .active
            .as_ref()
            .map(|window| window.name.clone()),
        context_windows: context_window.available.clone(),
        reasoning: reasoning.clone(),
        context_policy: context_policy.clone(),
        compaction_policy: compaction_policy.clone(),
        system_prompt: prompt.rendered.clone(),
        project_instructions: prompt
            .project_instructions
            .as_ref()
            .map(ProjectInstructionsSnapshot::identity),
        max_attempts: loop_config.retry.max_attempts,
        max_tool_steps: loop_config.max_tool_steps,
        turn_time_limit_ms: loop_config.turn_time_limit_ms,
        output_limit: loop_config.output_limit,
        tool_output_context: ToolOutputContextPolicy::from_config(config),
        artifact_offloading: request.artifact_store.is_some(),
        max_output_tokens: loop_config.max_output_tokens,
        tools: capabilities
            .tools
            .iter()
            .map(|tool| tool.spec().name)
            .collect(),
        plugins: config.plugins.clone(),
        skills: prompt
            .skills
            .abilities()
            .iter()
            .map(|ability| ability.name().to_owned())
            .collect(),
        memory_revision: request.memory.as_ref().map(|source| source.revision()),
        semantic_summary: semantic_summary
            .as_ref()
            .map(|summary| summary.policy.clone()),
        event_buffer: request.event_buffer,
        shutdown_timeout_ms: request.shutdown_timeout_ms,
        mid_turn_durability: durability.status,
    });

    let tool_authority = Arc::new(SmithToolAuthority::new(workspace.root()));
    let tool_coverage = tool_authority.coverage().clone();
    let scope_inputs = ScopeInputs::new().with_identity(
        ScopeIdentity::new()
            .with_workspace(workspace.root())
            // Terminal/headless/embedded are projections over one Smith
            // agent policy and must derive the same canonical view. Only a
            // delegated child has a distinct execution identity.
            .with_agent(if matches!(request.surface, HostSurface::Child) {
                "smith-child"
            } else {
                agent_profile_name.as_str()
            }),
    );
    let capability_limits = crate::capability_limits::CapabilityLimits::for_session(
        &request.config.agent.profile.capabilities,
        &request.capability_denials,
    );
    let scope_inputs = capability_limits
        .apply(scope_inputs)
        .map_err(FactoryError::Runtime)?;
    let capability_budget = context_budget.capability_budget;
    // Skills are the asymmetric half of the capability budget. A tool schema
    // is a few hundred tokens; a reference skill is instruction prose and can
    // be thousands, and activation is monotonic — one bound speculatively on
    // the first turn still holds its tokens on the last. Left uncapped, two
    // or three of them fill the budget and the next tool the task needs
    // overflows it, which fails the turn outright. A tenth keeps discovery
    // possible while leaving the schemas the room they need; a reference too
    // large to fit is a reference that needs splitting, not a larger share.
    let activation_budget = ActivationBudget::new(capability_budget, 8)
        .with_instruction_budget(context_policy::skill_instruction_budget(capability_budget));
    // A harness profile runs its turns on an installed CLI. The provider below
    // is still resolved and still supplies model identity and the limits the
    // runtime enforces before any work runs; it is simply never called to
    // produce a turn.
    let execution = crate::cli_agent::turn_execution(
        &request.config,
        request.smith_executable.as_deref(),
        secrets.clone(),
    );
    if let crate::cli_agent::TurnExecution::MissingProgram {
        model,
        kind,
        program,
    } = &execution
    {
        // Refused here rather than composed and left to fail per turn: with
        // no backend to run them, every turn would go to the provider
        // carrying a `cli/...` model id it has never heard of, and the run
        // would report that rejection instead of the missing program.
        return Err(FactoryError::AgentNotInstalled {
            model: model.clone(),
            kind: kind.clone(),
            program: program.clone(),
        });
    }

    let backoff = Arc::new(crate::provider_backoff::ProviderBackoff::new(
        provider.clone(),
    ));
    let mut builder = RuntimeBuilder::new(model.clone())
        .request_sizer(Arc::new(
            crate::image_sizing::SmithRequestSizer::for_provider_and_model(
                &provider_kind,
                model.as_str(),
            ),
        ))
        .provider(backoff.clone())
        .observer(backoff)
        .observer(request.web_search_session.clone())
        .provider_name(provider_name.clone())
        .model_fallbacks(
            fallback_routes.clone(),
            config
                .fallback
                .first_response_timeout_ms
                .as_ref()
                .map(|timeout| timeout.value),
        )
        // The profile rather than the catalog: the run must plan against
        // exactly the limits validated above, and passing a catalog as well
        // would be dead weight because an explicit profile always outranks it.
        .model_profile(profile.profile.clone())
        .loop_config(loop_config.clone())
        .hosted_tools(web.hosted.clone());
    if config.fallback.models.is_empty() {
        builder = builder.model_interceptor(Arc::new(ReasoningInterceptor::new(&reasoning)));
    }
    builder = builder
        .context_policy(context_policy.clone())
        .compactor(StructuralCompactor::new(compaction_policy))
        // Declared explicitly so the shared planner records Smith's answer
        // rather than its own "unspecified" placeholder in plan fingerprints.
        // The capability must carry `provider_name` (matching `provider_name`
        // above, not `provider_kind`) so Runtime's reconciliation keeps the
        // adapter's normalized cache contract instead of failing closed to
        // unsupported. When no endpoint partition exists (e.g. `fake` or
        // `command-jsonl`), stay fail-closed at `none`.
        .cache_capability(
            cache_endpoint_identity
                .as_ref()
                .and_then(|_| provider.capabilities(&model))
                .map(|capabilities| {
                    ProviderCacheCapability::from_contract(
                        RegistryRevision::new(CACHE_CAPABILITY_REVISION),
                        provider_name.clone(),
                        capabilities.cache_contract(),
                    )
                })
                .unwrap_or_else(|| {
                    ProviderCacheCapability::none(
                        RegistryRevision::new(CACHE_CAPABILITY_REVISION),
                        provider_name.clone(),
                    )
                }),
        )
        .security_check(
            tool_authority,
            SecurityCheckMode::Authoritative,
            tool_coverage,
            ActionClass::new("smith-built-in-tools"),
        )
        .approval(approval.clone())
        .workspace(workspace.clone())
        .tools(capabilities.tools.clone())
        .tool_output_processor(Arc::new(crate::secrets::FilterOutput(secrets.clone())))
        .live_ability_routing()
        .pinned_abilities(crate::capability_limits::pinned_core(
            &capabilities.abilities,
        ))
        // Ultra asks for delegation from the start, so the tool must not need a
        // search first.
        .pinned_abilities(
            (chatgpt_mode == Some(ChatGptMode::Ultra)
                && capabilities
                    .abilities
                    .names()
                    .contains(&crate::delegation::AGENT_TOOL_NAME))
            .then(|| agent_runtime::registry::RegistryId::tool(crate::delegation::AGENT_TOOL_NAME)),
        )
        .pinned_abilities(
            request
                .requested_skills
                .iter()
                .map(|skill| agent_runtime::registry::RegistryId::skill(&skill.name)),
        )
        .scope_inputs(scope_inputs)
        .capability_resolver(Arc::new(CapabilityResolver::new()))
        .activation_policy(Arc::new(FailClosedPolicy))
        .activation_context(crate::abilities::activation_context(
            prompt.interaction_ready,
        ))
        .activation_budget(activation_budget)
        .context_contributor(Arc::new(
            if crate::prompt::web_research_eligible(
                &capabilities.tools,
                &web.hosted,
                &capability_limits,
            ) {
                prompt.contributor.with_web_research()
            } else {
                prompt.contributor.clone()
            },
        ))
        .clock(clock.clone())
        .event_buffer(request.event_buffer)
        .shutdown_timeout_ms(request.shutdown_timeout_ms);
    if !fallback_routes.is_empty() {
        builder = builder.observer(audio_input.clone());
    }
    for observer in &fallback_observers {
        builder = builder.observer(observer.clone());
    }
    // A harness replaces how a turn is executed, leaving every other piece of
    // the composition above in place.
    if let crate::cli_agent::TurnExecution::InstalledAgent(plan) = &execution {
        builder = builder
            // A read-only posture does not get write and command authority
            // back through the CLI's own tools.
            .external_agent(
                plan.backend_with_instructions(
                    PathBuf::from(workspace.root()),
                    !agent_posture.is_read_only(),
                    matches!(request.surface, HostSurface::Child)
                        .then_some(crate::prompt::CHILD_REPORT),
                ),
            )
            .external_excluded_tools(crate::cli_bridge::excluded_tool_names());
    }
    if let Some(identity) = cache_endpoint_identity.as_ref() {
        builder = builder.cache_endpoint_identity(identity.clone());
    }
    builder = builder.turn_commit_hook(module_model.clone());
    if let Some(advisor) = &capabilities.advisor {
        builder = builder
            .tool_view_resolver(advisor.clone())
            .turn_commit_hook(advisor.clone());
    }
    if let Some(component) = &capabilities.todo {
        builder = builder
            .context_contributor(component.clone())
            .tool_output_processor(component.clone())
            .turn_commit_hook(component.clone());
    }
    if let Some(component) = &capabilities.goal {
        builder = builder
            .context_contributor(component.clone())
            .model_interceptor(component.clone())
            .tool_output_processor(component.clone())
            .turn_commit_hook(component.clone());
    }
    if let Some(contributor) = prompt.memory.clone() {
        builder = builder.context_contributor(Arc::new(contributor));
    }
    if let Some(index) = crate::capability_limits::activatable_tools(
        &capabilities.tools,
        &capabilities.abilities,
        &capability_limits,
        prompt.interaction_ready,
    ) {
        builder = builder.context_contributor(Arc::new(index));
    }
    if let Some(summary) = &semantic_summary {
        builder = builder
            .history_projector(summary.coordinator.clone())
            .turn_commit_hook(summary.hook.clone())
            .observer(summary.hook.clone())
            .observer(summary.files.clone());
    }
    for descriptor in capabilities.abilities.descriptors() {
        builder = builder.tool_ability_descriptor(descriptor);
    }
    for skill in prompt.skills.abilities().iter().cloned() {
        builder = builder.ability(skill);
    }
    if let Some(interaction) = request.interaction.clone() {
        builder = builder.interaction_broker(interaction);
    }
    if capabilities.delegation_slot.is_some() {
        let authority = Arc::new(DelegationAuthority::new());
        let coverage = authority.coverage().clone();
        builder = builder.security_check(
            authority,
            SecurityCheckMode::Authoritative,
            coverage,
            ActionClass::new("smith-delegation"),
        );
    }
    if let Some(store) = request.session_store.clone() {
        let store = capabilities.advisor.as_ref().map_or_else(
            || store.clone(),
            |advisor| advisor.accounting_store(store.clone()),
        );
        builder =
            builder.session_store(module_model.accounting_store(vision_accounting.store(store)));
    }
    if let Some(store) = durability.root_store.clone() {
        builder = builder.checkpoint_store(store);
    }
    if let Some(store) = request.secret_store.clone() {
        builder = builder.secret_store(store);
    }
    if let Some(store) = request.artifact_store.clone() {
        let offloader = ToolOutputContextPolicy::from_config(config)
            .offloader(store)
            .map_err(FactoryError::Runtime)?;
        builder = builder.tool_output_processor(Arc::new(offloader));
    }
    for observer in request.observers.iter().cloned() {
        let observer: Arc<dyn EventObserver> = match &semantic_summary {
            Some(summary) => Arc::new(crate::summary::diagnostic::Observed(
                summary.files.diagnostic.clone(),
                observer,
            )),
            None => observer,
        };
        builder = builder.observer(observer);
    }

    let child_module_context = modules::context(
        &request,
        web.settings,
        provider_stage.image_binding,
        vision.as_ref().map(|vision| vision.binding.clone()),
        context_budget.input_budget,
        semantic_summary.is_some(),
        session_history.clone(),
    )?;
    let mut builder = modules::apply(builder, &module_plan, &capability_limits);
    let mut composition = request.modules.clone();
    if let Some(plugins) = request.plugin_profiles.get(&config.agent.profile.name) {
        composition
            .compiled
            .extend(plugins.wasm_modules.compiled.clone());
    }
    if let Some(filter) = modules::sandbox_health_filter(
        &composition,
        &module_plan,
        matches!(request.surface, HostSurface::Child),
    ) {
        builder = builder.tool_view_resolver(filter);
    }
    let built = compose::runtime(builder).await?;
    let delegation = delegation::assemble(capabilities.delegation_slot.clone().map(|slot| {
        // An unnamed child inherits this loop config, not a separately resolved profile.
        if chatgpt_mode.is_some() {
            loop_config.reasoning = None;
        }
        SmithDelegation {
            wait_timers: capabilities.delegation_wait_timers.clone(),
            factory: Arc::new(SmithChildFactory {
                switches: Default::default(),
                default_route: SmithChildRoute {
                    hosted_tools: web.hosted,
                    web_diagnostic: web.diagnostic,
                    read_only_network_modules: config.agent.read_only_network_modules.value.clone(),
                    web_search_session: request.web_search_session.clone(),
                    provider,
                    provider_name,
                    provider_kind,
                    cache_endpoint_identity,
                    model,
                    model_profile: profile.profile.clone(),
                    context_policy,
                    tool_output_context: ToolOutputContextPolicy::from_config(config),
                    loop_config,
                    prompt_contributor: prompt.contributor.for_child(),
                    agent_profile_name: agent_profile.name.clone(),
                    agent_profile_revision: agent_profile.revision.clone(),
                    agent_profile_posture: agent_profile.posture.value,
                    read_only: agent_profile.posture.value.is_read_only(),
                    capabilities: Default::default(),
                    // An inheriting child is the parent's run narrowed, so it
                    // runs turns wherever the parent's do.
                    execution,
                    plugins: request
                        .plugin_profiles
                        .get(&config.agent.profile.name)
                        .cloned(),
                    modules: request.modules.clone(),
                    module_context: child_module_context,
                    audio_input,
                    model_fallbacks: fallback_routes,
                    first_response_timeout_ms: config
                        .fallback
                        .first_response_timeout_ms
                        .as_ref()
                        .map(|timeout| timeout.value),
                    fallback_observers,
                },
                secrets,
                profile_routes: child_profile_routes,
                capability_limits: capability_limits.clone(),
                return_questions: request.surface == HostSurface::Terminal,
                approval,
                workspace,
                clock,
                artifact_store: request.artifact_store.clone(),
                artifact_catalog: request.artifact_catalog.clone(),
                session_store: request
                    .session_store
                    .clone()
                    .map(|store| vision_accounting.store(store)),
                checkpoint_store: durability.child_store,
                skills: prompt.skills.abilities().to_vec(),
                memory: prompt.memory,
                semantic_summary: semantic_summary
                    .as_ref()
                    .map(|summary| summary.child.clone()),
                scrubbed_env_vars,
            }),
            slot,
        }
    }));
    if let Some(usage) = &provider_stage.chatgpt_usage {
        usage.refresh();
    }
    Ok(SmithRuntime {
        account_reports: request.account_reports,
        chatgpt_usage: provider_stage.chatgpt_usage,
        handoff: semantic_summary.as_ref().map(|s| s.hook.clone()),
        summary_files: semantic_summary.map(|s| s.files),
        summary_instructions: request
            .semantic_summary
            .as_ref()
            .map(|summary| summary.instructions.clone()),
        runtime: built.runtime,
        policy: Arc::new(policy.policy),
        profile: Arc::new(profile),
        abilities: Arc::new(capabilities.abilities),
        skill_index: Arc::from(prompt.skills.index().to_vec().into_boxed_slice()),
        skill_catalog: prompt.skills,
        checkpoint_store: durability.root_store,
        artifact_store: request.artifact_store,
        surface: request.surface,
        delegation: delegation.delegation,
        advisor_slot: capabilities.advisor_slot,
        advisor: capabilities.advisor,
        vision_accounting,
        vision,
        module_model,
        goal_component: capabilities.goal,
        background_services: request.background_services,
        harness_identity,
        harness_modules,
        harness_report,
        mounted_modules: Arc::from(module_plan.mounted),
        module_report: Arc::from(module_plan.report),
        session_history,
    })
}

#[test]
fn fallback_caps_the_whole_window_and_sizes_retention_from_it() {
    let mut full = SmithSemanticSummaryConfig::standard().policy;
    full.trigger_percent = 100;
    full.input_budget_tokens = 500_000;
    full.retain_exchange_tokens = Some(50_000);
    let capped = automatic_policy(&full, 200_000);
    assert_eq!(capped.input_budget_tokens, 200_000);
    assert_eq!(capped.trigger_percent, 100);
    assert_eq!(capped.retain_user_tokens, 20_000);
    assert_eq!(capped.retain_exchange_tokens, Some(20_000));
    assert_eq!(
        capped.input_budget_tokens * u64::from(capped.max_summary_percent) / 100,
        30_000
    );
    assert_eq!(automatic_policy(&full, 0).input_budget_tokens, 500_000);
    let smaller = sized_policy(&full, 122_880);
    assert_eq!(
        automatic_policy(&smaller, 200_000).input_budget_tokens,
        122_880
    );
}
