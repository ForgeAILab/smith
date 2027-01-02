use super::*;

// resources behavior tests.

#[test]
fn profile_picker_detail_contains_only_placement_model_and_provenance() {
    let home = tempfile::tempdir().expect("home");
    let project = tempfile::tempdir().expect("project");
    std::fs::create_dir_all(project.path().join(".smith")).expect("config directory");
    std::fs::write(
        project.path().join(".smith/config.toml"),
        LOCAL_COMMAND_CONFIG.replace(
            "[profiles.dev]",
            "[profiles.dev]\ndescription = \"coding workflow\"\nposture = \"build\"\nuse = [\"main\", \"child\"]",
        ),
    )
    .expect("config");
    let resolution = resolve(
        &ResolveRequest::new(project.path())
            .with_known_modules(crate::modules::known_modules())
            .with_home_dir(home.path()),
    )
    .expect("resolution");
    let inventory = smith_config::inventory::local_inventory(&resolution, AVAILABLE_ADAPTER_KINDS)
        .expect("local inventory");
    let resources = runtime_resources(
        inventory,
        Vec::new(),
        "session",
        project.path(),
        &resolution.config.agent,
        &smith_runtime::reasoning::ReasoningRuntimePolicy::default(),
        &[],
        None,
        None,
        None,
    );
    let profile = resources
        .profiles
        .iter()
        .find(|entry| entry.id == "dev")
        .unwrap();
    assert_eq!(profile.description, "build · coding workflow");
    assert!(
        profile
            .detail
            .starts_with("use main+child · local/example-model · rev ")
    );
    assert!(profile.detail.contains(" · source "));
    assert!(!profile.detail.contains("coding workflow"));
    assert!(!profile.detail.split(" · ").any(|part| part == "build"));
}

fn session_list_fixture() -> Vec<SessionListing> {
    vec![
        SessionListing {
            id: SessionId::new("session-short"),
            path: PathBuf::from("short.json"),
            schema_version: SNAPSHOT_SCHEMA_VERSION,
            updated: Some(Timestamp(1_790_935_135_329)),
            turn_count: Some(2),
            provider: Some("local".to_owned()),
            model: Some("example-model".to_owned()),
            user_preview: Some("explain main.rs".to_owned()),
        },
        SessionListing {
            id: SessionId::new("session-longer-identity"),
            path: PathBuf::from("newer.json"),
            schema_version: SNAPSHOT_SCHEMA_VERSION + 1,
            updated: None,
            turn_count: None,
            provider: None,
            model: None,
            user_preview: None,
        },
    ]
}

#[test]
fn resume_picker_leads_with_prompt_and_keeps_identity_in_selected_detail() {
    let entries = crate::resources::session_resource_entries_with_updated(
        session_list_fixture(),
        Some("session-short"),
        |_| "2 min ago".to_owned(),
    );
    assert_eq!(entries[0].id, "session-short");
    assert_eq!(entries[0].label, "explain main.rs");
    assert_eq!(
        entries[0].description,
        "2 min ago · 2 turns · local/example-model"
    );
    assert_eq!(entries[0].detail, "session-short");
    assert!(!entries[0].description.contains("session-short"));
    assert!(entries[0].active);
    assert_eq!(entries[1].label, "unknown prompt");
    assert_eq!(
        entries[1].description,
        "unknown · unknown turns · unknown/unknown"
    );
    assert_eq!(entries[1].detail, "session-longer-identity");
    assert_eq!(
        entries[1].disabled_reason,
        Some(format!(
            "snapshot schema {} is unsupported by this build (expects {})",
            SNAPSHOT_SCHEMA_VERSION + 1,
            SNAPSHOT_SCHEMA_VERSION
        ))
    );
}

#[test]
fn resume_picker_bounds_unicode_prompts_and_inflects_turns() {
    let mut sessions = session_list_fixture();
    sessions.truncate(1);
    sessions[0].user_preview = Some("é".repeat(65));
    sessions[0].turn_count = Some(1);
    sessions[0].model = None;
    let entries = crate::resources::session_resource_entries_with_updated(sessions, None, |_| {
        "just now".to_owned()
    });
    assert_eq!(entries[0].label, format!("{}…", "é".repeat(64)));
    assert_eq!(entries[0].description, "just now · 1 turn · local/unknown");
    assert_eq!(entries[0].detail, "session-short");
}

#[test]
fn resume_picker_keeps_legacy_sessions_selectable_with_unknown_metadata() {
    let mut sessions = session_list_fixture();
    let mut legacy = sessions.remove(1);
    legacy.schema_version = 1;
    let entries =
        crate::resources::session_resource_entries_with_updated(vec![legacy], None, |_| {
            panic!("legacy listing has no timestamp")
        });
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].label, "unknown prompt");
    assert_eq!(
        entries[0].description,
        "unknown · unknown turns · unknown/unknown"
    );
    assert_eq!(entries[0].detail, "session-longer-identity");
    assert_eq!(entries[0].disabled_reason, None);
}

