use super::usage::{resolve_catalog_price, resolve_inventory_price};
use super::{
    App, AppBinding, CounterKind, GitChanges, HostSession, InteractiveResources, NoticeKind,
    PresentationOptions, RestoreReport, abbreviate_home, child_summary_projection,
    last_session_usage, resolve_price, restore_transcript, restore_usage_with_bindings,
    runtime_resources, update_accounts,
};

fn reasoning_notice(policy: &smith_runtime::factory::RuntimePolicy) -> String {
    let effort = policy.reasoning.effective_effort();
    if let Some(description) =
        crate::resources::mode_description(&policy.provider_kind, effort, policy.agent_delegation)
    {
        return format!("{effort} · {description}. Esc stops the turn.");
    }
    format!(
        "thinking {} · effort {effort} · {} · applies to the next turn",
        policy.reasoning.effective_state(),
        policy.reasoning.selection_source,
    )
}

pub(super) async fn seed_app(
    host: &HostSession,
    project: &std::path::Path,
    resources: &InteractiveResources,
    presentation: &PresentationOptions,
) -> App {
    let policy = host.runtime().policy();
    let snapshot = host.snapshot();
    let mut app = App::new(policy.model.as_str(), project_label(project));
    app.account_reports = host.runtime().account_reports.clone();
    let mut hosted = Vec::new();
    if let Ok(events) = host.client_timeline_events().await {
        let events = events
            .into_iter()
            .filter(|event| event.session.as_str() == host.session().id().as_str())
            .collect::<Vec<_>>();
        let is_boundary = |event: &smith_runtime::client::SmithEvent| {
            matches!(
                event.payload,
                smith_runtime::client::SmithEventKind::TurnStarted
                    | smith_runtime::client::SmithEventKind::TurnSteerCommitted { .. }
            )
        };
        let boundaries = events.iter().filter(|event| is_boundary(event)).count();
        let anchors = snapshot
            .history
            .iter()
            .enumerate()
            .filter(|(_, message)| message.role == agent_runtime_core::content::Role::User)
            .map(|(index, _)| index + 1)
            .collect::<Vec<_>>();
        // Compaction can remove an old prefix of canonical history. Align
        // retained turns from the end rather than relocating old activity.
        let mut skipped = boundaries.saturating_sub(anchors.len());
        let offset = anchors.len().saturating_sub(boundaries);
        let mut anchors = anchors.into_iter().skip(offset);
        let mut anchor = None;
        for event in events {
            match event.payload {
                smith_runtime::client::SmithEventKind::TurnStarted
                | smith_runtime::client::SmithEventKind::TurnSteerCommitted { .. } => {
                    if skipped > 0 {
                        skipped -= 1;
                    } else {
                        anchor = anchors.next();
                    }
                }
                smith_runtime::client::SmithEventKind::HostedSearch {
                    action,
                    query,
                    sources,
                } => {
                    if let Some(anchor) = anchor {
                        hosted.push(smith_tui::transcript::RestoredHostedSearch {
                            anchor,
                            action,
                            query,
                            sources,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    if hosted.is_empty() {
        restore_transcript(host, &mut app, &snapshot.history);
    } else {
        super::restore_transcript_with_activity(host, &mut app, &snapshot.history, &hosted);
    }
    seed_host_state(host, &mut app, project, resources, presentation).await;
    if let Some(notice) = crate::local_command::feedback::startup_notice(host) {
        app.transcript.push_notice(NoticeKind::Local, notice);
    }
    if policy.reasoning.has_override() {
        app.transcript
            .push_notice(NoticeKind::Reasoning, reasoning_notice(policy));
    }
    if let Some(notice) = presentation.reasoning_notice.as_ref() {
        app.transcript.push_notice(NoticeKind::Reasoning, notice);
    }
    if let Some(notice) = presentation.host_notice.as_ref() {
        app.transcript.push_notice(NoticeKind::Provider, notice);
    }
    if !presentation.start_warnings.is_empty() {
        app.transcript
            .push_notice(NoticeKind::Provider, presentation.start_warnings.join("\n"));
    }
    if !presentation.mcp_trust_notices.is_empty() {
        app.transcript
            .push_notice(NoticeKind::Mcp, presentation.mcp_trust_notices.join("\n"));
    }
    if let Some(previous) = snapshot.manifests.last().map(|entry| &entry.manifest.model)
        && (previous.provider != policy.provider_name || previous.model != policy.model)
    {
        app.transcript.push_notice(
            NoticeKind::Provider,
            format!(
                "changed · {}/{} → {}/{} · prior cache not transferable",
                previous.provider, previous.model, policy.provider_name, policy.model
            ),
        );
    }
    // An empty session names its folder in the startup guide, which any
    // transcript content replaces.
    if !app.transcript.is_empty() {
        app.transcript.push_notice(
            NoticeKind::Local,
            format!("Workspace: {}", project.display()),
        );
    }
    // The shared seed replayed status; only a new app presents its cache notice.
    app.restore_cache_events(std::iter::empty());
    app
}

pub(super) async fn rebind_app(
    host: &HostSession,
    app: &mut App,
    previous: &AppBinding,
    project: &std::path::Path,
    resources: &InteractiveResources,
    presentation: &PresentationOptions,
) {
    app.rebind_host();
    seed_host_state(host, app, project, resources, presentation).await;
    if let Some(notice) = presentation.host_notice.as_ref() {
        app.transcript.push_notice(NoticeKind::Provider, notice);
    }
    let policy = host.runtime().policy();
    if previous.provider != policy.provider_name || previous.model != policy.model.as_str() {
        app.transcript.push_notice(
            NoticeKind::Provider,
            format!(
                "changed · {}/{} → {}/{} · prior cache not transferable",
                previous.provider, previous.model, policy.provider_name, policy.model
            ),
        );
    }
    if let Some(notice) = presentation.reasoning_notice.as_ref() {
        app.transcript.push_notice(NoticeKind::Reasoning, notice);
    } else if previous.reasoning.effective_state() != policy.reasoning.effective_state()
        || previous.reasoning.effective_effort() != policy.reasoning.effective_effort()
        || previous.reasoning.selected_enabled != policy.reasoning.selected_enabled
        || previous.reasoning.selected_effort != policy.reasoning.selected_effort
    {
        app.transcript
            .push_notice(NoticeKind::Reasoning, reasoning_notice(policy));
    }
    if previous.context_window != policy.context_window {
        app.transcript.push_notice(
            NoticeKind::Context,
            format!(
                "window changed · {} → {}",
                previous
                    .context_window
                    .as_deref()
                    .unwrap_or("model default"),
                policy.context_window.as_deref().unwrap_or("model default"),
            ),
        );
    }
    if previous.profile != policy.agent_profile {
        app.transcript.push_notice(
            NoticeKind::Profile,
            format!("changed · {} → {}", previous.profile, policy.agent_profile),
        );
    }
}

fn project_label(project: &std::path::Path) -> String {
    GitChanges::discover(project)
        .and_then(|git| git.branch_label())
        .map_or_else(
            |_| abbreviate_home(&project.to_string_lossy()),
            |branch| format!("{}:{branch}", abbreviate_home(&project.to_string_lossy())),
        )
}

/// Rebuilds every host-backed projection from the same durable sources.
async fn seed_host_state(
    host: &HostSession,
    app: &mut App,
    project: &std::path::Path,
    resources: &InteractiveResources,
    presentation: &PresentationOptions,
) {
    let policy = host.runtime().policy();
    let snapshot = host.snapshot();
    let previous_usage = app.status.session_usage();
    app.status = smith_tui::status::Status::new(policy.model.as_str(), project_label(project));
    app.set_cache_miss_notices(presentation.cache_miss_notices);
    app.set_module_status(smith_client::status::module_status(host.runtime()));
    app.status
        .switch_model(Some(policy.provider_name.clone()), policy.model.as_str());
    app.status
        .set_price(resolve_price(policy, &resources.catalog));
    app.status
        .set_advisor_price(host.runtime().advisor_route().and_then(|advisor| {
            resolve_inventory_price(
                &advisor.provider_name,
                advisor.model.as_str(),
                &resources.inventory,
                &resources.catalog,
            )
        }));
    app.status
        .set_vision_price(host.runtime().vision_route().and_then(|vision| {
            resolve_inventory_price(
                &vision.provider_name,
                vision.model.as_str(),
                &resources.inventory,
                &resources.catalog,
            )
        }));
    app.status.set_agent(policy.agent_profile.clone());
    app.status.approval_mode = Some(policy.approval_mode.as_str().to_owned());
    // Labels the turn as executed by an installed CLI, and switches the model
    // picker to that CLI's models rather than the provider catalog.
    app.status.harness = policy
        .harness
        .as_ref()
        .map(|harness| harness.kind.value.clone());
    match host.goal() {
        Ok(goal) => app.status.set_goal(goal),
        Err(error) => app
            .transcript
            .push_error(format!("persistent goal state unavailable: {error}")),
    }
    app.status
        .set_reasoning_hint(policy.reasoning.has_override().then(|| {
            format!(
                "think {} · effort {}",
                policy.reasoning.effective_state(),
                policy.reasoning.effective_effort(),
            )
        }));
    app.status.advisor = Some(crate::resources::advisor_status(&resources.agents));
    let mut runtime_resources = runtime_resources(
        resources.inventory.clone(),
        resources.sessions.clone(),
        host.session().id().as_str(),
        project,
        &resources.agents,
        &policy.reasoning,
        &policy.context_windows,
        policy.context_window.as_deref(),
        resources.credential_pool.as_ref(),
        policy.harness.as_ref(),
    );
    if policy.provider_kind == smith_config::model::KIND_CHATGPT_RESPONSES {
        runtime_resources.accounts = crate::resources::account_entries(
            resources.credential_pool.as_ref(),
            policy.credential.as_deref(),
        );
        crate::chatgpt_accounts::bind(&policy.user_dir, &mut runtime_resources.accounts);
    }
    runtime_resources.capability_denials = resources.capability_denials.clone();
    app.set_resources(runtime_resources);
    resources
        .commands
        .set_skills(smith_client::skill_commands::for_session(
            host.runtime(),
            host.session(),
        ));
    app.set_command_catalog(resources.commands.catalog());
    update_accounts(app, host, resources.credential_pool.as_ref());
    let children = host
        .runtime()
        .delegation()
        .and_then(|delegation| delegation.coordinator())
        .map_or_else(Vec::new, |coordinator| {
            coordinator
                .list()
                .into_iter()
                .map(|child| {
                    let (state, detail) = child_summary_projection(&child);
                    (child.child.as_str().to_owned(), state, Some(detail))
                })
                .collect()
        });
    app.replace_children(children);
    if let Some(turn) = host.session().interrupted_on_resume() {
        let report = RestoreReport::ActivationChanged {
            turn: turn.to_string(),
        };
        if let Some(text) = smith_client::recovery_report::render_restore_plain(&report) {
            app.transcript.push_notice(report.notice_kind(), text);
        }
    }
    if let Some(interruption) = host.recovered_ephemeral_work() {
        app.present_recovered_ephemeral_work(
            interruption.children.len(),
            interruption.monitors.len(),
            interruption.tasks.len(),
        );
    }
    let snapshot_cache_read = if snapshot.usage.records().is_empty() {
        None
    } else {
        let cache_read = snapshot.usage.total().get(CounterKind::InputCached);
        (cache_read > 0).then_some(cache_read)
    };
    // Restore canonical records individually. The aggregate ledger total is
    // intentionally not suitable for seeding the TUI: synthetic cache work
    // (keepalives, handoffs, idle summaries, …) is part of that total but
    // must stay out of ordinary turn/context accounting.
    let logged_usage = host
        .paths()
        .and_then(|paths| last_session_usage(paths, host.session().id(), snapshot.usage.records()));
    app.status.restore_turn_count(snapshot.identity.turn);
    restore_usage_with_bindings(
        &mut app.status,
        snapshot.usage.records(),
        logged_usage.as_ref(),
        snapshot.manifests.iter().map(|entry| {
            let model = &entry.manifest.model;
            (model.provider.as_str(), model.model.as_str())
        }),
        |provider, model| {
            if provider == policy.provider_name && model == policy.model.as_str() {
                resolve_price(policy, &resources.catalog)
            } else {
                let catalog_provider = resources
                    .inventory
                    .models
                    .iter()
                    .find(|entry| entry.provider == provider && entry.model == model)
                    .and_then(|entry| entry.catalog_provider.as_deref());
                resolve_catalog_price(provider, model, catalog_provider, &resources.catalog)
            }
        },
    );
    // In-process rebinds still know each turn's binding. A process resume has
    // only identity-free records, so the log or manifest supplies attribution.
    app.status.retain_usage_bindings(&previous_usage);
    if let Ok(events) = host.client_timeline_events().await {
        app.status.replay_cache_events(events);
    }
    // Old snapshots only carry an aggregate positive cached-input counter.
    // Keep it as a legacy fallback after replay, and never let it override or
    // double-count any attributed canonical projection recovered above.
    if let Some(cache_read) = snapshot_cache_read
        && app
            .status
            .cache_projection
            .session_observed_read()
            .is_none()
    {
        app.status.record_cache(cache_read);
    }
}
