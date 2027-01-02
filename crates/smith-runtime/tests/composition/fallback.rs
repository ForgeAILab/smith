use super::*;
use agent_runtime_core::content::ContentPart;
use agent_runtime_core::event::{ModelFallbackReason, TurnFinish};
use agent_runtime_core::provider::{
    ProviderCallContext, ProviderError, ProviderErrorKind, ProviderRequest, ProviderStream,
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
first_response_timeout_ms = 60000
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

/// For the tests about a slow first answer. The others must not race it: file
/// locks alone take longer than this on a busy machine.
fn impatient(config: &str) -> String {
    let patient = "first_response_timeout_ms = 60000";
    assert!(config.contains(patient));
    config.replace(patient, "first_response_timeout_ms = 100")
}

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
    let fixture = Fixture::new(&impatient(FALLBACK_CONFIG));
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
    let fixture = Fixture::new(&impatient(&config));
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
    let fixture = Fixture::new(&impatient(&config));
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
    let fixture = Fixture::new(&impatient(&config));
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
    let fixture = Fixture::new(&impatient(&config));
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
pub(super) struct RejectThenReply {
    attempts: std::sync::atomic::AtomicUsize,
    failures: usize,
    kind: ProviderErrorKind,
    renewable: bool,
}

impl RejectThenReply {
    pub(super) fn new(kind: ProviderErrorKind, failures: usize) -> Self {
        Self {
            attempts: Default::default(),
            kind,
            failures,
            renewable: false,
        }
    }
}
#[async_trait]
impl Provider for RejectThenReply {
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
        if self
            .attempts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            < self.failures
        {
            let mut error = ProviderError::new(self.kind, "provider rejection");
            if self.kind == ProviderErrorKind::Auth {
                error.metadata.insert("http.status", 401_u64);
                if self.renewable {
                    use agent_runtime_core::provider_credential::ProviderCredentialRecovery;
                    error = error.with_credential_recovery(
                        ProviderCredentialRecovery::RetryWithRenewedCredential,
                    );
                }
            }
            return Err(error);
        }
        FakeProvider::text_reply("primary response")
            .stream(request, ctx)
            .await
    }
}

#[tokio::test]
async fn quota_and_rejection_try_every_account_before_model_fallback() {
    for (kind, renewable) in [
        (ProviderErrorKind::Auth, false),
        (ProviderErrorKind::Auth, true),
        (ProviderErrorKind::LimitExhausted, false),
    ] {
        for failures in [1, 2] {
            let fixture = Fixture::new(&FALLBACK_CONFIG.replacen(
                "kind = \"fake\"",
                r#"kind = "chatgpt-responses"
base_url = "https://chatgpt.com/backend-api/codex"
credentials=["authfile:chatgpt","authfile:chatgpt-2"]"#,
                1,
            ));
            let primary = Arc::new(RejectThenReply {
                renewable,
                ..RejectThenReply::new(kind, failures + usize::from(renewable))
            });
            let backup = Arc::new(FakeProvider::text_reply("secondary response"));
            let mut req = request(&fixture, HostSurface::Headless);
            let observer = RecordingObserver::shared();
            req.observers.push(observer.clone());
            req.provider = Some(primary.clone());
            let pool = smith_runtime::rotation::SharedPool::new(
                smith_runtime::pool::CredentialPool::configured(&req.config.provider, None, 0),
            );
            req.credential_pool = Some(pool.clone());
            req.fallback_providers
                .insert(("backup".into(), "secondary".into()), backup.clone());
            let runtime = factory::build_request(req).await.unwrap();
            let session = runtime
                .runtime()
                .start_session(StartSession::new())
                .await
                .unwrap();
            session.run(UserInput::text("hi")).await.unwrap();
            assert_eq!(
                primary.attempts.load(std::sync::atomic::Ordering::SeqCst),
                2 + usize::from(renewable)
            );
            assert_eq!(backup.requests().len(), failures - 1);
            if kind == ProviderErrorKind::Auth {
                assert_eq!(
                    observer.payloads().iter().any(|e| matches!(
                        e,
                        RuntimeEvent::ModelFallback {
                            reason: ModelFallbackReason::CredentialRejected,
                            ..
                        }
                    )),
                    failures == 2
                );
                let notices = pool.take_notices();
                assert_eq!(notices.len(), 1);
                assert!(notices[0].contains("was rejected"));
            }
        }
    }
}

