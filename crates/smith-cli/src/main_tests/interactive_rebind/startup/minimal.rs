use super::*;

const FEATURE: &str = "is not in this build; build with --features cli-agents";

#[tokio::test]
async fn minimal_build_unselected_profile_advisor_and_switches() {
    if !isolated() {
        return;
    }
    let fixture = Fixture::new();
    let path = fixture.project.path().join(".smith/config.toml");
    let config = std::fs::read_to_string(&path)
        .unwrap()
        .replace(
            "[profiles.review]",
            "[profiles.review]\nmodel='cli/claude-code/sonnet'",
        )
        .replace(
            "[profiles.dev]",
            "[profiles.dev]\nadvisor='cli/claude-code/sonnet'",
        );
    std::fs::write(&path, &config).unwrap();
    let original = Selection {
        project: Some(fixture.project.path().into()),
        ..Default::default()
    };
    let started = Box::pin(start_host(
        &original,
        None,
        HostSurface::Terminal,
        None,
        None,
    ))
    .await
    .unwrap();
    assert_eq!(
        started
            .start_warnings
            .iter()
            .filter(|w| w.contains("advisor") && w.contains(FEATURE))
            .count(),
        1
    );
    assert!(started.agents.profile.advisor.is_none());
    started.host.shutdown().await.unwrap();
    for command in [
        SelectionCommand::Profile("review".into()),
        SelectionCommand::Model {
            provider: None,
            model: "cli/claude-code/sonnet".into(),
        },
    ] {
        let mut selected = original.clone();
        let mut resume = None;
        apply_palette_command(&mut selected, &mut resume, "current".into(), command);
        let error = Box::pin(start_host(
            &selected,
            None,
            HostSurface::Terminal,
            None,
            None,
        ))
        .await
        .err()
        .unwrap();
        let message = profile::restore(&mut selected, original.clone(), error);
        assert!(
            message.contains(FEATURE) && message.contains("cli/claude-code/sonnet"),
            "{message}"
        );
        assert_eq!((selected.profile, selected.model), (None, None));
        assert_eq!(resume.as_deref(), Some("current"));
    }
    std::fs::write(
        &path,
        config.replace("default_profile = \"dev\"", "default_profile = \"review\""),
    )
    .unwrap();
    let error = Box::pin(start_host(
        &original,
        None,
        HostSurface::Headless,
        None,
        None,
    ))
    .await
    .err()
    .unwrap();
    assert!(
        error.to_string().contains(&format!(
            "profile `review` model `cli/claude-code/sonnet` {FEATURE}"
        )),
        "{error:#}"
    );
}

#[tokio::test]
async fn minimal_build_command_provider_and_helpers() {
    if !isolated() {
        return;
    }
    let user = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".smith");
    std::fs::create_dir_all(&user).unwrap();
    let path = user.join("config.toml");
    std::fs::write(
        &path,
        LOCAL_COMMAND_CONFIG.replace(
            "kind = \"fake\"",
            "kind = 'command-jsonl'\n[providers.local.command]\nexecutable='/does/not/exist'",
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let project = tempfile::tempdir().unwrap();
    let selection = Selection {
        project: Some(project.path().into()),
        ..Default::default()
    };
    let err = Box::pin(start_host(
        &selection,
        None,
        HostSurface::Headless,
        None,
        None,
    ))
    .await
    .err()
    .unwrap();
    assert!(
        err.to_string()
            .contains(&format!("profile `dev` model `example-model` {FEATURE}")),
        "{err:#}"
    );
    for name in ["mcp-relay", "harness-supervise"] {
        let command = crate::cli::parse([name.into()]).unwrap();
        assert!(
            crate::execute(command)
                .await
                .unwrap_err()
                .to_string()
                .contains(FEATURE)
        );
    }
}

#[tokio::test]
async fn minimal_build_interrupted_cli_checkpoint_is_preserved() {
    use agent_runtime_core::checkpoint::CheckpointStore;
    use smith_runtime::{
        checkpoint::SmithCheckpointStore,
        session::{ProjectId, SessionPaths},
    };
    let root = tempfile::tempdir().unwrap();
    let paths = SessionPaths::new(root.path(), &ProjectId::new("fixture").unwrap());
    paths.ensure_directory().await.unwrap();
    let id = SessionId::new("interrupted");
    let path = paths.checkpoint(&id).unwrap();
    // Authenticated accepted checkpoint with the state tag replaced before sealing.
    let hex = include_str!("../../../../tests/fixtures/minimal-build/interrupted.hex");
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect::<Vec<_>>();
    std::fs::write(&path, &bytes).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let store = SmithCheckpointStore::initialize_with(paths, Arc::new(TestCheckpointKeys))
        .await
        .unwrap();
    let err = store.load_latest(&id).await.unwrap_err();
    assert!(err.to_string().contains(FEATURE), "{err}");
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}
