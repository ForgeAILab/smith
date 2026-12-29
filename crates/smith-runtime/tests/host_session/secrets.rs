#![cfg(unix)]
use super::*;
#[path = "../support/task_provider.rs"]
mod task_provider;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

fn private_config(fixture: &Fixture, content: &str) -> std::path::PathBuf {
    let dir = fixture.home.path().join(".smith");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    std::fs::write(&path, content).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    path
}

fn tool(id: &str, name: &str, arguments: serde_json::Value) -> ScriptedStream {
    let mut events = tool_call_fragments(0, id, name, &arguments.to_string());
    events.push(ProviderStreamEvent::Finish {
        reason: FinishReason::ToolCalls,
    });
    ScriptedStream::new(events)
}

fn stop() -> ScriptedStream {
    ScriptedStream::new(vec![
        ProviderStreamEvent::TextDelta {
            text: "done".into(),
        },
        ProviderStreamEvent::Finish {
            reason: FinishReason::Stop,
        },
    ])
}

#[tokio::test]
async fn config_round_trip_edits_moves_and_rewrites_only_existing_keys() {
    let fixture = Fixture::new();
    let section = |name: &str, key: &str| {
        format!("[providers.{name}]\nkind = \"openai-compatible\"\napi_key = \"{key}\"\n")
    };
    let a = section("alpha", "fixture-inline-a");
    let b = section("beta", "fixture-inline-b");
    let path = private_config(&fixture, &format!("# before\n{a}{b}"));
    let ma = section("alpha", "[secret:alpha]");
    let mb = section("beta", "[secret:beta]");
    let other = fixture.project.path().join("other.txt");
    std::fs::write(&other, "public").unwrap();
    let provider = Arc::new(FakeProvider::new(
        "example-model",
        Capabilities::basic_streaming(),
        vec![
            tool("read-config", "read", json!({"path":path})),
            tool(
                "comment",
                "edit",
                json!({"path":path,"old_string":"# before","new_string":"# after"}),
            ),
            stop(),
            tool(
                "move",
                "edit",
                json!({"path":path,"old_string":format!("{ma}{mb}"),"new_string":format!("{mb}{ma}")}),
            ),
            stop(),
            tool("reread", "read", json!({"path":path})),
            tool(
                "rewrite",
                "edit",
                json!({"path":path,"operation":"overwrite","new_string":format!("# new\n{ma}{mb}")}),
            ),
            stop(),
            tool(
                "other",
                "edit",
                json!({"path":"other.txt","old_string":"public","new_string":"[secret:alpha]"}),
            ),
            tool(
                "create",
                "edit",
                json!({"path":"new.txt","operation":"create","new_string":"[secret:beta]"}),
            ),
            tool(
                "guess",
                "edit",
                json!({"path":path,"old_string":"# new","new_string":"[secret:unknown-123abc]"}),
            ),
            tool(
                "literal",
                "shell",
                json!({"command":"printf '%s' '[secret:alpha]' > literal.txt"}),
            ),
            stop(),
        ],
    ));
    let mut request = fixture.request(HostSurface::Headless);
    request.runtime.provider = Some(provider.clone());
    let host = start(request).await.unwrap();
    for (task, expected) in [
        ("read and edit", format!("# after\n{a}{b}")),
        ("move", format!("# after\n{b}{a}")),
        ("rewrite", format!("# new\n{a}{b}")),
        ("test refusals", format!("# new\n{a}{b}")),
    ] {
        host.session().run(UserInput::text(task)).await.unwrap();
        assert!(
            std::fs::read_to_string(&path).unwrap() == expected,
            "{task}"
        );
    }
    let requests = provider.requests();
    let read = serde_json::to_string(&requests[1]).unwrap();
    assert!(read.contains("[secret:alpha]") && read.contains("[secret:beta]"));
    assert!(
        !serde_json::to_string(&requests)
            .unwrap()
            .contains("fixture-inline-")
    );
    for (id, reason) in [
        ("other", "does not already contain"),
        ("create", "does not already contain"),
        ("guess", "does not already contain"),
    ] {
        assert!(
            host.tool_result_text(&ToolCallId::new(id))
                .unwrap()
                .contains(reason)
        );
    }
    assert_eq!(std::fs::read_to_string(other).unwrap(), "public");
    assert!(!fixture.project.path().join("new.txt").exists());
    assert_eq!(
        std::fs::read_to_string(fixture.project.path().join("literal.txt")).unwrap(),
        "[secret:alpha]"
    );
    let notices = host.take_secret_notices();
    assert_eq!(
        notices
            .iter()
            .filter(|s| s.contains("alpha") && s.contains("file read"))
            .count(),
        1
    );
    assert!(host.take_secret_notices().is_empty());
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn filters_inactive_login_and_reasoning_across_storage_and_replay() {
    use smith_config::auth_file::{AuthFileBackend, OwnerOnlyAuthFile};
    let fixture = Fixture::new();
    let config = private_config(&fixture, "[secrets]\npatterns = false\n");
    let auth = OwnerOnlyAuthFile::new(config.parent().unwrap());
    let key = "fixture-only-login";
    let bundle = json!({"access_token":key,"refresh_token":"fixture-only-refresh","id_token":"fixture-only-id"});
    auth.store(
        "inactive",
        &agent_runtime_core::store::Secret::new(bundle.to_string()),
    )
    .unwrap();
    let unknown = format!("ghp_{}", "X".repeat(36));
    std::fs::write(
        fixture.project.path().join("AGENTS.md"),
        format!("project: {key}"),
    )
    .unwrap();
    let auth_path = config.with_file_name("auth.json");
    let provider = Arc::new(FakeProvider::new(
        "example-model",
        Capabilities::basic_streaming(),
        vec![
            tool("read-auth", "read", json!({"path":auth_path})),
            tool(
                "search-auth",
                "search",
                json!({"path":auth_path,"pattern":"credentials"}),
            ),
            tool(
                "cat-auth",
                "shell",
                json!({"command":format!("cat '{}'",auth_path.display())}),
            ),
            ScriptedStream::new(vec![
                ProviderStreamEvent::ReasoningDelta {
                    text: format!("thinking {key}"),
                    redacted: false,
                    signature: None,
                },
                ProviderStreamEvent::TextDelta {
                    text: format!("answer {key}"),
                },
                ProviderStreamEvent::Finish {
                    reason: FinishReason::Stop,
                },
            ]),
        ],
    ));
    let mut request = fixture.request(HostSurface::Headless);
    request.runtime.provider = Some(provider.clone());
    let host = start(request).await.unwrap();
    let id = host.session().id().clone();
    let paths = host.paths().unwrap().clone();
    host.session()
        .run(UserInput::text(format!(
            "user: {key} {unknown} replay-placeholder"
        )))
        .await
        .unwrap();
    let requests = provider.requests();
    assert_eq!(requests.len(), 4);
    for req in &requests {
        let wire = serde_json::to_string(req).unwrap();
        assert!(wire.contains("[secret:authfile:inactive.access_token]"));
        assert!(wire.contains(&unknown) && !wire.contains("fixture-only-"));
        assert_eq!(wire.matches("refer to it by the marker").count(), 1);
    }
    let history = serde_json::to_string(&host.session().history()).unwrap();
    assert!(
        !history.contains("answer fixture-only-") && !history.contains("thinking fixture-only-")
    );
    host.shutdown().await.unwrap();
    let snapshot = paths.snapshot(&id).unwrap();
    let saved = std::fs::read_to_string(&snapshot).unwrap();
    assert!(!saved.contains("fixture-only-"));
    assert!(
        !std::fs::read_to_string(paths.journal(&id).unwrap())
            .unwrap()
            .contains("fixture-only-")
    );
    assert!(saved.contains("replay-placeholder"));
    std::fs::write(snapshot, saved.replace("replay-placeholder", key)).unwrap();
    let next = Arc::new(FakeProvider::text_reply("ok"));
    let mut resume = fixture.request(HostSurface::Headless).resume(id);
    resume.runtime.provider = Some(next.clone());
    let host = start(resume).await.unwrap();
    host.session()
        .run(UserInput::text("continue"))
        .await
        .unwrap();
    assert!(
        !serde_json::to_string(&next.requests())
            .unwrap()
            .contains(key)
    );
    host.shutdown().await.unwrap();
}

// Re-exec this integration-test binary so no in-memory marker or read state
// can pass from the first host to the second one.
#[tokio::test]
async fn config_edit_after_process_resume() {
    const ID: &str = "SMITH_CONFIG_EDIT_FIXTURE_SESSION";
    if let Ok(id) = std::env::var(ID) {
        let project = std::env::current_dir().unwrap();
        let home =
            std::path::PathBuf::from(std::env::var_os("SMITH_CONFIG_EDIT_FIXTURE_HOME").unwrap());
        let path = home.join(".smith/config.toml");
        let config = resolve(&ResolveRequest::new(&project).with_home_dir(home))
            .unwrap()
            .config;
        let id = SessionId::new(id);
        let paths = smith_runtime::host::paths(&config, &project).unwrap();
        let saved = FileSessionStore::new(paths)
            .load(&id)
            .await
            .unwrap()
            .unwrap();
        let text = saved
            .history
            .iter()
            .flat_map(|m| &m.content)
            .find_map(|part| match part {
                agent_runtime_core::content::ContentPart::ToolResult(result)
                    if result.name == "read" =>
                {
                    result.content[0].as_text()
                }
                _ => None,
            })
            .unwrap();
        assert!(text.contains("[secret:alpha]") && text.contains("[secret:beta]"));
        assert_eq!(text.matches("[secret:unknown-").count(), 2);
        let history = text
            .lines()
            .map(|line| line.split_once('\t').unwrap().1)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let changed = history.replace("# initial", "# changed");
        let rewritten = changed.replace("# changed", "# rewritten");
        let provider = Arc::new(FakeProvider::new(
            "example-model",
            Capabilities::basic_streaming(),
            vec![
                tool(
                    "line",
                    "edit",
                    json!({"path":path,"old_string":"# initial","new_string":"# changed"}),
                ),
                stop(),
                // Full exact-match rewrite tests both directions without a fresh read.
                tool(
                    "whole",
                    "edit",
                    json!({"path":path,"old_string":changed,"new_string":rewritten}),
                ),
                stop(),
                // Overwrite requires a fresh file version. Use it only for that
                // check; the replacement still comes from the saved history.
                tool("refresh", "read", json!({"path":path})),
                tool(
                    "overwrite",
                    "edit",
                    json!({"path":path,"operation":"overwrite","new_string":rewritten.replace("# rewritten","# final")}),
                ),
                stop(),
            ],
        ));
        let runtime = RuntimeRequest {
            workspace: Some(Arc::new(ProjectWorkspace::new(&project).unwrap())),
            approval: Some(Arc::new(AllowAll)),
            provider: Some(provider),
            ..RuntimeRequest::new(config, HostSurface::Headless)
        };
        let request = HostSessionRequest::new(runtime, &project)
            .checkpoint_keys(test_checkpoint_keys())
            .resume(id);
        let host = start(request).await.unwrap();
        // Discover an unrelated pasted value before any edit.
        for (task, expected) in [
            (format!("pasted sk-{}", "X".repeat(40)), "# changed"),
            ("rewrite".into(), "# rewritten"),
            ("overwrite".into(), "# final"),
        ] {
            host.session().run(UserInput::text(task)).await.unwrap();
            assert!(
                std::fs::read_to_string(&path)
                    .unwrap()
                    .starts_with(expected)
            );
        }
        host.shutdown().await.unwrap();
        return;
    }
    let fixture = Fixture::new();
    let original = format!(
        "# initial\n# sk-{}\n# xai-{}\n# docs: [secret:NAME]\n[providers.alpha]\nkind = \"openai-compatible\"\napi_key = \"fixture-first\"\n[providers.beta]\nkind = \"openai-compatible\"\napi_key = \"fixture-second\"\n",
        "aB".repeat(20),
        "c9".repeat(30)
    );
    let path = private_config(&fixture, &original);
    let mut request = fixture.request(HostSurface::Headless);
    request.runtime.provider = Some(Arc::new(FakeProvider::new(
        "example-model",
        Capabilities::basic_streaming(),
        vec![tool("initial", "read", json!({"path":path})), stop()],
    )));
    let host = start(request).await.unwrap();
    host.session()
        .run(UserInput::text("read configuration"))
        .await
        .unwrap();
    let id = host.session().id().clone();
    host.shutdown().await.unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "secrets::config_edit_after_process_resume",
            "--test-threads=4",
        ])
        .current_dir(fixture.project.path())
        .env(ID, id.as_str())
        .env("SMITH_CONFIG_EDIT_FIXTURE_HOME", fixture.home.path())
        .status()
        .unwrap();
    assert!(status.success());
    assert!(std::fs::read_to_string(path).unwrap() == original.replace("# initial", "# final"));
}

