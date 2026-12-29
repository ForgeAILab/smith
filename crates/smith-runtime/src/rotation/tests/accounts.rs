use super::*;
use crate::pool_state::ActiveAccounts;
use smith_config::resolve::{ResolveRequest, ResolvedProvider, resolve};

fn provider(dir: &std::path::Path) -> ResolvedProvider {
    let project = dir.join("project");
    std::fs::create_dir_all(project.join(".smith")).unwrap();
    std::fs::write(
        project.join(".smith/config.toml"),
        r#"
default_profile="work"
[profiles.work]
provider="chatgpt"
model="m"
[providers.chatgpt]
kind="chatgpt-responses"
base_url="https://chatgpt.com/backend-api/codex"
[providers.chatgpt.accounts.main]
credential="authfile:chatgpt"
reserve_percent=10
[providers.chatgpt.accounts.backup]
credential="authfile:chatgpt-2"
"#,
    )
    .unwrap();
    resolve(&ResolveRequest::new(project).with_home_dir(dir))
        .unwrap()
        .config
        .provider
}

fn meter(percent: f64) -> RateLimitSnapshot {
    let mut snapshot = RateLimitSnapshot::new();
    for (label, used) in [("primary", 5.0), ("weekly", percent)] {
        snapshot.push(RateLimitWindow {
            used_percent: Some(used),
            resets_at_ms: Some(RESET),
            ..RateLimitWindow::new(label)
        });
    }
    snapshot
}

fn scripted(pool: &SharedPool, n: usize) -> (PooledProvider, Arc<ScriptedProvider>) {
    let inner = ScriptedProvider::new(n);
    (
        PooledProvider::new(
            inner.clone(),
            pool.clone(),
            Arc::new(HeadlessRotation::new()),
            Arc::new(FixedClock),
        ),
        inner,
    )
}

#[tokio::test]
async fn headless_swaps_until_main_reset_and_other_sessions_observe_it() {
    let dir = tempfile::tempdir().unwrap();
    let config = provider(dir.path());
    let mut state = ActiveAccounts::load(dir.path()).await;
    state.choose("chatgpt", "authfile:chatgpt").await.unwrap();
    let create = |state: &ActiveAccounts, now| {
        SharedPool::new(CredentialPool::configured(&config, Some(state), now))
    };
    let pool = create(&state, NOW);
    let running = create(&state, NOW);
    let (p, inner) = scripted(&pool, 1);
    let _ = p.stream(request(), ctx()).await.unwrap();
    assert_eq!(inner.attempts.load(Ordering::SeqCst), 2);
    assert_eq!(
        pool.take_notices(),
        [format!(
            "ChatGPT account main is used up until {RESET}. Continuing with backup."
        )]
    );
    let event = serde_json::to_value(&pool.switches()[0]).unwrap();
    assert_eq!(event["from"], 0);
    assert_eq!(event["to"], 1);
    assert_eq!(event["to_id"], "backup");
    let saved = state.reload().await;
    assert_eq!(saved.active("chatgpt"), Some("authfile:chatgpt"));
    assert_eq!(create(&saved, NOW).read(CredentialPool::active_position), 1);
    assert_eq!(
        create(&saved, RESET).read(CredentialPool::active_position),
        0
    );
    let _ = scripted(&running, 0)
        .0
        .stream(request(), ctx())
        .await
        .unwrap();
    assert_eq!(running.read(CredentialPool::active_position), 1);
    state.choose("chatgpt", "authfile:chatgpt").await.unwrap();
    assert_eq!(create(&state, NOW).read(CredentialPool::active_position), 0);
}

