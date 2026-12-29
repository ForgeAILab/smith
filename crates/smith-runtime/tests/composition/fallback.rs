use super::*;
use agent_runtime_core::content::ContentPart;
use agent_runtime_core::event::{ModelFallbackReason, TurnFinish};
use agent_runtime_core::provider::{
    ProviderCallContext, ProviderError, ProviderRequest, ProviderStream,
};

const FALLBACK_CONFIG: &str = r#"
default_profile = "work"
[approval]
mode = "allow-all"
[providers.local]
kind = "fake"
[providers.backup]
kind = "fake"
[profiles.work]
provider = "local"
model = "primary"
instructions = "Preserve these profile instructions."
[profiles.work.fallback]
first_response_timeout_ms = 100
models = [{ provider = "backup", model = "secondary", max_output_tokens = 256 }]
[models."local/primary"]
context_tokens = 32768
max_input_tokens = 30000
max_output_tokens = 1024
[models."backup/secondary"]
context_tokens = 16384
max_input_tokens = 15000
max_output_tokens = 512
"#;

#[derive(Debug)]
struct NeverRespond;
#[async_trait]
impl Provider for NeverRespond {
    fn describe(&self) -> Vec<agent_runtime_core::provider::ModelDescriptor> {
        Vec::new()
    }
    fn capabilities(&self, _: &ModelId) -> Option<Capabilities> {
        Some(Capabilities::basic_streaming())
    }
    fn pre_output_replay_safe(&self, _: &ProviderRequest) -> bool {
        true
    }
    async fn stream(
        &self,
        _: ProviderRequest,
        _: ProviderCallContext,
    ) -> Result<ProviderStream, ProviderError> {
        Ok(Box::pin(futures_util::stream::pending()))
    }
}

#[tokio::test]
async fn profile_startup_timeout_switches_providers_with_model_controls_and_events() {
    let fixture = Fixture::new(FALLBACK_CONFIG);
    let backup = Arc::new(FakeProvider::text_reply("backup response"));
    let observer = RecordingObserver::shared();
    let mut req = request(&fixture, HostSurface::Headless);
    req.provider = Some(Arc::new(NeverRespond));
    req.fallback_providers
        .insert(("backup".into(), "secondary".into()), backup.clone());
    req.observers.push(observer.clone());
    let runtime = factory::build_request(req).await.unwrap();
    let session = runtime
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    session.run(UserInput::text("hello")).await.unwrap();
    let requests = backup.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].model.as_str(), "secondary");
    assert_eq!(requests[0].max_output_tokens, Some(256));
    assert!(
        serde_json::to_string(&requests[0].messages)
            .unwrap()
            .contains("Preserve these profile instructions")
    );
    let events = observer.payloads();
    assert!(events.iter().any(|event| matches!(event, RuntimeEvent::ModelFallback { to_provider, reason: ModelFallbackReason::FirstResponseTimeout, .. } if to_provider == "backup")));
    assert!(events.iter().any(|event| matches!(
        event,
        RuntimeEvent::TurnCompleted {
            finish: TurnFinish::Completed,
            ..
        }
    )));
    assert_eq!(runtime.policy().agent_profile, "work");
    assert_eq!(
        runtime.policy().fallback_models[0].model.as_str(),
        "secondary"
    );
}

#[tokio::test]
async fn future_credential_is_not_read_until_fallback_is_selected() {
    let config = FALLBACK_CONFIG.replace("[providers.backup]\nkind = \"fake\"", "[providers.backup]\nkind = \"openai-compatible\"\nbase_url = \"https://never.example.test/v1\"\ncredential = \"env:UNUSED_FALLBACK_KEY\"");
    let fixture = Fixture::new(&config);
    let mut req = request(&fixture, HostSurface::Headless);
    req.credentials = Some(
        CredentialResolver::new("/unused").with_environment(Arc::new(PanicsIfCredentialResolved)),
    );
    req.provider = Some(Arc::new(FakeProvider::text_reply("primary response")));
    let runtime = factory::build_request(req).await.unwrap();
    let session = runtime
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    session.run(UserInput::text("hello")).await.unwrap();
    assert!(
        session
            .history()
            .iter()
            .any(|message| message.joined_text().contains("primary response"))
    );
}

