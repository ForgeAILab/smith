use super::*;

#[tokio::test]
async fn single_login_observes_usage_on_an_ordinary_reply_without_a_pool() {
    let usage = ChatGptUsage::new(
        UsageSource::Single(Arc::new(StaticProviderCredentialSource::new(Secret::new(
            "fixture",
        )))),
        ProviderCredentialTarget::new("chatgpt").unwrap(),
    );
    let provider = routing_provider().with_usage(Some(usage.clone()));
    let ctx = ProviderCallContext {
        session: agent_runtime_core::ids::SessionId::new("single"),
        request_id: RequestId::new("request"),
        attempt_id: AttemptId::new("attempt"),
        cache_identity: None,
        purpose: ProviderAttemptPurpose::Ordinary,
        cancel: Cancellation::new(),
        deadline: Deadline::never(),
    };
    let request = ProviderRequest::new(ModelId::new("gpt-5.6-terra"), vec![Message::user("hello")]);
    provider
        .stream(request, ctx)
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    let reading = usage.reading(0);
    let (snapshot, _) = reading.measurement().unwrap();
    assert_eq!(snapshot.windows.len(), 1);
    assert_eq!(snapshot.windows[0].window_seconds, Some(18000));
    assert_eq!(snapshot.windows[0].used_percent, Some(24.0));
}