fn session_visibility_fixture() -> Vec<SessionListing> {
    let mut sessions = session_list_fixture();
    let empty = SessionListing {
        id: SessionId::new("session-empty"),
        turn_count: Some(0),
        provider: None,
        model: None,
        user_preview: None,
        ..sessions[0].clone()
    };
    sessions.push(empty.clone());
    sessions.push(SessionListing {
        id: SessionId::new("session-failed-prompt"),
        user_preview: Some("please fix the build".to_owned()),
        ..empty.clone()
    });
    sessions.push(SessionListing {
        id: SessionId::new("session-image-only"),
        turn_count: Some(1),
        ..empty
    });
    sessions
}

#[test]
fn both_resume_entry_sources_hide_only_known_empty_sessions() {
    for current in [None, Some("session-failed-prompt")] {
        let entries =
            crate::resources::session_resource_entries(session_visibility_fixture(), current);
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            [
                "session-short",
                "session-longer-identity",
                "session-failed-prompt",
                "session-image-only",
            ]
        );
        assert_eq!(entries[2].label, "please fix the build");
        assert!(entries[2].description.contains(" · 0 turns · "));
        assert_eq!(entries[2].active, current.is_some());
        assert_eq!(entries[3].label, "unknown prompt");
        assert!(entries[3].description.contains(" · 1 turn · "));
    }
}

#[tokio::test]
async fn saved_child_sessions_are_hidden_from_both_resume_pickers_and_listing_forms() {
    use agent_runtime::delegation::{CHILD_CATALOG_NAMESPACE, DurableChildCatalog};
    use agent_runtime::provider::fake::{FakeProvider, ScriptedStream};
    use agent_runtime_core::provider::{Capabilities, FinishReason, ProviderStreamEvent};
    use agent_runtime_core::store::SessionStore;
    use smith_runtime::session::FileSessionStore;

    let home = tempfile::tempdir().expect("home");
    let project = tempfile::tempdir().expect("project");
    std::fs::create_dir_all(project.path().join(".smith")).expect("config directory");
    std::fs::write(
        project.path().join(".smith/config.toml"),
        LOCAL_COMMAND_CONFIG,
    )
    .expect("config");
    let config = resolve(
        &ResolveRequest::new(project.path())
            .with_known_modules(crate::modules::known_modules())
            .with_home_dir(home.path()),
    )
    .expect("resolution")
    .config;
    let provider = Arc::new(FakeProvider::new(
        "example-model",
        Capabilities::basic_streaming(),
        ["parent answer", "child answer", "parent continuation"]
            .into_iter()
            .map(|text| {
                ScriptedStream::new(vec![
                    ProviderStreamEvent::TextDelta {
                        text: text.to_owned(),
                    },
                    ProviderStreamEvent::Finish {
                        reason: FinishReason::Stop,
                    },
                ])
            })
            .collect(),
    ));
    let runtime = RuntimeRequest {
        provider: Some(provider),
        workspace: Some(Arc::new(
            ProjectWorkspace::new(project.path()).expect("workspace"),
        )),
        approval: Some(Arc::new(agent_runtime_core::approval::AllowAll)),
        ..RuntimeRequest::new(config, HostSurface::Headless)
    };
    let host = smith_runtime::host::start(
        HostSessionRequest::new(runtime, project.path())
            .checkpoint_keys(Arc::new(TestCheckpointKeys)),
    )
    .await
    .expect("host");
    host.session()
        .run(UserInput::text("review the project"))
        .await
        .expect("parent turn");
    let parent_id = host.session().id().clone();
    let coordinator = host
        .runtime()
        .delegation()
        .and_then(|delegation| delegation.coordinator())
        .expect("coordinator");
    let child_id = match coordinator
        .spawn(ChildSpec {
            task: UserInput::text("review a delegated part"),
            model: ChildModelSelection::Inherit,
            limits: ChildLimits::turns(2),
            tools: ToolViewScope::ReadOnly,
            workspace: WorkspacePolicy::ReadOnlyView,
        })
        .await
        .expect("spawn")
    {
        smith_runtime::SpawnOutcome::Spawned { child, .. } => child,
        other => panic!("expected a child, got {other:?}"),
    };
    coordinator
        .wait_task_outcome(&child_id)
        .await
        .expect("child outcome");
    let child = coordinator.status(&child_id).expect("child status");
    assert_eq!(child.durability, smith_runtime::ChildDurability::Durable);
    let paths = host.paths().expect("persistent paths").clone();
    host.shutdown().await.expect("shutdown");
    let store = FileSessionStore::new(paths);
    let mut parent_snapshot = store
        .load(&parent_id)
        .await
        .expect("load parent")
        .expect("parent");
    let mut child_snapshot = store
        .load(&child.session)
        .await
        .expect("load child")
        .expect("child");
    assert!(
        !child_snapshot.history.is_empty(),
        "the child remains directly addressable"
    );

    // Check existing child ids, arbitrary names, and snapshots without listing
    // metadata so ownership must come from the durable parent catalog.
    for variant in 0..3 {
        if variant == 1 {
            let state = parent_snapshot
                .extension_state
                .get_mut(CHILD_CATALOG_NAMESPACE)
                .expect("durable catalog state");
            let mut catalog: DurableChildCatalog =
                serde_json::from_value(state.value.clone()).expect("durable catalog");
            let record = catalog
                .children
                .iter_mut()
                .find(|record| record.child == child_id)
                .expect("child record");
            let renamed = SessionId::new("delegated-review-without-special-prefix");
            record.child_session = renamed.clone();
            record.status.session = renamed.clone();
            state.value = serde_json::to_value(catalog).expect("catalog JSON");
            child_snapshot.id = renamed;
            store.save(&parent_snapshot).await.expect("save parent");
            store
                .save(&child_snapshot)
                .await
                .expect("save renamed child");
            std::fs::remove_file(
                store
                    .paths()
                    .snapshot(&child.session)
                    .expect("old child path"),
            )
            .expect("remove old child snapshot");
        } else if variant == 2 {
            for id in [&parent_id, &child_snapshot.id] {
                let path = store.paths().snapshot(id).expect("snapshot path");
                let mut value: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&path).expect("snapshot bytes"))
                        .expect("snapshot JSON");
                value.as_object_mut().expect("envelope").remove("listing");
                std::fs::write(path, serde_json::to_vec(&value).expect("legacy JSON"))
                    .expect("legacy snapshot");
            }
        }
        let sessions = store.list().await.expect("list project sessions");
        for current in [None, Some(parent_id.as_str())] {
            let entries = crate::resources::session_resource_entries(sessions.clone(), current);
            assert_eq!(entries.len(), 1, "variant {variant}");
            assert_eq!(entries[0].id, parent_id.as_str());
            assert_eq!(entries[0].active, current.is_some());
        }
        for terminal in [false, true] {
            let output = format_session_list(&sessions, terminal, |_| "date".to_owned());
            assert_eq!(
                output.lines().count(),
                1 + usize::from(terminal),
                "{output}"
            );
            assert_eq!(output.matches(parent_id.as_str()).count(), 1, "{output}");
            assert!(!output.contains(child_snapshot.id.as_str()), "{output}");
        }
        assert!(
            store
                .load(&child_snapshot.id)
                .await
                .expect("direct load")
                .is_some()
        );
    }
}

