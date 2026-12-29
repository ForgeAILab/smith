use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::timeout;

use super::*;
use crate::setup::{apply_submission, context::context_for_request, provider_model_entries};

const KEY: &str = "test-replacement-key";
const LIST: &str = r#"{"data":[{"id":"atlas-4"},{"id":"atlas-2"},{"id":"atlas-1"},{"id":"atlas-3"},{"id":"unrelated"}]}"#;

struct Fixture {
    _home: tempfile::TempDir,
    _project: tempfile::TempDir,
    listener: TcpListener,
    request: ResolveRequest,
    context: SetupContext,
}

impl Fixture {
    async fn new(kind: &str, configured: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let user_dir = home.path().join(".smith");
        std::fs::create_dir(&user_dir).unwrap();
        let profile = if configured {
            r#"
default_profile = "dev"
[profiles.dev]
provider = "gateway"
model = "atlas-0"
[models."gateway/atlas-0"]
context_tokens = 128000
max_input_tokens = 120000
max_output_tokens = 8192
"#
        } else {
            ""
        };
        std::fs::write(
            user_dir.join("config.toml"),
            format!(
                r#"{profile}
[providers.gateway]
kind = "{kind}"
base_url = "http://{}/v1"
credential = "env:SMITH_FIXTURE_OLD_KEY"
"#,
                listener.local_addr().unwrap()
            ),
        )
        .unwrap();
        let request = ResolveRequest::for_project(project.path()).with_home_dir(home.path());
        let context = context_for_request(
            Selection::default(),
            &SetupMode::Credential {
                provider: "gateway".into(),
            },
            &crate::config_command::request_catalog(request.clone()).unwrap(),
        )
        .unwrap();
        Self {
            _home: home,
            _project: project,
            listener,
            request,
            context,
        }
    }

    async fn replace(&self, credential: SetupCredential) -> ApplyOutcome {
        apply_submission(
            &self.context,
            SetupSubmission::ChangeCredential {
                provider: "gateway".into(),
                credential,
            },
            true,
            &Default::default(),
        )
        .await
    }

    async fn serving(&self, status: u16, body: &str) -> Option<String> {
        let serve = async {
            let (mut socket, _) = self.listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(socket.read_u8().await.unwrap());
            }
            let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
            assert!(request.starts_with("get /v1/models "));
            assert!(request.contains(&format!("authorization: bearer {KEY}\r\n")));
            if status == 0 {
                // Hold the response until Smith abandons the request.
                assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
            } else {
                socket.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            }
        };
        let save = self.replace(SetupCredential::StoreInConfig(Secret::new(KEY)));
        let (result, ()) = timeout(Duration::from_secs(4), async { tokio::join!(save, serve) })
            .await
            .expect("bounded refresh");
        let ApplyOutcome::Completed(warning) = result else {
            panic!("key not saved")
        };
        let file = std::fs::read_to_string(self.context.user_dir.join("config.toml")).unwrap();
        assert!(file.contains(KEY) && !file.contains("SMITH_FIXTURE_OLD_KEY"));
        assert!(!warning.as_deref().unwrap_or_default().contains(KEY));
        warning
    }
}

#[tokio::test]
async fn replacement_refreshes_responses_and_offers_ids_without_inventing_limits() {
    let fixture = Fixture::new(KIND_OPENAI_RESPONSES, true).await;
    let warning = fixture.serving(200, LIST).await.unwrap();
    assert_eq!(warning.matches("warning:").count(), 1, "{warning}");
    assert!(
        warning.contains("atlas-0") && warning.contains("/model"),
        "{warning}"
    );
    assert!(warning.contains("atlas-1, atlas-2, atlas-3"), "{warning}");
    assert!(!warning.contains("atlas-4") && !warning.contains("unrelated"));
    let request = crate::config_command::request_catalog(fixture.request.clone()).unwrap();
    let mode = SetupMode::AddModel {
        provider: Some("gateway".into()),
    };
    let mut context = context_for_request(Selection::default(), &mode, &request).unwrap();
    assert!(
        context
            .inventory
            .models
            .iter()
            .any(|entry| entry.model == "atlas-1")
    );
    assert!(
        context.catalog.endpoint_catalogs["gateway"].catalog.models["atlas-1"]
            .limits
            .is_none()
    );
    let (entries, limits) = provider_model_entries(&context, "gateway");
    let entry = entries
        .into_iter()
        .find(|entry| entry.id == "atlas-1")
        .unwrap();
    assert!(entry.disabled_reason.is_none() && !limits.contains_key("atlas-1"));
    let mut app = SetupApp::new(
        mode,
        vec![],
        vec![],
        glm_quick_start(),
        vec![],
        setup_prompts(),
    );
    app.apply_discovered_models(vec![entry], limits);
    let SetupEffect::ResolveModelLimits { request } = app.on_key(setup_key(KeyCode::Enter)) else {
        panic!("should ask for limits")
    };
    context.discovery_attempted.insert("gateway".into());
    assert!(resolve_model_limits(&context, &request).await.is_none());
}

#[tokio::test]
async fn unrelated_preflight_failure_and_missing_model_share_one_actionable_warning() {
    let mut fixture = Fixture::new(KIND_OPENAI_RESPONSES, true).await;
    fixture.context.selection.profile = Some("missing-profile".into());
    let warning = fixture.serving(200, LIST).await.unwrap();
    assert_eq!(warning.matches("warning:").count(), 1);
    for expected in [
        "missing-profile",
        "atlas-0",
        "atlas-1",
        "smith setup add-model",
    ] {
        assert!(warning.contains(expected), "{warning}");
    }
}

#[tokio::test]
async fn matching_model_needs_no_warning() {
    let fixture = Fixture::new(KIND_OPENAI_RESPONSES, true).await;
    let warning = fixture.serving(200, r#"{"data":[{"id":"atlas-0"}]}"#).await;
    assert_eq!(warning, None);
}

#[tokio::test]
async fn missing_model_configuration_cannot_block_a_verified_key() {
    let fixture = Fixture::new("openai-compatible", false).await;
    let warning = fixture.serving(200, LIST).await.unwrap();
    assert!(
        warning.contains("warning:")
            && warning.contains("model")
            && warning.contains("smith setup add-model"),
        "{warning}"
    );
}

#[tokio::test]
async fn failed_hanging_and_rejected_listings_do_not_undo_or_reuse_stale_offers() {
    for (status, reason) in [(503, "HTTP 503"), (401, "HTTP 401"), (0, "timed out")] {
        let fixture = Fixture::new(KIND_OPENAI_RESPONSES, true).await;
        fixture.serving(200, LIST).await.unwrap();
        let warning = fixture.serving(status, KEY).await.unwrap();
        assert!(
            warning.contains(reason) && !warning.contains("atlas-1"),
            "{warning}"
        );
    }
}

#[tokio::test]
async fn unreadable_key_rolls_back_even_if_model_validation_failed_first() {
    for configured in [true, false] {
        let fixture = Fixture::new(KIND_OPENAI_RESPONSES, configured).await;
        let path = fixture.context.user_dir.join("config.toml");
        let before = std::fs::read(&path).unwrap();
        let save = fixture.replace(SetupCredential::Environment(
            "SMITH_ABSENT_SETUP_FIXTURE_KEY".into(),
        ));
        tokio::select! {
            _ = fixture.listener.accept() => panic!("unreadable key must not reach discovery"),
            result = save => assert!(matches!(result, ApplyOutcome::Failed { authentication: true, .. })),
        }
        assert_eq!(std::fs::read(path).unwrap(), before);
    }
}