#[tokio::test]
async fn invalid_fallback_metadata_fails_before_primary_credentials() {
    let config = FALLBACK_CONFIG.replace("[providers.local]\nkind = \"fake\"", "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"https://never.example.test/v1\"\ncredential = \"env:PRIMARY_KEY\"")
        .replace("[models.\"backup/secondary\"]\ncontext_tokens = 16384\nmax_input_tokens = 15000\nmax_output_tokens = 512", "");
    let fixture = Fixture::new(&config);
    let mut req = request(&fixture, HostSurface::Headless);
    req.credentials = Some(
        CredentialResolver::new("/unused").with_environment(Arc::new(PanicsIfCredentialResolved)),
    );
    let error = factory::build_request(req).await.unwrap_err();
    assert!(error.to_string().contains("secondary"), "{error}");
}

#[tokio::test]
async fn buffered_reasoning_counts_as_a_started_response_for_latency_fallback() {
    let config = FALLBACK_CONFIG.replace("[providers.local]\nkind = \"fake\"", "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"https://never.example.test/v1\"\n[providers.local.response]\nreasoning_only = \"text\"")
        + "\n[limits]\nturn_time_limit_ms = 300\n";
    let fixture = Fixture::new(&config);
    let primary = Arc::new(FakeProvider::new(
        "primary",
        Capabilities::basic_streaming(),
        vec![ScriptedStream::blocking(vec![
            ProviderStreamEvent::ReasoningDelta {
                text: "working".into(),
                redacted: false,
                signature: None,
            },
        ])],
    ));
    let backup = Arc::new(FakeProvider::text_reply("must not run"));
    let observer = RecordingObserver::shared();
    let mut req = request(&fixture, HostSurface::Headless);
    req.provider = Some(primary);
    req.fallback_providers
        .insert(("backup".into(), "secondary".into()), backup.clone());
    req.observers.push(observer.clone());
    let runtime = factory::build_request(req).await.unwrap();
    let session = runtime
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    session.run(UserInput::text("hello")).await.unwrap();
    assert!(backup.requests().is_empty());
    assert!(
        !observer
            .payloads()
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelFallback { .. }))
    );
}

#[tokio::test]
async fn unavailable_fallback_credential_source_advances_without_network_io() {
    let config = FALLBACK_CONFIG.replace("models = [{ provider = \"backup\", model = \"secondary\", max_output_tokens = 256 }]",
        "models = [{ provider = \"unavailable\", model = \"unused\" }, { provider = \"backup\", model = \"secondary\", max_output_tokens = 256 }]")
        + "\n[providers.unavailable]\nkind = \"openai-compatible\"\nbase_url = \"https://never.example.test/v1\"\ncredential = \"env:UNAVAILABLE_FALLBACK\"\n[models.\"unavailable/unused\"]\ncontext_tokens = 16384\nmax_input_tokens = 15000\nmax_output_tokens = 512\n";
    let fixture = Fixture::new(&config);
    let observer = RecordingObserver::shared();
    let backup = Arc::new(FakeProvider::text_reply("available backup"));
    let mut req = request(&fixture, HostSurface::Headless);
    req.provider = Some(Arc::new(NeverRespond));
    req.fallback_providers
        .insert(("backup".into(), "secondary".into()), backup.clone());
    req.observers.push(observer.clone());
    let runtime = factory::build_request(req).await.unwrap();
    let session = runtime
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    session.run(UserInput::text("hello")).await.unwrap();
    assert_eq!(backup.requests().len(), 1);
    assert!(observer.payloads().iter().any(|event| matches!(
        event,
        RuntimeEvent::ModelFallback {
            reason: ModelFallbackReason::Unavailable,
            ..
        }
    )));
}

/// Records which environment credentials were asked for and resolves none,
/// so a fallback attempt reads its credential and stops without network IO.
#[derive(Debug, Default)]
struct RecordingEnvironment {
    names: Mutex<Vec<String>>,
}

impl Environment for RecordingEnvironment {
    fn value(&self, name: &str) -> Option<Secret> {
        self.names
            .lock()
            .expect("recorded names poisoned")
            .push(name.to_owned());
        None
    }
}

/// Runs one turn whose primary never responds, so the turn moves to a fallback
/// on a pooled provider, and returns the credentials that fallback asked for.
async fn pooled_fallback_credential_reads(
    accounts: Option<smith_runtime::pool_state::ActiveAccounts>,
) -> Vec<String> {
    let config = FALLBACK_CONFIG.replace(
        "[providers.backup]\nkind = \"fake\"",
        "[providers.backup]\nkind = \"openai-compatible\"\nbase_url = \"https://never.example.test/v1\"\ncredentials = [\"env:BACKUP_FIRST\", \"env:BACKUP_SECOND\"]",
    );
    let fixture = Fixture::new(&config);
    let environment = Arc::new(RecordingEnvironment::default());
    let mut req = request(&fixture, HostSurface::Headless);
    req.credentials =
        Some(CredentialResolver::new("/unused").with_environment(environment.clone()));
    req.provider = Some(Arc::new(NeverRespond));
    req.active_accounts = accounts;
    let runtime = factory::build_request(req).await.unwrap();
    let session = runtime
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    // The only fallback cannot authenticate, so the turn fails; what matters
    // is which account it tried.
    let _ = session.run(UserInput::text("hello")).await;
    environment
        .names
        .lock()
        .expect("recorded names poisoned")
        .clone()
}

#[tokio::test]
async fn a_fallback_on_another_pooled_provider_starts_on_its_remembered_account() {
    let mut accounts = smith_runtime::pool_state::ActiveAccounts::ephemeral();
    accounts.remember("backup", "env:BACKUP_SECOND");
    let remembered = pooled_fallback_credential_reads(Some(accounts)).await;
    assert!(
        remembered.iter().all(|name| name == "BACKUP_SECOND") && !remembered.is_empty(),
        "the remembered account authenticates the fallback: {remembered:?}"
    );

    let fresh = pooled_fallback_credential_reads(None).await;
    assert!(
        fresh.iter().all(|name| name == "BACKUP_FIRST") && !fresh.is_empty(),
        "with nothing remembered the pool starts on its first account: {fresh:?}"
    );
}