#[test]
fn terminal_session_table_hides_empty_sessions_but_keeps_failed_and_image_prompts() {
    let sessions = session_visibility_fixture();
    let listing = format_session_list(&sessions, true, |_| "date".to_owned());
    assert_eq!(listing.lines().count(), 5, "{listing}");
    assert!(!listing.contains("session-empty"), "{listing}");
    for id in [
        "session-short",
        "session-longer-identity",
        "session-failed-prompt",
        "session-image-only",
    ] {
        assert!(listing.contains(id), "{listing}");
    }
    assert!(listing.contains("please fix the build"), "{listing}");

    let empty = &sessions[2..3];
    assert_eq!(
        format_session_list(empty, true, |_| panic!("hidden rows have no timestamp")),
        format_session_list(&[], true, |_| unreachable!())
    );
}

#[test]
fn piped_session_table_hides_empty_sessions_and_keeps_failed_prompts() {
    let listing = format_session_list(&session_visibility_fixture(), false, |_| unreachable!());
    assert_eq!(
        listing,
        "session-short\t1790935135329ms\t2\tlocal/example-model\texplain main.rs\n\
         session-longer-identity\tunknown-version\t?\t?/?\tno user preview\n\
         session-failed-prompt\t1790935135329ms\t0\t?/?\tplease fix the build\n\
         session-image-only\t1790935135329ms\t1\t?/?\tno user preview\n"
    );
}

#[test]
fn session_list_piped_rows_preserve_the_exact_plugin_contract() {
    let sessions = session_list_fixture();
    let listing = format_session_list(&sessions, false, |_| panic!("no local time in TSV"));
    assert_eq!(
        listing,
        "session-short\t1790935135329ms\t2\tlocal/example-model\texplain main.rs\n\
             session-longer-identity\tunknown-version\t?\t?/?\tno user preview\n"
    );

    let mut sessions = sessions;
    sessions[0].user_preview = Some("é".repeat(81));
    let listing = format_session_list(&sessions[..1], false, |_| unreachable!());
    assert_eq!(
        listing,
        format!(
            "session-short\t1790935135329ms\t2\tlocal/example-model\t{}…\n",
            "é".repeat(80)
        )
    );
    assert!(format_session_list(&[], false, |_| unreachable!()).is_empty());
}