#[tokio::test]
async fn rejected_key_switches_only_when_configured_and_only_for_that_turn() {
    for configured in [false, true] {
        let config = if configured {
            FALLBACK_CONFIG.to_owned()
        } else {
            FALLBACK_CONFIG.replace("models = [{ provider = \"backup\", model = \"secondary\", max_output_tokens = 256 }]", "models = []")
        };
        let fixture = Fixture::new(&config);
        let primary = Arc::new(RejectThenReply::new(ProviderErrorKind::Auth, 1));
        let backup = Arc::new(FakeProvider::text_reply("secondary response"));
        let observer = RecordingObserver::shared();
        let mut req = request(&fixture, HostSurface::Terminal);
        req.provider = Some(primary.clone());
        req.observers.push(observer.clone());
        req.fallback_providers
            .insert(("backup".into(), "secondary".into()), backup.clone());
        let runtime = factory::build_request(req).await.unwrap();
        let session = runtime
            .runtime()
            .start_session(StartSession::new())
            .await
            .unwrap();
        session.run(UserInput::text("hi")).await.unwrap();
        let events = observer.payloads();
        assert_eq!(
            events.iter().any(|e| matches!(
                e,
                RuntimeEvent::TurnCompleted {
                    finish: TurnFinish::Completed,
                    ..
                }
            )),
            configured
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    e,
                    RuntimeEvent::ModelFallback {
                        reason: ModelFallbackReason::CredentialRejected,
                        ..
                    }
                ))
                .count(),
            usize::from(configured)
        );
        assert_eq!(backup.requests().len(), usize::from(configured));
        session.run(UserInput::text("again")).await.unwrap();
        assert_eq!(
            primary.attempts.load(std::sync::atomic::Ordering::SeqCst),
            2
        );
        assert!(
            session
                .history()
                .iter()
                .any(|m| m.joined_text() == "primary response")
        );
    }
}

#[tokio::test]
async fn account_switch_on_a_pooled_fallback_is_visible_without_a_primary_pool() {
    let config = FALLBACK_CONFIG.replace(
        "[providers.backup]\nkind = \"fake\"",
        r#"[providers.backup]
kind = "chatgpt-responses"
base_url = "https://chatgpt.com/backend-api/codex"
credentials = ["authfile:chatgpt", "authfile:chatgpt-2"]"#,
    );
    let fixture = Fixture::new(&config);
    let mut req = request(&fixture, HostSurface::Headless);
    req.provider = Some(Arc::new(RejectThenReply::new(ProviderErrorKind::Auth, 1)));
    req.fallback_providers.insert(
        ("backup".into(), "secondary".into()),
        Arc::new(RejectThenReply::new(ProviderErrorKind::Auth, 1)),
    );
    let runtime = factory::build_request(req).await.unwrap();
    let session = runtime
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    session.run(UserInput::text("hello")).await.unwrap();
    assert_eq!(
        runtime.account_reports.take_notices(),
        ["backup account chatgpt was rejected. Continuing with chatgpt-2."]
    );
}

#[tokio::test]
async fn spent_plan_prefers_a_pool_login_but_probes_and_clears_the_only_route() {
    use smith_runtime::pool::CredentialPool;
    use smith_runtime::pool_state::ActiveAccounts;
    use smith_runtime::rotation::SharedPool;
    for (pool, ask) in [(true, false), (false, false), (true, true)] {
        let rotate = pool && !ask;
        let mut config = FALLBACK_CONFIG.replacen(
            "kind = \"fake\"",
            r#"kind = "openai-compatible"
base_url = "https://api.z.ai/api/coding/paas/v4"
credentials = ["env:MAIN", "env:BACKUP"]"#,
            1,
        );
        if !pool {
            config = config.replace(", \"env:BACKUP\"", "");
        }
        if ask {
            config = config.replace("credentials =", "rotate = \"ask\"\ncredentials =");
        }
        let fixture = Fixture::new(&config);
        let dir = fixture.home.path();
        std::fs::write(
            dir.join("accounts.json"),
            r#"{"plans":[{"provider":"local","login":"env:MAIN","until_ms":60000}]}"#,
        )
        .unwrap();
        let mut req = request(&fixture, HostSurface::Child);
        if !rotate {
            req.config.fallback = Default::default();
        }
        req.clock = Some(agent_runtime_testkit::ManualClock::shared(0));
        req.active_accounts = Some(ActiveAccounts::load(dir).await);
        let logins = SharedPool::new(CredentialPool::configured(
            &req.config.provider,
            req.active_accounts.as_ref(),
            0,
        ));
        if pool {
            req.credential_pool = Some(logins.clone());
        }
        let primary = Arc::new(FakeProvider::text_reply("answer"));
        req.provider = Some(primary.clone());
        let runtime = factory::build_request(req).await.unwrap();
        let session = runtime
            .runtime()
            .start_session(StartSession::new())
            .await
            .unwrap();
        session.run(UserInput::text("hello")).await.unwrap();
        assert_eq!(primary.requests().len(), 1);
        assert_eq!(
            logins.read(CredentialPool::active_position),
            usize::from(rotate)
        );
        assert_eq!(
            ActiveAccounts::load(dir)
                .await
                .used_until("local", "env:MAIN", 1)
                .is_some(),
            rotate
        );
    }
}

