use super::*;
use crate::cli::Selection;
use crate::runtime_host::{apply_palette_command, profile, start_host};
use smith_runtime::factory::HostSurface;

// Real preparation and host startup read HOME. Isolate them from the developer
// and from other tests, and capture writes outside the terminal UI.
fn isolated() -> bool {
    if std::env::var_os("IN_STARTUP_TEST").is_some() {
        return true;
    }
    let home = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
            "--test-threads=4",
        ])
        .env_clear()
        .env("HOME", home.path())
        .env("IN_STARTUP_TEST", "1")
        .env("TMPDIR", std::env::temp_dir())
        .env("RUST_MIN_STACK", "8388608")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{stderr}"
    );
    assert!(!stderr.contains("plugin `x` withheld"));
    false
}

#[test]
fn rejected_profile_restores_selection_for_same_session() {
    if !isolated() {
        return;
    }
    let fixture = Fixture::new();
    let path = fixture.project.path().join(".smith/config.toml");
    let config = std::fs::read_to_string(&path)
        .unwrap()
        .replace("dev", "lab")
        .replace("review", "other")
        .replace("[\"lab\", \"other\"]", "[\"lab\"]");
    std::fs::write(path, config).unwrap();
    let previous = Selection {
        project: Some(fixture.project.path().into()),
        profile: Some("lab".into()),
        provider: Some("local".into()),
        model: Some("example-model".into()),
        ..Selection::default()
    };
    let mut selection = previous.clone();
    let mut resume = None;
    apply_palette_command(
        &mut selection,
        &mut resume,
        "current".into(),
        SelectionCommand::Profile("other".into()),
    );
    let error = crate::config_command::prepare(&selection)
        .err()
        .expect("outside profile order");
    assert!(format!("{error:#}").contains("profile_order"), "{error:#}");
    let notice = profile::restore(&mut selection, previous.clone(), error);
    assert_eq!(selection, previous);
    assert_eq!(resume.as_deref(), Some("current"));
    assert!(notice.starts_with("profile unchanged · "));
    crate::config_command::prepare(&selection).unwrap();
}

#[tokio::test]
async fn withheld_plugin_warning_is_once_per_terminal_open() {
    if !isolated() {
        return;
    }
    let fixture = Fixture::new();
    let source = tempfile::tempdir().unwrap();
    std::fs::create_dir(source.path().join(".claude-plugin")).unwrap();
    std::fs::write(
        source.path().join(".claude-plugin/plugin.json"),
        r#"{"name":"x"}"#,
    )
    .unwrap();
    let store = crate::plugins::open_store(&smith_config::credential::user_state_root().unwrap());
    let install = store
        .prepare_install(
            &smith_plugin::PluginSource::Local {
                path: source.path().canonicalize().unwrap(),
            },
            None,
        )
        .unwrap();
    store.commit_install(install).unwrap();
    let mut previous = None;
    let mut resume = None;
    for model in ["example-model", "next-model"] {
        let selection = Selection {
            project: Some(fixture.project.path().into()),
            model: Some(model.into()),
            ..Selection::default()
        };
        let started = Box::pin(start_host(
            &selection,
            resume.as_deref(),
            HostSurface::Terminal,
            None,
            None,
        ))
        .await
        .unwrap();
        assert!(
            started
                .start_warnings
                .iter()
                .any(|line| line.contains("plugin `x` withheld"))
        );
        let resources = InteractiveResources {
            inventory: started.inventory,
            agents: started.agents,
            sessions: started.sessions,
            credential_pool: started.credential_pool,
            catalog: started.catalog,
            mcp: started.mcp,
            skills: started.skills,
            commands: started.commands,
            capability_denials: Vec::new(),
        };
        let presentation = PresentationOptions {
            no_color: true,
            no_motion: true,
            reasoning_notice: None,
            host_notice: None,
            mcp_trust_notices: started.mcp_trust_notices,
            start_warnings: started.start_warnings,
            cache_miss_notices: true,
        };
        let app = Box::pin(prepare_interactive_app(
            &started.host,
            &started.project,
            &resources,
            &presentation,
            previous,
        ))
        .await;
        let warnings = app.app.transcript.blocks().iter().filter(|block| {
            matches!(block, Block::Notice { kind: NoticeKind::Provider, text }
                if text.contains("plugin `x` withheld"))
        });
        assert_eq!(warnings.count(), 1);
        if resume.is_none() {
            Box::pin(finish_turn(&started.host, "save session")).await;
        }
        resume = Some(started.host.session().id().as_str().to_owned());
        previous = Some(app);
        Box::pin(started.host.shutdown()).await.unwrap();
    }
}

#[tokio::test]
async fn headless_start_skips_listing() {
    if !isolated() {
        return;
    }
    let fixture = Fixture::new();
    let selection = Selection {
        project: Some(fixture.project.path().into()),
        ..Default::default()
    };
    let start = || start_host(&selection, None, HostSurface::Headless, None, None);
    let first = Box::pin(start()).await.unwrap();
    let paths = first.host.paths().unwrap().clone();
    let id = first.host.session().id().clone();
    first.host.shutdown().await.unwrap();
    assert!(paths.snapshot(&id).unwrap().exists());
    let listing = paths.directory().join(format!("{id}.listing.json"));
    let _ = std::fs::remove_file(&listing);
    let second = Box::pin(start()).await.unwrap();
    assert!(second.sessions.is_empty());
    assert!(!listing.exists(), "headless start backfilled the listing");
    second.host.shutdown().await.unwrap();
}

#[tokio::test]
async fn one_scan_and_one_read_per_file_per_start() {
    use std::sync::atomic::Ordering::Relaxed;
    if !isolated() {
        return;
    }
    let fixture = Fixture::new();
    let path = fixture.project.path().join(".smith/config.toml");
    let user = smith_config::credential::user_state_root().unwrap();
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("config.toml"), "# user").unwrap();
    let mut config = std::fs::read_to_string(&path).unwrap();
    for child in ["one", "two", "three"] {
        config.push_str(&format!(
            "\n[profiles.{child}]\nextends = \"dev\"\nuse = [\"child\"]\n"
        ));
    }
    let selection = Selection {
        project: Some(fixture.project.path().into()),
        ..Default::default()
    };
    for profile in ["dev", "review"] {
        std::fs::write(
            &path,
            config.replace(
                "default_profile = \"dev\"",
                &format!("default_profile = \"{profile}\""),
            ),
        )
        .unwrap();
        let started = Box::pin(start_host(
            &selection,
            None,
            HostSurface::Headless,
            None,
            None,
        ))
        .await
        .unwrap();
        assert_eq!(started.agents.profile.name, profile);
        assert_eq!(
            (
                smith_config::resolve::CONFIG_READS.swap(0, Relaxed),
                crate::plugins::SCANS.swap(0, Relaxed)
            ),
            (2, 1)
        );
        started.host.shutdown().await.unwrap();
    }
}

#[cfg(not(feature = "cli-agents"))]
mod minimal;