#[test]
fn session_list_terminal_rows_have_headers_aligned_columns_and_local_time() {
    let listing = format_session_list(&session_list_fixture(), true, |updated| {
        assert_eq!(updated.as_millis(), 1_790_935_135_329);
        "2026-10-02 05:58:55 -04:00".to_owned()
    });
    let lines = listing.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 3, "{listing}");
    let headers = [
        "SESSION ID",
        "LAST UPDATED",
        "TURNS",
        "MODEL",
        "LATEST PROMPT",
    ];
    let first = [
        "session-short",
        "2026-10-02 05:58:55 -04:00",
        "2",
        "local/example-model",
        "explain main.rs",
    ];
    let second = [
        "session-longer-identity",
        "unknown update",
        "?",
        "?/?",
        "no user preview",
    ];
    for index in 0..headers.len() {
        let start = lines[0].find(headers[index]).expect("column heading");
        assert!(lines[1][start..].starts_with(first[index]), "{listing}");
        assert!(lines[2][start..].starts_with(second[index]), "{listing}");
    }
    assert!(!listing.contains("1790935135329ms"), "{listing}");
    assert!(!listing.contains("unknown-version"), "{listing}");
    assert!(!listing.contains('\t'), "{listing}");
    let empty = format_session_list(&[], true, |_| unreachable!());
    assert_eq!(
        empty,
        "SESSION ID  LAST UPDATED  TURNS  MODEL  LATEST PROMPT\n"
    );
}

#[test]
fn session_list_terminal_columns_use_display_width_for_unicode_models() {
    let mut sessions = session_list_fixture();
    sessions[0].model = Some("模型".to_owned());
    let listing = format_session_list(&sessions, true, |_| "date".to_owned());
    assert!(listing.contains("MODEL       LATEST PROMPT"), "{listing}");
    assert!(listing.contains("local/模型  explain main.rs"), "{listing}");
    assert!(listing.contains("?/?         no user preview"), "{listing}");
}

#[test]
fn a_home_relative_path_is_abbreviated() {
    let home = "/Users/example";
    assert_eq!(abbreviate("/Users/example/work/api", home), "~/work/api");
    assert_eq!(abbreviate("/Users/example", home), "~");
    assert_eq!(abbreviate("/opt/other", home), "/opt/other");
}

#[test]
fn anthropic_effort_resources_keep_the_ladder_and_disable_thinking_off() {
    let home = tempfile::tempdir().expect("home");
    let project = tempfile::tempdir().expect("project");
    std::fs::create_dir_all(project.path().join(".smith")).expect("config directory");
    std::fs::write(
        project.path().join(".smith/config.toml"),
        r#"
    default_profile = "fable"

    [profiles.fable]
    provider = "dddai"
    model = "claude-fable-5-1"

    [providers.dddai]
    kind = "anthropic-messages"
    base_url = "https://api.dddai.dev/v1"
    credential = "env:DDDAI_API_KEY"

    [models."dddai/claude-fable-5-1"]
    context_tokens = 1000000
    max_input_tokens = 1000000
    max_output_tokens = 32768
    "#,
    )
    .expect("config");
    let resolution = resolve(
        &ResolveRequest::new(project.path())
            .with_known_modules(crate::modules::known_modules())
            .with_home_dir(home.path()),
    )
    .expect("resolution");
    let inventory = smith_config::inventory::local_inventory(&resolution, AVAILABLE_ADAPTER_KINDS)
        .expect("local inventory");
    let reasoning = smith_runtime::reasoning::ReasoningRuntimePolicy {
        support: agent_runtime_core::provider::ReasoningSupport::Controllable,
        switch: smith_runtime::reasoning::ReasoningSwitch::MandatoryOn,
        efforts: ["low", "medium", "high", "xhigh", "max"]
            .map(str::to_owned)
            .to_vec(),
        default_enabled: Some(true),
        default_effort: Some("high".to_owned()),
        selected_enabled: None,
        selected_effort: None,
        dialect: Some(smith_config::model::ReasoningDialect::AnthropicEffort),
        capability_source: "configured model metadata".to_owned(),
        selection_source: "provider/model default".to_owned(),
        fallback_effort: None,
        sends_default_effort: false,
    };
    let resources = runtime_resources(
        inventory.clone(),
        Vec::new(),
        "session",
        project.path(),
        &resolution.config.agent,
        &reasoning,
        &[],
        None,
        None,
        None,
    );

    assert_eq!(
        resources
            .efforts
            .iter()
            .map(|entry| entry.label.as_str())
            .collect::<Vec<_>>(),
        ["provider default", "low", "medium", "high", "xhigh", "max"]
    );
    // A binding that sends its own default names the level it sends.
    let sent_default = smith_runtime::reasoning::ReasoningRuntimePolicy {
        sends_default_effort: true,
        ..reasoning.clone()
    };
    let named = runtime_resources(
        inventory,
        Vec::new(),
        "session",
        project.path(),
        &resolution.config.agent,
        &sent_default,
        &[],
        None,
        None,
        None,
    );
    assert_eq!(named.efforts[0].label, "default (high)");
    assert!(named.efforts[0].active);
    assert!(
        resources
            .thinking
            .iter()
            .find(|entry| entry.id == "on")
            .is_some_and(|entry| entry.disabled_reason.is_none())
    );
    assert!(
        resources
            .thinking
            .iter()
            .find(|entry| entry.id == "off")
            .and_then(|entry| entry.disabled_reason.as_deref())
            .is_some_and(|reason| reason.contains("mandatory"))
    );
}

