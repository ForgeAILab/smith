use super::*;

// submission behavior tests.

#[test]
fn live_findings_recovered_panel_detail_omits_session_and_duplicate_counts() {
    use smith_runtime::{ChildDurability, ChildState, ChildStatus};

    for resumable in [false, true] {
        let status = ChildStatus {
            child: ChildId::new("child-1"),
            parent: SessionId::new("parent"),
            session: SessionId::new("CHILD_SESSION_MUST_NOT_APPEAR"),
            durability: ChildDurability::Durable,
            state: ChildState::Interrupted { resumable },
            workspace: WorkspacePolicy::ReadOnlyView,
            turns_used: 1,
            max_turns: u32::MAX,
            tokens_used: 3_100,
            last_result: None,
            last_artifacts: Vec::new(),
            updated_at: Timestamp::ZERO,
            incompatibility: None,
            last_error: None,
        };
        let (state, detail) = child_summary_projection(&status);
        assert_eq!(
            state.label(),
            if resumable {
                "interrupted (resumable)"
            } else {
                "interrupted (not resumable)"
            }
        );
        assert_eq!(
            detail,
            if resumable {
                "durable · resumable"
            } else {
                "durable"
            }
        );
        assert!(
            !detail.contains("session") && !detail.contains("turn") && !detail.contains("tokens")
        );
    }
}

#[test]
fn tool_display_enrichment_runs_at_request_and_completion_boundaries() {
    let call = agent_runtime_core::ids::ToolCallId::new("call-display");
    let requested = RuntimeEvent::ToolCallRequested {
        call: call.clone(),
        name: "read".to_owned(),
        argument_keys: vec!["path".to_owned()],
        argument_fingerprint: serde_json::from_value(serde_json::json!(
            "0123456789abcdef0123456789abcdef"
        ))
        .expect("fingerprint"),
        arguments: None,
    };
    let completed = RuntimeEvent::ToolCallCompleted {
        call: call.clone(),
        name: "read".to_owned(),
        is_error: false,
    };

    assert_eq!(tool_call_for_display(&requested), Some(call.clone()));
    assert_eq!(tool_call_for_display(&completed), Some(call));
    assert!(tool_call_for_display(&RuntimeEvent::TurnStarted).is_none());
}

#[tokio::test]
async fn prepared_file_attachment_reads_exactly_without_provider_spend() {
    let project = tempfile::tempdir().expect("project");
    std::fs::create_dir_all(project.path().join("src")).expect("source directory");
    std::fs::write(
        project.path().join("src/lib.rs"),
        "pub fn answer() -> u8 { 1 }\n",
    )
    .expect("source file");
    let mut app = App::new("example-model", project.path().display().to_string());
    app.set_resources(RuntimeResources {
        files: vec![ResourceEntry::new(
            "file:src/lib.rs",
            "src/lib.rs",
            "workspace file",
        )],
        ..RuntimeResources::default()
    });
    app.composer.replace("explain @src/lib.rs");
    let Some(Action::Submit { submission, .. }) =
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
    else {
        panic!("expected a prepared attachment submission");
    };

    // The identity is frozen at keypress; bytes are read at dispatch.
    std::fs::write(
        project.path().join("src/lib.rs"),
        "pub fn answer() -> u8 { 42 }\n",
    )
    .expect("updated source file");
    let input = materialize_prepared_submission(
        project.path(),
        &submission,
        &smith_tools::ImageLimits::for_provider(smith_tools::ImageProvider::Other),
    )
    .await
    .expect("prepared attachment");
    assert_eq!(input.parts.len(), 2);
    let wire = serde_json::to_string(&input).expect("input wire");
    assert!(wire.contains("source=\\\"prepared_read\\\""), "{wire}");
    assert!(wire.contains("42"), "{wire}");
    assert!(!wire.contains("{ 1 }"), "{wire}");

    let outside = tempfile::NamedTempFile::new().expect("outside file");
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), project.path().join("src/outside-link"))
        .expect("outside symlink");
    app.set_resources(RuntimeResources {
        files: vec![ResourceEntry::new(
            "file:src/outside-link",
            "src/outside-link",
            "workspace entry",
        )],
        ..RuntimeResources::default()
    });
    app.composer.replace("do not send @src/outside-link");
    let Some(Action::Submit { submission, .. }) =
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
    else {
        panic!("expected a prepared symlink submission");
    };
    let error = materialize_prepared_submission(
        project.path(),
        &submission,
        &smith_tools::ImageLimits::for_provider(smith_tools::ImageProvider::Other),
    )
    .await
    .expect_err("workspace escape must fail locally");
    assert!(error.contains("was not sent"), "{error}");
}