#[tokio::test]
async fn shell_cuts_wraps_and_smith_output_pages_hide_known_fragments() {
    use sha2::{Digest, Sha256};
    // Leave task_output's own 64 KiB page limit intact. Keep the whole
    // rendered page inline so we can check the cut rather than a preview.
    let fixture = Fixture::with_config(&format!(
        "{CONFIG}\n[context]\ntool_output_inline_bytes = 262144\n[limits]\ntool_output_limit_bytes = 262144\n"
    ));
    let mut config = String::new();
    let mut keys = Vec::new();
    for (i, prefix) in [
        "sk-ant-",
        "sk-proj-",
        "sk-or-",
        "github_pat_",
        "xai-",
        "opaque-",
    ]
    .iter()
    .enumerate()
    {
        let key = format!(
            "{prefix}{}",
            agent_runtime::registry::hex_digest(&Sha256::digest(format!("example-{i}")))
        );
        config.push_str(&format!(
            "[providers.demo{i}]\nkind = \"openai-compatible\"\napi_key = \"{key}\"\n"
        ));
        keys.push(key);
    }
    private_config(&fixture, &config);
    let project = fixture.project.path();
    let path = project.join("config.toml");
    std::fs::write(&path, &config).unwrap();
    std::fs::write(project.join("key.txt"), &keys[0]).unwrap();
    let mut spool = keys[0].clone();
    spool.push_str(&" ".repeat(65_536 - 45 - spool.len()));
    spool.push_str(&keys[5]);
    std::fs::write(project.join("spool.txt"), spool).unwrap();
    let script = Arc::new(task_provider::TaskProvider(std::sync::Mutex::new(
        Arc::new(FakeProvider::text_reply("unused")),
    )));
    let mut request = fixture.request(HostSurface::Headless);
    request.runtime.provider = Some(script.clone());
    let host = start(request).await.unwrap();
    let id = host.session().id().clone();
    let tasks = host.background_tasks();
    let (task, _) = tasks
        .spawn_background_task(&id, "cat spool.txt".to_owned(), project.to_owned(), None)
        .await
        .unwrap();
    let provider = Arc::new(FakeProvider::new(
        "example-model",
        Capabilities::basic_streaming(),
        vec![
            tool(
                "prefix",
                "shell",
                json!({"command":"grep -n api_key config.toml | cut -c1-60"}),
            ),
            tool("head", "shell", json!({"command":"head -c 45 key.txt"})),
            tool("suffix", "shell", json!({"command":"cut -c20- key.txt"})),
            tool("wrap", "shell", json!({"command":"fold -w 40 key.txt"})),
            tool(
                "page",
                "task_output",
                json!({"task_id":task,"offset":18,"limit":23}),
            ),
            tool("default-page", "task_output", json!({"task_id":task})),
            tool(
                "partial-edit",
                "edit",
                json!({"path":"config.toml","old_string":"[providers.demo0]","new_string":"[secret:demo0:part]"}),
            ),
            stop(),
        ],
    ));
    *script.0.lock().unwrap() = provider.clone();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !tasks.running_tasks(&id).is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // The registry serves slices of unmodified spool data, not pre-masked
    // lines. The tool must protect a middle section with no provider prefix.
    let page = tasks.get_task_output(&id, &task, 18, 23).await.unwrap();
    assert!(page.output == keys[0][18..41]);
    let default_page = tasks.get_task_output(&id, &task, 0, 0).await.unwrap();
    assert!(default_page.output.ends_with(&keys[5][..45]));
    host.session()
        .run(UserInput::text("inspect previews"))
        .await
        .unwrap();
    let result = |call: &str| host.tool_result_text(&ToolCallId::new(call)).unwrap();
    let preview = result("prefix");
    for i in 0..keys.len() {
        assert!(
            preview.contains(&format!("[secret:demo{i}:part]")),
            "missing provider {i}"
        );
    }
    for call in ["head", "suffix", "page"] {
        assert!(result(call).contains("[secret:demo0:part]"), "{call}");
    }
    assert_eq!(result("wrap").matches("[secret:demo0:part]").count(), 2);
    assert!(result("default-page").contains("[secret:demo5:part]"));
    assert!(result("partial-edit").contains("partial secret"));
    assert!(std::fs::read_to_string(path).unwrap() == config);
    let wire = serde_json::to_string(&provider.requests()).unwrap();
    assert!(wire.contains("[secret:demo0:part]"));
    for key in &keys {
        assert!(
            !key.as_bytes()
                .windows(16)
                .any(|piece| wire.contains(std::str::from_utf8(piece).unwrap()))
        );
    }
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn public_route_names_models_and_urls_in_inactive_credentials_remain_visible() {
    let fixture = Fixture::new();
    let name = "public-demo-provider";
    let url = "https://example.invalid/v1";
    let model = "public-model-name-123";
    let key = format!("{name}|{url}|{model}|private-value-12345");
    private_config(
        &fixture,
        &format!(
            "[providers.{name}]\nkind = \"openai-compatible\"\nbase_url = \"{url}\"\napi_key = \"{key}\"\n[profiles.alternate]\nprovider = \"{name}\"\nmodel = \"{model}\"\n"
        ),
    );
    let host = start(fixture.request(HostSurface::Headless)).await.unwrap();
    for public in [name, url, model] {
        assert!(host.filter_text(public, "route").is_none());
    }
    assert_eq!(
        host.filter_text(&key, "file").unwrap(),
        format!("[secret:{name}]")
    );
    assert_eq!(
        host.filter_text("private-value-12345", "file").unwrap(),
        format!("[secret:{name}:part]")
    );
    host.shutdown().await.unwrap();
}