#[test]
fn model_resources_show_named_context_windows_and_the_active_choice() {
    let home = tempfile::tempdir().expect("home");
    let project = tempfile::tempdir().expect("project");
    std::fs::create_dir_all(project.path().join(".smith")).expect("config directory");
    std::fs::write(
        project.path().join(".smith/config.toml"),
        r#"
    default_profile = "dev"

    [profiles.dev]
    provider = "local"
    model = "example-model"

    [providers.local]
    kind = "fake"

    [models."local/example-model"]
    default_context_window = "128k"
    max_output_tokens = 4096

    [models."local/example-model".context_windows."128k"]
    context_tokens = 131072
    max_input_tokens = 126976

    [models."local/example-model".context_windows."256k"]
    context_tokens = 262144
    max_input_tokens = 258048

    [models."local/large-model"]
    context_tokens = 1048576
    max_input_tokens = 1000000
    max_output_tokens = 4096

    [models."local/medium-model"]
    context_tokens = 272000
    max_input_tokens = 268000
    max_output_tokens = 4096
    "#,
    )
    .expect("config");
    let resolution = resolve(
        &ResolveRequest::new(project.path())
            .with_known_modules(crate::modules::known_modules())
            .with_home_dir(home.path()),
    )
    .expect("resolution");
    let inventory = smith_config::inventory::local_inventory(&resolution, AVAILABLE_ADAPTER_KINDS)
        .expect("local inventory");
    let resources = runtime_resources(
        inventory,
        Vec::new(),
        "session",
        project.path(),
        &resolution.config.agent,
        &smith_runtime::reasoning::ReasoningRuntimePolicy::default(),
        &["128k".to_owned(), "256k".to_owned()],
        Some("128k"),
        None,
        None,
    );

    let model = resources
        .models
        .iter()
        .find(|entry| entry.id == "local/example-model")
        .expect("configured model resource");
    assert!(model.active);
    assert_eq!(model.description, "local · 131k context");
    for (id, description) in [
        ("local/large-model", "local · 1M context"),
        ("local/medium-model", "local · 272k context"),
    ] {
        let model = resources
            .models
            .iter()
            .find(|entry| entry.id == id)
            .expect("model resource");
        assert_eq!(model.description, description);
        let quantity = description
            .strip_prefix("local · ")
            .expect("provider")
            .strip_suffix(" context")
            .expect("context");
        assert!(
            model.detail.starts_with(&format!("{quantity} context · ")),
            "{}",
            model.detail
        );
        assert!(
            model.detail.contains(&format!(
                "4k output ceiling · request 4k automatic · {id} · project config"
            )),
            "{}",
            model.detail
        );
    }
    assert!(
        model
            .detail
            .contains("windows 128k/256k · active window 128k"),
        "{}",
        model.detail
    );
    assert_eq!(
        resources
            .context_windows
            .iter()
            .filter(|entry| entry.active)
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        ["128k"]
    );
}

#[test]
fn model_picker_lists_models_configured_only_with_named_windows() {
    let home = tempfile::tempdir().expect("home");
    let project = tempfile::tempdir().expect("project");
    std::fs::create_dir_all(project.path().join(".smith")).expect("config directory");
    // The active model's windows leave the input limit to the runtime, which
    // derives it from the output ceiling; the second model is not active.
    std::fs::write(
        project.path().join(".smith/config.toml"),
        r#"
    default_profile = "wide"

    [profiles.wide]
    provider = "local"
    model = "window-model"

    [providers.local]
    kind = "fake"

    [models."local/window-model"]
    default_context_window = "128k"
    max_output_tokens = 8192

    [models."local/window-model".context_windows."128k"]
    context_tokens = 128000

    [models."local/window-model".context_windows."1m"]
    context_tokens = 1000000

    [models."local/other-window-model"]
    default_context_window = "272k"
    max_output_tokens = 8192

    [models."local/other-window-model".context_windows."272k"]
    context_tokens = 272000
    max_input_tokens = 264000

    [models."local/other-window-model".context_windows."872k"]
    context_tokens = 872000
    max_input_tokens = 864000
    "#,
    )
    .expect("config");
    let resolution = resolve(
        &ResolveRequest::new(project.path())
            .with_known_modules(crate::modules::known_modules())
            .with_home_dir(home.path()),
    )
    .expect("resolution");
    let inventory = smith_config::inventory::local_inventory(&resolution, AVAILABLE_ADAPTER_KINDS)
        .expect("local inventory");
    let resources = runtime_resources(
        inventory,
        Vec::new(),
        "session",
        project.path(),
        &resolution.config.agent,
        &smith_runtime::reasoning::ReasoningRuntimePolicy::default(),
        &["128k".to_owned(), "1m".to_owned()],
        Some("128k"),
        None,
        None,
    );

    let active = resources
        .models
        .iter()
        .find(|entry| entry.id == "local/window-model")
        .expect("the active windows-only model is a /model row");
    assert!(active.active);
    assert_eq!(active.disabled_reason, None);
    assert_eq!(active.description, "local · 128k context");
    assert!(
        active
            .detail
            .starts_with("128k context · 119.8k input · 8.1k output ceiling"),
        "{}",
        active.detail
    );
    let inactive = resources
        .models
        .iter()
        .find(|entry| entry.id == "local/other-window-model")
        .expect("an inactive windows-only model is a /model row");
    assert!(!inactive.active);
    assert_eq!(inactive.disabled_reason, None);
    assert_eq!(inactive.description, "local · 272k context");
}