#[test]
fn clipboard_no_ops_are_hint_feedback_and_a_successful_keypress_clears_it() {
    let mut app = App::new("model", "project");
    for (content, expected) in [
        (Ok(ClipboardContent::Empty), "nothing to attach"),
        (
            Err("clipboard unavailable".to_owned()),
            "clipboard unavailable",
        ),
    ] {
        apply_clipboard_content(&mut app, content);
        assert_eq!(app.feedback_notice().unwrap().text, expected);
        assert!(app.transcript.is_empty());
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20))
            .expect("test terminal");
        terminal
            .draw(|frame| smith_tui::render::draw(frame, &app, smith_tui::Theme::new()))
            .expect("frame");
        let buffer = terminal.backend().buffer();
        let hint = (0..100)
            .map(|x| buffer[(x, 19)].symbol())
            .collect::<String>();
        assert!(hint.contains(expected), "{hint}");
    }
    apply_clipboard_content(
        &mut app,
        Ok(ClipboardContent::Text("pasted draft".to_owned())),
    );
    assert!(app.feedback_notice().is_none());
    assert_eq!(app.composer.text(), "pasted draft");
    assert!(app.transcript.is_empty());

    app.open_overlay(smith_tui::Overlay::Shortcuts);
    apply_clipboard_content(
        &mut app,
        Ok(ClipboardContent::Image {
            data_uri: "data:image/png;base64,unused".to_owned(),
            width: 1,
            height: 1,
        }),
    );
    assert_eq!(
        app.feedback_notice().unwrap().text,
        "close the current panel before attaching an image"
    );
    assert_eq!(app.composer.text(), "pasted draft");
    assert!(matches!(app.overlay, Some(smith_tui::Overlay::Shortcuts)));
    assert!(app.transcript.is_empty());
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.feedback_notice().is_none());
}

#[tokio::test]
async fn prepared_image_attachment_uses_signature_and_provider_limits() {
    use agent_runtime_core::content::ContentPart;
    let project = tempfile::tempdir().unwrap();
    let png = encode_png(2, 3, &[255; 24]).unwrap();
    std::fs::write(project.path().join("diagram.dat"), &png).unwrap();
    let mut app = App::new("example-model", project.path().display().to_string());
    app.set_resources(RuntimeResources {
        files: vec![ResourceEntry::new(
            "file:diagram.dat",
            "diagram.dat",
            "workspace file",
        )],
        ..RuntimeResources::default()
    });
    app.composer.replace("explain @diagram.dat");
    let Some(Action::Submit { submission, .. }) =
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
    else {
        panic!("expected an attachment submission");
    };
    let mut limits = smith_tools::ImageLimits::for_provider(smith_tools::ImageProvider::Xai);
    limits.max_long_edge = 1;
    let input = materialize_prepared_submission(project.path(), &submission, &limits)
        .await
        .unwrap();
    assert_eq!(input.parts.len(), 3);
    assert!(
        matches!(&input.parts[1], ContentPart::Image { url, detail: None } if url.starts_with("data:image/png;base64,"))
    );
    assert_eq!(
        input.parts[2],
        ContentPart::text("diagram.dat · 2×3 → 1×1 PNG · 1 KiB")
    );

    std::fs::write(
        project.path().join("diagram.dat"),
        b"\x89PNG\r\n\x1a\ncorrupt",
    )
    .unwrap();
    let error = materialize_prepared_submission(project.path(), &submission, &limits)
        .await
        .unwrap_err();
    assert!(
        error.contains("attachment `@diagram.dat` was not sent:"),
        "{error}"
    );
    assert!(error.contains("unsupported or corrupt image"), "{error}");
}

#[tokio::test]
async fn prepared_binary_attachment_is_sent_as_its_path() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("course-package.zip"),
        b"PK\x03\x04\x00\x00ARCHIVE_BYTES",
    )
    .unwrap();
    std::fs::write(
        project.path().join("clip.mp4"),
        b"\0\0\0\x18ftypVIDEO_BYTES",
    )
    .unwrap();
    let mut app = App::new("example-model", project.path().display().to_string());
    app.set_resources(RuntimeResources {
        files: vec![
            ResourceEntry::new("file:clip.mp4", "clip.mp4", "workspace file"),
            ResourceEntry::new(
                "file:course-package.zip",
                "course-package.zip",
                "workspace file",
            ),
        ],
        ..RuntimeResources::default()
    });
    app.composer
        .replace("unpack @course-package.zip and watch @clip.mp4");
    let Some(Action::Submit { submission, .. }) =
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
    else {
        panic!("expected an attachment submission");
    };
    let input = materialize_prepared_submission(
        project.path(),
        &submission,
        &smith_tools::ImageLimits::for_provider(smith_tools::ImageProvider::Other),
    )
    .await
    .expect("a binary attachment is sent as a path");
    assert_eq!(input.parts.len(), 3);
    let wire = serde_json::to_string(&input).expect("input wire");
    assert!(wire.contains("unpack @course-package.zip"), "{wire}");
    assert!(
        wire.contains("path=\\\"course-package.zip\\\" source=\\\"path_only\\\" bytes=\\\"19\\\""),
        "{wire}"
    );
    assert!(!wire.contains("prepared_read"), "{wire}");
    assert!(!wire.contains("ARCHIVE_BYTES"), "{wire}");
    assert!(
        wire.contains("path=\\\"clip.mp4\\\" source=\\\"path_only\\\""),
        "{wire}"
    );
    assert!(!wire.contains("VIDEO_BYTES"), "{wire}");
}