#[tokio::test]
async fn reserve_applies_between_steps_and_never_spends_the_last_reserve() {
    let dir = tempfile::tempdir().unwrap();
    let config = provider(dir.path());
    let state = ActiveAccounts::load(dir.path()).await;
    let running = SharedPool::new(CredentialPool::configured(&config, Some(&state), NOW));
    let pool = SharedPool::new(CredentialPool::configured(&config, Some(&state), NOW));
    let (p, inner) = scripted(&pool, 0);
    pool.write(|p| p.measure(0, meter(89.9), NOW));
    let _ = p.stream(request(), ctx()).await.unwrap();
    assert!(pool.switches().is_empty());
    pool.write(|p| p.measure(0, meter(90.0), NOW));
    let _ = p.stream(request(), ctx()).await.unwrap();
    assert_eq!(
        pool.take_notices(),
        ["ChatGPT account main has reached its reserve of 10%. Continuing with backup."]
    );
    let _ = scripted(&running, 0)
        .0
        .stream(request(), ctx())
        .await
        .unwrap();
    assert!(running.take_notices()[0].contains("reserve of 10%"));
    pool.write(|p| p.exhaust(1, Some(RESET + 1), NOW));
    let error = expect_exhausted(p.stream(request(), ctx()).await);
    assert_eq!(error.limit_resets_at_ms, Some(RESET));
    assert!(error.message.contains("--account main"));
    assert_eq!(inner.attempts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn pin_ignores_reserve_but_never_rotates_and_off_does_not_ask() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = provider(dir.path());
    for selector in ["main", "authfile:chatgpt", "1"] {
        config.account = Some(selector.into());
        let pool = SharedPool::new(CredentialPool::configured(&config, None, NOW));
        pool.write(|p| p.measure(0, meter(95.0), NOW));
        let (p, inner) = scripted(&pool, 1);
        expect_exhausted(p.stream(request(), ctx()).await);
        assert_eq!(inner.attempts.load(Ordering::SeqCst), 1);
        assert!(pool.switches().is_empty());
    }
    let pool = pool(2);
    pool.write(|p| p.mode = crate::pool::RotationMode::Off);
    let p = PooledProvider::new(
        ScriptedProvider::new(1),
        pool.clone(),
        Arc::new(AlwaysSwitch),
        Arc::new(FixedClock),
    );
    expect_exhausted(p.stream(request(), ctx()).await);
    assert!(pool.switches().is_empty());
}

#[tokio::test]
async fn stale_reserve_reading_probes_but_missing_usage_warns_only_once() {
    use crate::chatgpt::{ChatGptUsage, UsageSource};
    let dir = tempfile::tempdir().unwrap();
    let pool = SharedPool::new(CredentialPool::configured(&provider(dir.path()), None, NOW));
    // This lease has no account, so the probe always fails before HTTP.
    let usage = ChatGptUsage::new(
        UsageSource::Single(Arc::new(StaticProviderCredentialSource::new(Secret::new(
            "fixture",
        )))),
        ProviderCredentialTarget::new("chatgpt").unwrap(),
    );
    pool.write(|p| {
        p.usage = Arc::downgrade(&usage);
        p.measure(0, meter(20.0), NOW);
    });
    let (p, inner) = scripted(&pool, 0);
    let _ = p.stream(request(), ctx()).await.unwrap();
    assert!(!usage.reading(0).failed());
    pool.write(|p| p.measure(0, meter(30.0), NOW - 181_000));
    for _ in 0..2 {
        let _ = p.stream(request(), ctx()).await.unwrap();
    }
    assert!(usage.reading(0).failed());
    assert_eq!(inner.attempts.load(Ordering::SeqCst), 3);
    assert_eq!(pool.take_notices().len(), 1);
}

#[tokio::test]
async fn a_running_session_returns_to_main_only_on_a_cold_turn_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let config = provider(dir.path());
    let state = ActiveAccounts::load(dir.path()).await;
    state
        .swap(
            "chatgpt",
            "authfile:chatgpt".into(),
            "authfile:chatgpt-2".into(),
            NOW,
            true,
        )
        .await
        .unwrap();
    let state = state.reload().await;
    let pool = SharedPool::new(CredentialPool::configured(&config, Some(&state), NOW - 1));
    pool.write(|p| {
        p.last_at = Some(NOW - 1);
        assert_eq!(p.reserves[&0], NOW);
    });
    let (p, _) = scripted(&pool, 0);
    let _ = p.stream(request(), ctx()).await.unwrap();
    assert_eq!(pool.read(CredentialPool::active_position), 1);
    pool.write(|p| p.last_at = Some(0));
    let mut context = ctx();
    context.request_id = RequestId::new("new-turn");
    let _ = p.stream(request(), context).await.unwrap();
    assert_eq!(pool.read(CredentialPool::active_position), 0);
}