#[test]
fn catalog_inventory_becomes_searchable_resource_metadata_with_disabled_reasons() {
    let home = tempfile::tempdir().expect("home");
    let project = tempfile::tempdir().expect("project");
    let snapshot: smith_config::catalog::CatalogSnapshot =
        serde_json::from_str(smith_runtime::model_catalog::EMBEDDED_MODELS_DEV_SEED)
            .expect("embedded catalog");
    let openrouter = snapshot
        .providers
        .get("openrouter")
        .expect("the fixture's provider is in the embedded catalog");
    let current_model = openrouter
        .models
        .values()
        .find(|model| {
            model.disabled_reason.is_none()
                && model.tool_call
                && model.has_text_output()
                && model.limits.is_some_and(|limits| {
                    limits.context_tokens >= 131_072 && limits.max_output_tokens >= 32_768
                })
        })
        .expect("a selectable nested model with an automatic 32768 request budget");
    let current_id = current_model.id.clone();
    let current_name = current_model.name.clone();
    let incompatible_id = openrouter
        .models
        .values()
        .find(|model| !model.tool_call)
        .map(|model| model.id.clone())
        .expect("an advertised model without tool support");
    std::fs::create_dir_all(project.path().join(".smith")).expect("config directory");
    std::fs::write(
        project.path().join(".smith/config.toml"),
        format!(
            r#"
    default_profile = "router"
    [profiles.router]
    provider = "openrouter"
    model = "{current_id}"
    [providers.openrouter]
    kind = "openai-compatible"
    base_url = "https://openrouter.ai/api/v1"
    credential = "env:OPENROUTER_API_KEY"
    [context]
    output_reserve = 4096
    "#
        ),
    )
    .expect("config");
    let resolution = resolve(
        &ResolveRequest::new(project.path())
            .with_known_modules(crate::modules::known_modules())
            .with_home_dir(home.path()),
    )
    .expect("resolution");
    let inventory =
        local_inventory_with_catalog(&resolution, AVAILABLE_ADAPTER_KINDS, Some(&snapshot))
            .expect("catalog inventory");
    let selectable_count = inventory.providers[0].model_count;

    let resources = runtime_resources(
        inventory,
        Vec::new(),
        "session",
        project.path(),
        &resolution.config.agent,
        &smith_runtime::reasoning::ReasoningRuntimePolicy::default(),
        &[],
        None,
        None,
        None,
    );
    // Derived from the embedded catalog rather than pinned to a literal:
    // the seed is regenerated whenever Models.dev is refreshed, and a
    // hard-coded total turns every refresh into a spurious failure.
    let catalogued = openrouter.models.len();
    // Installed coding agents are offered alongside the catalog under
    // their own `cli/<agent>/<model>` namespace, so the list is the
    // catalog plus every agent model.
    let cli_models = if cfg!(feature = "cli-agents") {
        smith_config::cli_agents::cli_model_ids()
    } else {
        Vec::new()
    };
    assert_eq!(resources.models.len(), catalogued + cli_models.len());
    assert!(catalogued > 0, "the embedded catalog lost its models");
    for id in &cli_models {
        assert!(
            resources.models.iter().any(|entry| entry.id == *id),
            "`{id}` is selectable without any configuration"
        );
    }
    assert_eq!(
        resources
            .main_profiles
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        ["router"]
    );
    assert!(resources.profiles.iter().any(|entry| {
        entry.label == "review" && entry.id == format!("{LEGACY_AGENT_PROFILE_PREFIX}review")
    }));
    assert!(
        resources.providers[0]
            .detail
            .contains(&format!("{selectable_count} models"))
    );
    let current = resources
        .models
        .iter()
        .find(|entry| entry.id == format!("openrouter/{current_id}"))
        .expect("nested catalog model");
    assert_eq!(current.label, current_name);
    assert!(current.active);
    assert!(current.description.starts_with("openrouter · "));
    assert!(!current.description.contains("advertised"));
    assert!(!current.description.contains("output ceiling"));
    assert!(!current.description.contains("automatic"));
    assert!(current.detail.contains("tools"), "{}", current.detail);
    assert!(
        current.detail.contains(&format!(" · {} · ", current.id)),
        "{}",
        current.detail
    );
    assert!(
        current
            .detail
            .contains("models.dev/openrouter advertised · rev "),
        "{}",
        current.detail
    );
    assert_eq!(
        current.detail.matches("models.dev").count(),
        1,
        "{}",
        current.detail
    );
    assert_eq!(
        current.detail.matches("advertised").count(),
        1,
        "{}",
        current.detail
    );
    assert!(
        current.detail.contains(" old · profiles router"),
        "{}",
        current.detail
    );
    assert!(
        current.detail.contains("output ceiling"),
        "{}",
        current.detail
    );
    assert!(
        current.detail.contains("request 32.7k automatic"),
        "{}",
        current.detail
    );
    let incompatible = resources
        .models
        .iter()
        .find(|entry| entry.id == format!("openrouter/{incompatible_id}"))
        .expect("advertised incompatible model");
    assert!(
        incompatible
            .disabled_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("tool"))
    );
    assert!(resources.connections.iter().any(|entry| {
        entry.id == "chatgpt"
            && entry
                .detail
                .contains("Sign in with your ChatGPT account · experimental")
            && !entry.active
    }));
    assert!(resources.connections.iter().any(|entry| {
        entry.id == "google"
            && entry.detail.contains("AI Studio API key")
            && entry.detail.contains("native Gemini endpoint")
            && !entry.active
    }));
    assert!(resources.connections.iter().any(|entry| {
        entry.id == "openai-compatible"
            && entry.detail.contains("API key")
            && entry.detail.contains("base URL")
            && entry.detail.contains("reviewed model")
            && !entry.active
    }));
    assert!(
        !resources
            .providers
            .iter()
            .any(|entry| entry.id == "chatgpt")
    );
    assert!(
        !resources
            .models
            .iter()
            .any(|entry| entry.id.starts_with("chatgpt/"))
    );
    assert!(
        !resources
            .disconnections
            .iter()
            .any(|entry| entry.id == "chatgpt")
    );
}