#[tokio::test]
async fn spent_plan_explicit_probe_is_once_and_stream_rejection_rotates_before_output() {
    use smith_runtime::pool_state::ActiveAccounts;
    const RESET: u64 = 1_798_546_433_000;
    for pooled in [true, false] {
        let config = FALLBACK_CONFIG.replacen(
            "kind = \"fake\"",
            r#"kind="openai-compatible"
base_url="https://api.z.ai/api/coding/paas/v4"
credentials=["env:MAIN", "env:SECOND"]"#,
            1,
        );
        let fixture = Fixture::new(&config);
        let dir = fixture.home.path();
        let mut req = request(&fixture, HostSurface::Headless);
        if !pooled {
            req.config.provider.credentials.truncate(1);
            req.config.provider.accounts.truncate(1);
            req.config.model.source.layer = Layer::CommandLine;
            std::fs::write(
                dir.join("accounts.json"),
                r#"{"plans":[{"provider":"local","login":"env:MAIN","until_ms":1798546433000}]}"#,
            )
            .unwrap();
        }
        req.clock = Some(agent_runtime_testkit::ManualClock::shared(RESET - 60_000));
        req.active_accounts = Some(ActiveAccounts::load(dir).await);
        let primary = Arc::new(FakeProvider::new(
            "primary",
            Capabilities::basic_streaming(),
            vec![
                ScriptedStream::new(vec![ProviderStreamEvent::Error {
                    error: ProviderError::new(
                        ProviderErrorKind::LimitExhausted,
                        "1308: Usage limit reached for 5 hour. Your limit will reset at 2026-12-29 20:13:53",
                    ),
                }]),
                ScriptedStream::new(agent_runtime_testkit::scenarios::stop_events("second")),
            ],
        ));
        req.provider = Some(primary.clone());
        let backup = Arc::new(FakeProvider::new(
            "secondary",
            Capabilities::basic_streaming(),
            (0..2)
                .map(|_| {
                    ScriptedStream::new(agent_runtime_testkit::scenarios::stop_events("backup"))
                })
                .collect(),
        ));
        req.fallback_providers
            .insert(("backup".into(), "secondary".into()), backup.clone());
        let runtime = factory::build_request(req).await.unwrap();
        let session = runtime
            .runtime()
            .start_session(StartSession::new())
            .await
            .unwrap();
        session.run(UserInput::text("first")).await.unwrap();
        if pooled {
            assert_eq!(primary.requests().len(), 2);
            assert!(backup.requests().is_empty());
        } else {
            session.run(UserInput::text("again")).await.unwrap();
            assert_eq!(primary.requests().len(), 1);
            assert_eq!(backup.requests().len(), 2);
        }
        assert_eq!(runtime.account_reports.take_notices().len(), 1);
        assert_eq!(
            ActiveAccounts::load(dir)
                .await
                .used_until("local", "env:MAIN", RESET - 1),
            Some(RESET)
        );
    }
}

#[tokio::test]
async fn invalid_shared_fallback_leaves_no_timer_or_unusable_route_for_a_spent_login() {
    let fixture = Fixture::new(&format!(r#"fallback_profile = "sol"
{}
[profiles.sol]
provider = "backup"
model = "secondary"
context_window = "wrong"
"#, FALLBACK_CONFIG.replace("models = [{ provider = \"backup\", model = \"secondary\", max_output_tokens = 256 }]", "")
        .replacen("kind = \"fake\"", "kind = \"openai-compatible\"\nbase_url = \"https://api.z.ai/api/coding/paas/v4\"\ncredential = \"env:MAIN\"", 1)));
    let mut req = request(&fixture, HostSurface::Headless);
    let dir = fixture.home.path();
    std::fs::write(
        dir.join("accounts.json"),
        r#"{"plans":[{"provider":"local","login":"env:MAIN","until_ms":60000}]}"#,
    )
    .unwrap();
    req.clock = Some(agent_runtime_testkit::ManualClock::shared(0));
    req.active_accounts = Some(smith_runtime::pool_state::ActiveAccounts::load(dir).await);
    let primary = Arc::new(FakeProvider::text_reply("answer"));
    req.provider = Some(primary.clone());
    factory::preflight(&req).await.unwrap();
    let runtime = factory::build_request(req).await.unwrap();
    assert!(runtime.policy().fallback_models.is_empty());
    assert!(runtime.policy().first_response_timeout_ms.is_none());
    let session = runtime
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    session.run(UserInput::text("hello")).await.unwrap();
    assert_eq!(primary.requests().len(), 1);
    let notices = runtime.account_reports.take_notices();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("warning") && notices[0].contains("wrong"));
}