/// A 1920x1080 PNG header, enough for sizing to read its dimensions.
fn screenshot_data_url() -> String {
    use base64::Engine as _;
    let mut header = Vec::from(&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..]);
    header.extend_from_slice(&1920u32.to_be_bytes());
    header.extend_from_slice(&1080u32.to_be_bytes());
    header.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(header)
    )
}

/// The input tokens the fallback route planned for one turn whose primary
/// never responds.
async fn fallback_planned_input_tokens(parts: Vec<ContentPart>) -> u32 {
    let config = FALLBACK_CONFIG.replace(
        "[models.\"backup/secondary\"]\n",
        "[models.\"backup/secondary\"]\ninput_modalities = [\"text\", \"image\"]\n",
    );
    let fixture = Fixture::new(&config);
    let observer = RecordingObserver::shared();
    let mut req = request(&fixture, HostSurface::Headless);
    req.provider = Some(Arc::new(NeverRespond));
    req.fallback_providers.insert(
        ("backup".into(), "secondary".into()),
        Arc::new(FakeProvider::text_reply("seen")),
    );
    req.observers.push(observer.clone());
    let runtime = factory::build_request(req).await.unwrap();
    let session = runtime
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    session.run(UserInput { parts }).await.unwrap();
    let events = observer.payloads();
    let switched = events
        .iter()
        .position(|event| matches!(event, RuntimeEvent::ModelFallback { .. }))
        .expect("the turn moved to the fallback");
    events[switched..]
        .iter()
        .find_map(|event| match event {
            RuntimeEvent::ContextPlanned { input_tokens, .. } => Some(*input_tokens),
            _ => None,
        })
        .expect("the fallback route planned its request")
}

#[tokio::test]
async fn a_fallback_route_sizes_images_at_its_own_provider_rate() {
    use agent_runtime::context::RequestSizer;
    use agent_runtime_core::content::Message;

    let image = ContentPart::Image {
        url: screenshot_data_url(),
        detail: None,
    };
    let text_only = fallback_planned_input_tokens(vec![ContentPart::text("look")]).await;
    let with_image =
        fallback_planned_input_tokens(vec![ContentPart::text("look"), image.clone()]).await;

    let image_cost = |sizer: &dyn RequestSizer| {
        let mut message = Message::user("look");
        let text = sizer.size_message(&message);
        message.content.push(image.clone());
        sizer.size_message(&message) - text
    };
    let smith = image_cost(
        &smith_runtime::image_sizing::SmithRequestSizer::for_provider_and_model(
            "fake",
            "secondary",
        ),
    );
    let default = image_cost(&agent_runtime::context::CharRatioSizer::default());
    assert_ne!(smith, default, "the test must tell the two sizers apart");
    assert_eq!(with_image - text_only, smith);
}

#[derive(Debug)]
struct Quota(std::sync::atomic::AtomicUsize, usize);
#[async_trait]
impl Provider for Quota {
    fn describe(&self) -> Vec<agent_runtime_core::provider::ModelDescriptor> {
        vec![]
    }
    fn capabilities(&self, _: &ModelId) -> Option<Capabilities> {
        Some(Capabilities::basic_streaming())
    }
    fn pre_output_replay_safe(&self, _: &ProviderRequest) -> bool {
        true
    }
    async fn stream(
        &self,
        request: ProviderRequest,
        ctx: ProviderCallContext,
    ) -> Result<ProviderStream, ProviderError> {
        assert_eq!(request.model.as_str(), "primary");
        if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < self.1 {
            return Err(ProviderError::new(
                agent_runtime_core::provider::ProviderErrorKind::LimitExhausted,
                "quota",
            ));
        }
        FakeProvider::text_reply("primary response")
            .stream(request, ctx)
            .await
    }
}

#[tokio::test]
async fn quota_tries_the_same_model_on_every_account_before_model_fallback() {
    for failures in [1, 2] {
        let fixture = Fixture::new(&FALLBACK_CONFIG.replacen(
            "kind = \"fake\"",
            r#"kind = "chatgpt-responses"
base_url = "https://chatgpt.com/backend-api/codex"
credentials=["authfile:chatgpt","authfile:chatgpt-2"]"#,
            1,
        ));
        let primary = Arc::new(Quota(Default::default(), failures));
        let backup = Arc::new(FakeProvider::text_reply("secondary response"));
        let mut req = request(&fixture, HostSurface::Headless);
        req.provider = Some(primary.clone());
        req.fallback_providers
            .insert(("backup".into(), "secondary".into()), backup.clone());
        let runtime = factory::build_request(req).await.unwrap();
        let session = runtime
            .runtime()
            .start_session(StartSession::new())
            .await
            .unwrap();
        session.run(UserInput::text("hi")).await.unwrap();
        assert_eq!(primary.0.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(backup.requests().len(), failures - 1);
    }
}