#[test]
fn configured_request_budgets_are_labeled_in_resource_metadata() {
    let budget = smith_config::output_budget::OutputBudget {
        request_tokens: 8_192,
        request_origin: smith_config::output_budget::OutputBudgetOrigin::Configured,
        output_reserve: 8_192,
        reserve_origin: smith_config::output_budget::OutputBudgetOrigin::Automatic,
    };

    assert_eq!(
        render_optional_output_budget(Some(&budget)),
        "8192 [configured]"
    );
}

#[test]
fn grok_shaped_catalog_limits_are_selectable_unless_an_explicit_reserve_conflicts() {
    let snapshot: smith_config::catalog::CatalogSnapshot =
        serde_json::from_str(smith_runtime::model_catalog::EMBEDDED_MODELS_DEV_SEED)
            .expect("embedded catalog");
    let xai = snapshot
        .providers
        .get(smith_config::catalog::XAI_CATALOG_PROVIDER)
        .expect("the embedded catalog has xAI");
    let model = xai
        .models
        .values()
        .find(|model| {
            model.limits.as_ref().is_some_and(|limits| {
                limits.context_tokens == 500_000 && limits.max_output_tokens == 500_000
            })
        })
        .expect("the embedded catalog retains a Grok-shaped limit fixture");
    let pair = format!("{}/{}", smith_config::setup::XAI_PROVIDER, model.id);

    let resolve_resources = |reserve: Option<u32>| {
        let home = tempfile::tempdir().expect("home");
        let project = tempfile::tempdir().expect("project");
        std::fs::create_dir_all(project.path().join(".smith")).expect("config directory");
        let reserve = reserve.map_or_else(String::new, |tokens| {
            format!("\n[context]\noutput_reserve = {tokens}\n")
        });
        std::fs::write(
            project.path().join(".smith/config.toml"),
            format!(
                r#"
    default_profile = "grok"

    [profiles.grok]
    provider = "{provider}"
    model = "{model}"

    [providers.{provider}]
    kind = "{kind}"
    base_url = "{endpoint}"
    credential = "env:XAI_API_KEY"
    {reserve}
    "#,
                provider = smith_config::setup::XAI_PROVIDER,
                model = model.id,
                kind = smith_config::model::KIND_XAI_RESPONSES,
                endpoint = smith_config::setup::XAI_ENDPOINT,
            ),
        )
        .expect("config");
        let resolution = resolve(
            &ResolveRequest::new(project.path())
                .with_known_modules(crate::modules::known_modules())
                .with_home_dir(home.path()),
        )
        .expect("resolution");
        let inventory =
            local_inventory_with_catalog(&resolution, AVAILABLE_ADAPTER_KINDS, Some(&snapshot))
                .expect("catalog inventory");
        runtime_resources(
            inventory,
            Vec::new(),
            "session",
            project.path(),
            &resolution.config.agent,
            &smith_runtime::reasoning::ReasoningRuntimePolicy::default(),
            &[],
            None,
            None,
            None,
        )
    };

    let resources = resolve_resources(None);
    let entry = resources
        .models
        .iter()
        .find(|entry| entry.id == pair)
        .expect("the Grok-shaped model is listed");
    assert!(entry.disabled_reason.is_none(), "{}", entry.detail);
    assert!(
        entry.detail.contains("500k output ceiling"),
        "{}",
        entry.detail
    );
    assert!(
        entry.detail.contains("request 32.7k automatic"),
        "{}",
        entry.detail
    );

    let resources = resolve_resources(Some(500_000));
    let entry = resources
        .models
        .iter()
        .find(|entry| entry.id == pair)
        .expect("the conflicting model remains visible");
    assert!(
        entry
            .disabled_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("leaves no input budget")),
        "{:?}",
        entry.disabled_reason
    );
}

fn agent_resources() -> RuntimeResources {
    let home = tempfile::tempdir().expect("home");
    let project = tempfile::tempdir().expect("project");
    std::fs::create_dir_all(project.path().join(".smith")).expect("config directory");
    std::fs::write(
        project.path().join(".smith/config.toml"),
        r#"
    default_profile = "dev"
    profile_order = ["dev", "cc"]

    [profiles.dev]
    provider = "local"
    model = "parent-model"
    posture = "build"
    use = ["main"]

    [profiles.cc]
    provider = "local"
    model = "cli/claude-code/sonnet"
    posture = "build"
    use = ["main", "child"]

    [providers.local]
    kind = "fake"

    [models."local/parent-model"]
    context_tokens = 128000
    max_input_tokens = 124000
    max_output_tokens = 4096
    "#,
    )
    .expect("config");
    let resolution = resolve(
        &ResolveRequest::new(project.path())
            .with_known_modules(crate::modules::known_modules())
            .with_home_dir(home.path()),
    )
    .expect("resolution");
    let inventory = smith_config::inventory::local_inventory(&resolution, AVAILABLE_ADAPTER_KINDS)
        .expect("local inventory");
    runtime_resources(
        inventory,
        Vec::new(),
        "session",
        project.path(),
        &resolution.config.agent,
        &smith_runtime::reasoning::ReasoningRuntimePolicy::default(),
        &[],
        None,
        None,
        None,
    )
}

#[cfg(not(feature = "cli-agents"))]
#[test]
fn minimal_build_keeps_profiles_but_not_agent_models() {
    let resources = agent_resources();
    assert!(resources.profiles.iter().any(|row| row.id == "cc"));
    assert!(!resources.models.iter().any(|row| row.id.contains("cli/")));
}

#[cfg(feature = "cli-agents")]
#[test]
fn installed_agent_models_render_once_and_their_profiles_stay_selectable() {
    let resources = agent_resources();
    // The curated namespace is the one display row for the agent model.
    assert_eq!(
        resources
            .models
            .iter()
            .filter(|entry| entry.id == "cli/claude-code/sonnet")
            .count(),
        1
    );
    assert!(
        !resources
            .models
            .iter()
            .any(|entry| entry.id == "local/cli/claude-code/sonnet"),
        "the provider-qualified pair must not render a duplicate row"
    );
    let cc = resources
        .profiles
        .iter()
        .find(|entry| entry.id == "cc")
        .expect("the cc profile row");
    assert!(cc.disabled_reason.is_none(), "{:?}", cc.disabled_reason);
    assert!(
        cc.detail
            .contains("use main+child · cli/claude-code/sonnet ·"),
        "{}",
        cc.detail
    );
    assert!(!cc.detail.contains("local/cli/"), "{}", cc.detail);
    let child = resources
        .child_agents
        .iter()
        .find(|entry| entry.id == "agent:cc")
        .unwrap();
    assert!(
        child.detail.contains("cli/claude-code/sonnet"),
        "{}",
        child.detail
    );
    assert!(!child.detail.contains("local/cli/"), "{}", child.detail);
    assert!(child.detail.contains("ctx 200k"), "{}", child.detail);
    let advisor = resources
        .advisors
        .iter()
        .find(|entry| entry.id == "cc")
        .unwrap();
    assert_eq!(advisor.detail, "cli/claude-code/sonnet");
    let sonnet = resources
        .models
        .iter()
        .find(|entry| entry.id == "cli/claude-code/sonnet")
        .unwrap();
    assert_eq!(sonnet.label, "sonnet");
    assert_eq!(sonnet.description, "Claude Code CLI · 200k context");
    assert!(sonnet.detail.contains("[built-in]"));
}
