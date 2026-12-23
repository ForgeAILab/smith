use std::sync::Mutex;

use agent_runtime_core::cancel::Cancellation;
use agent_runtime_core::clock::{Deadline, SystemClock};
use agent_runtime_core::error::RuntimeError;
use agent_runtime_core::ids::{RequestId, ToolCallId, TurnId};
use agent_runtime_core::provider::{ProviderError, ProviderErrorKind};
use agent_runtime_core::usage::{CounterKind, UsageDelta};
use agent_runtime_testkit::transport::ReplayTransport;
use agent_runtime_testkit::workspace::MemoryWorkspace;
use smith_module::{
    ModuleHttp, ModuleHttpFuture, ModuleHttpRequest, ModuleHttpResponse, ModuleModel,
    ModuleModelFuture, ModuleModelInvocation, ModuleModelRequest, ModuleModelResponse,
    ModulePosture, SessionHistory,
};

use super::*;
use crate::MAX_PAYLOAD_BYTES;
use crate::types::{
    BrokerCompletionMessage, BrokerCounterKind, BrokerHttpMethod, BrokerRole, BrokerUsageCounter,
};

struct Fixture {
    _root: tempfile::TempDir,
    workspace: PathBuf,
    host_state: PathBuf,
    data: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        // macOS temp dirs live below the /var -> /private/var symlink.
        let base = root.path().canonicalize().unwrap();
        let workspace = base.join("workspace");
        let host_state = workspace.join(".smith-state");
        let data = base.join("data");
        for dir in [&workspace, &host_state, &data] {
            std::fs::create_dir_all(dir).unwrap();
        }
        Self {
            _root: root,
            workspace,
            host_state,
            data,
        }
    }

    fn broker(&self, grants: Vec<CapabilityGrant>, context: ContextParts) -> BrokerHost {
        let mut broker = BrokerHost::new(
            BrokerConfig {
                module_id: "plugin/module".into(),
                grants,
                data_dir: self.data.clone(),
                host_state_dir: self.host_state.clone(),
                limits: BrokerLimits::default(),
                health: Arc::default(),
            },
            Some(context.into_context(&self.workspace)),
        );
        broker.deadline = Instant::now() + Duration::from_secs(5);
        broker.session = Some(SessionId::new("session"));
        broker
    }
}

#[derive(Default)]
struct ContextParts {
    http: Option<Arc<dyn ModuleHttp>>,
    model: Option<Arc<dyn ModuleModel>>,
    history: Option<Arc<dyn SessionHistory>>,
}

impl ContextParts {
    fn into_context(self, workspace: &Path) -> ModuleContext {
        ModuleContext {
            session_identity: Default::default(),
            feedback_redactor: None,
            recent_failures: None,
            settings: Default::default(),
            workspace_root: Some(workspace.to_path_buf()),
            user_dir: workspace.join(".smith-state"),
            is_child_session: false,
            posture: ModulePosture::ReadWrite,
            transport: Arc::new(ReplayTransport::single(Vec::new())),
            http: self.http,
            model: self.model,
            image_binding: None,
            vision: None,
            vision_unset: true,
            image_capable_profiles: Vec::new(),
            web: None,
            main_model_accepts_images: false,
            session_history: self.history,
            semantic_summary_enabled: false,
            max_input_tokens: 32_768,
            built_in_tools: true,
        }
    }
}

fn grant(capability: C, roots: &[&str], hosts: &[&str]) -> CapabilityGrant {
    CapabilityGrant {
        capability,
        roots: roots.iter().map(|r| (*r).into()).collect(),
        hosts: hosts.iter().map(|h| (*h).into()).collect(),
        allow_http: false,
    }
}

fn file(root: &str, path: &str) -> BrokerFilePath {
    BrokerFilePath {
        root: root.into(),
        path: path.into(),
    }
}

fn data_rw() -> Vec<CapabilityGrant> {
    vec![
        grant(C::HostRead, &[PLUGIN_DATA_ROOT], &[]),
        grant(C::HostWrite, &[PLUGIN_DATA_ROOT], &[]),
    ]
}

#[test]
fn plugin_data_files_round_trip_with_host_grants() {
    let fixture = Fixture::new();
    let mut broker = fixture.broker(data_rw(), ContextParts::default());
    broker
        .fs_write(BrokerFileWrite {
            file: file(PLUGIN_DATA_ROOT, "notes.txt"),
            bytes: b"hello".to_vec(),
        })
        .unwrap();
    assert_eq!(
        broker.fs_read(file(PLUGIN_DATA_ROOT, "notes.txt")).unwrap(),
        b"hello"
    );
    // Rewrites truncate rather than leaving a stale tail.
    broker
        .fs_write(BrokerFileWrite {
            file: file(PLUGIN_DATA_ROOT, "notes.txt"),
            bytes: b"hi".to_vec(),
        })
        .unwrap();
    assert_eq!(
        broker.fs_read(file(PLUGIN_DATA_ROOT, "notes.txt")).unwrap(),
        b"hi"
    );
    assert_eq!(
        broker.fs_read(file(PLUGIN_DATA_ROOT, "missing.txt")),
        Err(BrokerError::NotFound)
    );
    assert_eq!(broker.take_fault(), None);
}

#[test]
fn ungranted_roots_are_denied_and_fault_the_invocation() {
    let fixture = Fixture::new();
    std::fs::write(fixture.workspace.join("src.rs"), "fn main() {}").unwrap();
    let mut broker = fixture.broker(
        vec![grant(C::HostRead, &[PLUGIN_DATA_ROOT], &[])],
        ContextParts::default(),
    );
    assert_eq!(
        broker.fs_read(file(WORKSPACE_ROOT, "src.rs")),
        Err(BrokerError::CapabilityDenied(C::WorkspaceRead))
    );
    assert_eq!(
        broker.take_fault(),
        Some(BrokerFault::CapabilityDenied(C::WorkspaceRead))
    );
    assert_eq!(
        broker.fs_write(BrokerFileWrite {
            file: file(PLUGIN_DATA_ROOT, "x"),
            bytes: vec![],
        }),
        Err(BrokerError::CapabilityDenied(C::HostWrite))
    );
    // A grant for one alias never covers another.
    let mut broker = fixture.broker(
        vec![grant(C::WorkspaceRead, &[PLUGIN_DATA_ROOT], &[])],
        ContextParts::default(),
    );
    assert_eq!(
        broker.fs_read(file(WORKSPACE_ROOT, "src.rs")),
        Err(BrokerError::CapabilityDenied(C::WorkspaceRead))
    );
    let mut broker = fixture.broker(
        vec![grant(C::WorkspaceRead, &[WORKSPACE_ROOT], &[])],
        ContextParts::default(),
    );
    assert_eq!(
        broker.fs_read(file(WORKSPACE_ROOT, "src.rs")).unwrap(),
        b"fn main() {}"
    );
    assert_eq!(
        broker.fs_read(file("home", "src.rs")),
        Err(BrokerError::InvalidInput("unknown root alias".into()))
    );
}

#[test]
fn paths_must_be_relative_normal_components() {
    let fixture = Fixture::new();
    let mut broker = fixture.broker(
        vec![grant(C::WorkspaceRead, &[WORKSPACE_ROOT], &[])],
        ContextParts::default(),
    );
    for path in ["", "../escape", "/etc/passwd", "a/../../b", "./a"] {
        assert_eq!(
            broker.fs_read(file(WORKSPACE_ROOT, path)),
            Err(BrokerError::InvalidInput(
                "relative confined path required".into()
            )),
            "{path:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn symlinks_and_non_regular_files_are_refused() {
    let fixture = Fixture::new();
    std::fs::write(fixture.data.join("target"), "secret").unwrap();
    std::os::unix::fs::symlink(fixture.data.join("target"), fixture.workspace.join("link"))
        .unwrap();
    std::os::unix::fs::symlink(
        fixture.workspace.join("gone"),
        fixture.workspace.join("dangling"),
    )
    .unwrap();
    std::fs::create_dir(fixture.workspace.join("dir")).unwrap();
    std::os::unix::fs::symlink(&fixture.data, fixture.workspace.join("linked-dir")).unwrap();
    let mut broker = fixture.broker(
        vec![
            grant(C::WorkspaceRead, &[WORKSPACE_ROOT], &[]),
            grant(C::WorkspaceWrite, &[WORKSPACE_ROOT], &[]),
        ],
        ContextParts::default(),
    );
    let symlink = BrokerError::InvalidInput("symlink refused".into());
    assert_eq!(
        broker.fs_read(file(WORKSPACE_ROOT, "link")),
        Err(symlink.clone())
    );
    assert_eq!(
        broker.fs_write(BrokerFileWrite {
            file: file(WORKSPACE_ROOT, "dangling"),
            bytes: b"x".to_vec(),
        }),
        Err(symlink.clone())
    );
    assert_eq!(
        broker.fs_read(file(WORKSPACE_ROOT, "linked-dir/target")),
        Err(symlink)
    );
    assert_eq!(
        broker.fs_read(file(WORKSPACE_ROOT, "dir")),
        Err(BrokerError::InvalidInput("regular file required".into()))
    );
    assert!(!fixture.workspace.join("gone").exists());
}

#[test]
fn workspace_grants_never_reach_the_host_state_directory() {
    let fixture = Fixture::new();
    std::fs::write(fixture.host_state.join("credentials.json"), "{}").unwrap();
    let mut broker = fixture.broker(
        vec![
            grant(C::WorkspaceRead, &[WORKSPACE_ROOT], &[]),
            grant(C::WorkspaceWrite, &[WORKSPACE_ROOT], &[]),
        ],
        ContextParts::default(),
    );
    assert_eq!(
        broker.fs_read(file(WORKSPACE_ROOT, ".smith-state/credentials.json")),
        Err(BrokerError::CapabilityDenied(C::WorkspaceRead))
    );
    assert_eq!(
        broker.fs_write(BrokerFileWrite {
            file: file(WORKSPACE_ROOT, ".smith-state/new.json"),
            bytes: b"x".to_vec(),
        }),
        Err(BrokerError::CapabilityDenied(C::WorkspaceWrite))
    );
    assert!(!fixture.host_state.join("new.json").exists());
}

#[test]
fn oversized_reads_are_refused_and_fault_the_invocation() {
    let fixture = Fixture::new();
    std::fs::write(fixture.data.join("big"), vec![b'x'; 2048]).unwrap();
    let mut broker = fixture.broker(data_rw(), ContextParts::default());
    broker.limits.payload_bytes = 1024;
    assert!(matches!(
        broker.fs_read(file(PLUGIN_DATA_ROOT, "big")),
        Err(BrokerError::PayloadTooLarge { .. })
    ));
    assert!(matches!(
        broker.take_fault(),
        Some(BrokerFault::Oversized(_))
    ));
}

#[test]
fn expired_deadlines_refuse_service_calls() {
    let fixture = Fixture::new();
    let mut broker = fixture.broker(data_rw(), ContextParts::default());
    broker.deadline = Instant::now();
    assert_eq!(
        broker.fs_read(file(PLUGIN_DATA_ROOT, "a")),
        Err(BrokerError::Unavailable(
            "host service deadline exceeded".into()
        ))
    );
    assert_eq!(broker.take_fault(), Some(BrokerFault::Deadline));
}

#[test]
fn key_value_store_is_isolated_bounded_and_write_only_without_read() {
    let fixture = Fixture::new();
    let mut broker = fixture.broker(data_rw(), ContextParts::default());
    assert_eq!(broker.kv_get("missing".into()), Ok(None));
    broker
        .kv_set(BrokerKvEntry {
            key: "count".into(),
            value: b"1".to_vec(),
        })
        .unwrap();
    assert_eq!(broker.kv_get("count".into()), Ok(Some(b"1".to_vec())));
    assert!(fixture.data.join(KV_STORE_FILE).is_file());
    assert_eq!(
        broker.kv_get("bad key".into()),
        Err(BrokerError::InvalidInput("invalid key".into()))
    );
    assert!(matches!(
        broker.kv_set(BrokerKvEntry {
            key: "big".into(),
            value: vec![0; MAX_KV_VALUE_BYTES + 1],
        }),
        Err(BrokerError::PayloadTooLarge { .. })
    ));
    assert_eq!(
        broker.take_fault(),
        Some(BrokerFault::Oversized("value".into()))
    );

    let mut writer = fixture.broker(
        vec![grant(C::HostWrite, &[PLUGIN_DATA_ROOT], &[])],
        ContextParts::default(),
    );
    writer
        .kv_set(BrokerKvEntry {
            key: "other".into(),
            value: b"2".to_vec(),
        })
        .unwrap();
    assert_eq!(
        writer.kv_get("count".into()),
        Err(BrokerError::CapabilityDenied(C::HostRead))
    );
    assert_eq!(broker.kv_get("count".into()), Ok(Some(b"1".to_vec())));
}

#[test]
fn key_value_store_refuses_new_keys_when_full() {
    let fixture = Fixture::new();
    let full = (0..MAX_KV_ENTRIES)
        .map(|i| (format!("k{i}"), vec![b'v']))
        .collect::<BTreeMap<_, _>>();
    std::fs::write(
        fixture.data.join(KV_STORE_FILE),
        serde_json::to_vec(&full).unwrap(),
    )
    .unwrap();
    let mut broker = fixture.broker(data_rw(), ContextParts::default());
    assert_eq!(
        broker.kv_set(BrokerKvEntry {
            key: "new".into(),
            value: vec![],
        }),
        Err(BrokerError::InvalidInput("key-value store full".into()))
    );
    broker
        .kv_set(BrokerKvEntry {
            key: "k0".into(),
            value: b"replaced".to_vec(),
        })
        .unwrap();
    assert_eq!(broker.kv_get("k0".into()), Ok(Some(b"replaced".to_vec())));
}

#[test]
fn log_lines_are_bounded() {
    let fixture = Fixture::new();
    let mut broker = fixture.broker(vec![], ContextParts::default());
    broker.log(BrokerLogLevel::Info, "ok".into()).unwrap();
    assert_eq!(
        broker.log(BrokerLogLevel::Error, "x".repeat(MAX_LOG_BYTES + 1)),
        Err(BrokerError::PayloadTooLarge {
            field: "message".into(),
            maximum: MAX_LOG_BYTES as u32,
        })
    );
    assert_eq!(
        broker.take_fault(),
        Some(BrokerFault::Oversized("message".into()))
    );
}

#[derive(Debug, Default)]
struct FakeHttp {
    status: u16,
    malformed: bool,
    requests: Mutex<Vec<String>>,
}

impl ModuleHttp for FakeHttp {
    fn request(&self, request: ModuleHttpRequest) -> ModuleHttpFuture<'_> {
        self.requests.lock().unwrap().push(request.url.clone());
        let status = self.status;
        let malformed = self.malformed;
        Box::pin(async move {
            if malformed {
                return Err(ProviderError::new(
                    ProviderErrorKind::MalformedStream,
                    "too large",
                ));
            }
            Ok(ModuleHttpResponse {
                status,
                headers: vec![("content-type".into(), "text/plain".into())],
                body: b"pong".to_vec(),
            })
        })
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

fn get(url: &str) -> BrokerHttpRequest {
    BrokerHttpRequest {
        method: BrokerHttpMethod::Get,
        url: url.into(),
        headers: vec![],
        body: vec![],
    }
}

fn http_broker(
    fixture: &Fixture,
    runtime: &tokio::runtime::Runtime,
    http: &Arc<FakeHttp>,
    grants: Vec<CapabilityGrant>,
) -> BrokerHost {
    let mut broker = fixture.broker(
        grants,
        ContextParts {
            http: Some(http.clone()),
            ..Default::default()
        },
    );
    broker.runtime = Some(runtime.handle().clone());
    broker
}

#[test]
fn http_requires_exact_host_network_and_data_egress_grants() {
    let fixture = Fixture::new();
    let runtime = runtime();
    let http = Arc::new(FakeHttp {
        status: 200,
        ..Default::default()
    });
    let host = "api.example.com";
    let mut network_only = http_broker(
        &fixture,
        &runtime,
        &http,
        vec![grant(C::Network, &[], &[host])],
    );
    assert_eq!(
        network_only.http(get("https://other.example.com/")),
        Err(BrokerError::CapabilityDenied(C::Network))
    );
    assert_eq!(
        network_only.take_fault(),
        Some(BrokerFault::CapabilityDenied(C::Network))
    );
    assert_eq!(
        network_only.http(get("http://api.example.com/")),
        Err(BrokerError::CapabilityDenied(C::Network))
    );
    assert_eq!(
        network_only.http(get("https://api.example.com/")),
        Err(BrokerError::CapabilityDenied(C::DataEgress))
    );
    assert!(http.requests.lock().unwrap().is_empty());

    let mut granted = http_broker(
        &fixture,
        &runtime,
        &http,
        vec![
            grant(C::Network, &[], &[host]),
            grant(C::DataEgress, &[], &[host]),
        ],
    );
    for refused in [
        "https://user:pass@api.example.com/",
        "https://api.example.com/#fragment",
    ] {
        assert_eq!(
            granted.http(get(refused)),
            Err(BrokerError::InvalidInput(
                "URL credentials/fragments refused".into()
            ))
        );
    }
    let response = granted.http(get("https://api.example.com/ping")).unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"pong");
    assert_eq!(response.headers[0].name, "content-type");
    assert_eq!(
        *http.requests.lock().unwrap(),
        ["https://api.example.com/ping"]
    );
    assert!(matches!(
        granted.http(get(&format!(
            "https://{host}/{}",
            "a".repeat(MAX_URL_BYTES)
        ))),
        Err(BrokerError::PayloadTooLarge { .. })
    ));
    assert_eq!(
        granted.take_fault(),
        Some(BrokerFault::Oversized("url".into()))
    );
}

#[test]
fn http_refuses_redirects_and_oversized_bodies() {
    let fixture = Fixture::new();
    let runtime = runtime();
    let grants = vec![
        grant(C::Network, &[], &["api.example.com"]),
        grant(C::DataEgress, &[], &["api.example.com"]),
    ];
    let redirect = Arc::new(FakeHttp {
        status: 302,
        ..Default::default()
    });
    let mut broker = http_broker(&fixture, &runtime, &redirect, grants.clone());
    assert_eq!(
        broker.http(get("https://api.example.com/")),
        Err(BrokerError::Http {
            status: Some(302),
            message: "redirect refused".into(),
        })
    );
    let oversized = Arc::new(FakeHttp {
        malformed: true,
        ..Default::default()
    });
    let mut broker = http_broker(&fixture, &runtime, &oversized, grants);
    assert_eq!(
        broker.http(get("https://api.example.com/")),
        Err(BrokerError::PayloadTooLarge {
            field: "body".into(),
            maximum: MAX_PAYLOAD_BYTES as u32,
        })
    );
    assert_eq!(
        broker.take_fault(),
        Some(BrokerFault::Oversized("body".into()))
    );
}

#[test]
fn plain_http_needs_an_explicit_origin_grant() {
    let fixture = Fixture::new();
    let runtime = runtime();
    let http = Arc::new(FakeHttp {
        status: 204,
        ..Default::default()
    });
    let origin = |capability| CapabilityGrant {
        capability,
        roots: vec![],
        hosts: vec!["http://localhost:8080".into()],
        allow_http: true,
    };
    let mut broker = http_broker(
        &fixture,
        &runtime,
        &http,
        vec![origin(C::Network), origin(C::DataEgress)],
    );
    assert_eq!(
        broker
            .http(get("http://localhost:8080/health"))
            .unwrap()
            .status,
        204
    );
    assert_eq!(
        broker.http(get("http://localhost:9090/health")),
        Err(BrokerError::CapabilityDenied(C::Network))
    );
}

#[derive(Debug)]
struct FakeHistory(Vec<Message>);

impl SessionHistory for FakeHistory {
    fn with_history(
        &self,
        _: &SessionId,
        visitor: &mut dyn FnMut(&[Message]),
    ) -> Result<(), RuntimeError> {
        visitor(&self.0);
        Ok(())
    }
}

fn texts(messages: &[Message]) -> Result<Vec<String>, BrokerError> {
    Ok(messages
        .iter()
        .map(|message| match message.content.first() {
            Some(agent_runtime_core::content::ContentPart::Text { text }) => text.clone(),
            _ => String::new(),
        })
        .collect())
}

#[test]
fn session_history_is_granted_bounded_and_returns_the_recent_suffix() {
    let fixture = Fixture::new();
    let history: Arc<dyn SessionHistory> = Arc::new(FakeHistory(
        (0..5).map(|i| Message::user(format!("m{i}"))).collect(),
    ));
    let parts = || ContextParts {
        history: Some(history.clone()),
        ..Default::default()
    };
    let mut denied = fixture.broker(vec![grant(C::HostRead, &[PLUGIN_DATA_ROOT], &[])], parts());
    assert_eq!(
        denied.session_history(2, texts),
        Err(BrokerError::CapabilityDenied(C::HostRead))
    );
    let mut broker = fixture.broker(
        vec![grant(C::HostRead, &[SESSION_HISTORY_ROOT], &[])],
        parts(),
    );
    for limit in [0, MAX_HISTORY_MESSAGES + 1] {
        assert_eq!(
            broker.session_history(limit, texts),
            Err(BrokerError::InvalidInput(
                "history limit must be 1..256".into()
            ))
        );
    }
    assert_eq!(broker.session_history(2, texts).unwrap(), ["m3", "m4"]);
    assert_eq!(broker.session_history(256, texts).unwrap().len(), 5);
    broker.session = None;
    assert_eq!(
        broker.session_history(1, texts),
        Err(BrokerError::Unavailable("session unavailable".into()))
    );
}

#[derive(Debug, Default)]
struct FakeModel {
    fail: bool,
    calls: Mutex<Vec<(String, u32)>>,
}

impl ModuleModel for FakeModel {
    fn complete(
        &self,
        request: ModuleModelRequest,
        invocation: ModuleModelInvocation,
    ) -> ModuleModelFuture<'_> {
        self.calls
            .lock()
            .unwrap()
            .push((invocation.module_id.clone(), invocation.sequence));
        let fail = self.fail;
        Box::pin(async move {
            if fail {
                return Err(RuntimeError::tool("provider down"));
            }
            Ok(ModuleModelResponse {
                text: format!("{} messages", request.messages.len()),
                finish_reason: "stop".into(),
                usage: UsageDelta::new()
                    .with(CounterKind::InputUncached, 10)
                    .with(CounterKind::Output, 3)
                    .with(CounterKind::WebSearchRequests, 1),
            })
        })
    }
}

fn invocation(turn: &str) -> InvocationContext {
    InvocationContext {
        session: SessionId::new("session"),
        turn: Some(TurnId::new(turn)),
        call_id: ToolCallId::new("call"),
        request: RequestId::new("request"),
        workspace: Arc::new(MemoryWorkspace::new("/workspace")),
        clock: Arc::new(SystemClock),
        cancel: Cancellation::new(),
        deadline: Deadline::never(),
        output_limit: 1000,
    }
}

fn completion(max_output_tokens: u32) -> BrokerCompletionRequest {
    BrokerCompletionRequest {
        system: Some("be brief".into()),
        messages: vec![BrokerCompletionMessage {
            role: BrokerRole::User,
            text: "hello".into(),
        }],
        max_output_tokens,
    }
}

fn model_broker(
    fixture: &Fixture,
    runtime: &tokio::runtime::Runtime,
    model: &Arc<FakeModel>,
    grants: Vec<CapabilityGrant>,
) -> BrokerHost {
    let mut broker = fixture.broker(
        grants,
        ContextParts {
            model: Some(model.clone()),
            ..Default::default()
        },
    );
    broker.runtime = Some(runtime.handle().clone());
    broker.tool_phase = true;
    broker.invocation = Some(invocation("turn-1"));
    broker
}

#[test]
fn completions_are_tool_phase_only_granted_and_never_fault() {
    let fixture = Fixture::new();
    let runtime = runtime();
    let model = Arc::new(FakeModel::default());
    let mut broker = model_broker(&fixture, &runtime, &model, vec![]);
    assert_eq!(
        broker.complete(completion(16)),
        Err(BrokerError::CapabilityDenied(C::Model))
    );
    let mut broker = model_broker(&fixture, &runtime, &model, vec![grant(C::Model, &[], &[])]);
    broker.tool_phase = false;
    assert_eq!(
        broker.complete(completion(16)),
        Err(BrokerError::NotAvailableInPhase)
    );
    broker.tool_phase = true;
    assert_eq!(
        broker.complete(completion(0)),
        Err(BrokerError::InvalidInput(
            "max output tokens must be positive".into()
        ))
    );
    assert_eq!(
        broker.complete(completion(BrokerLimits::MAX_MODEL_OUTPUT_TOKENS + 1)),
        Err(BrokerError::LimitReached("model output token limit".into()))
    );
    let mut many = completion(16);
    many.messages = (0..=MAX_COMPLETION_MESSAGES)
        .map(|_| BrokerCompletionMessage {
            role: BrokerRole::User,
            text: String::new(),
        })
        .collect();
    assert_eq!(
        broker.complete(many),
        Err(BrokerError::PayloadTooLarge {
            field: "messages".into(),
            maximum: MAX_COMPLETION_MESSAGES as u32,
        })
    );
    let mut huge = completion(16);
    huge.system = Some("x".repeat(MAX_PAYLOAD_BYTES + 1));
    assert!(matches!(
        broker.complete(huge),
        Err(BrokerError::PayloadTooLarge { field, .. }) if field == "completion input"
    ));
    assert!(broker.model_refused);
    assert_eq!(broker.take_fault(), None);
    assert!(model.calls.lock().unwrap().is_empty());
}

#[test]
fn completions_attribute_usage_and_enforce_the_per_turn_budget() {
    let fixture = Fixture::new();
    let runtime = runtime();
    let model = Arc::new(FakeModel::default());
    let mut broker = model_broker(&fixture, &runtime, &model, vec![grant(C::Model, &[], &[])]);
    let before = broker.deadline;
    let response = broker.complete(completion(64)).unwrap();
    assert!(broker.deadline >= before);
    assert_eq!(response.text, "1 messages");
    assert_eq!(response.finish_reason, "stop");
    assert_eq!(
        response.usage,
        [
            BrokerUsageCounter {
                kind: BrokerCounterKind::InputUncached,
                value: 10
            },
            BrokerUsageCounter {
                kind: BrokerCounterKind::Output,
                value: 3
            },
        ]
    );
    for _ in 1..BrokerLimits::MAX_MODEL_CALLS_PER_TURN {
        broker.complete(completion(64)).unwrap();
    }
    assert_eq!(
        broker.complete(completion(64)),
        Err(BrokerError::LimitReached(
            "model calls per turn limit".into()
        ))
    );
    assert_eq!(
        *model.calls.lock().unwrap(),
        (1..=4)
            .map(|sequence| ("plugin/module".to_owned(), sequence))
            .collect::<Vec<_>>()
    );
    // A new host turn resets the budget.
    broker.invocation = Some(invocation("turn-2"));
    broker.complete(completion(64)).unwrap();
    assert_eq!(broker.take_fault(), None);
}

#[test]
fn completion_failures_cancellation_and_narrowed_limits_are_recoverable() {
    let fixture = Fixture::new();
    let runtime = runtime();
    let failing = Arc::new(FakeModel {
        fail: true,
        ..Default::default()
    });
    let mut broker = model_broker(
        &fixture,
        &runtime,
        &failing,
        vec![grant(C::Model, &[], &[])],
    );
    assert_eq!(
        broker.complete(completion(16)),
        Err(BrokerError::Unavailable("model request failed".into()))
    );
    assert!(broker.model_refused);

    let model = Arc::new(FakeModel::default());
    let mut broker = model_broker(&fixture, &runtime, &model, vec![grant(C::Model, &[], &[])]);
    broker.limits.model_max_output_tokens = 32;
    assert_eq!(
        broker.complete(completion(33)),
        Err(BrokerError::LimitReached("model output token limit".into()))
    );
    let cancelled = invocation("turn-1");
    cancelled
        .cancel
        .cancel(agent_runtime_core::cancel::CancelReason::Host(
            "stop".into(),
        ));
    broker.invocation = Some(cancelled);
    assert_eq!(
        broker.complete(completion(16)),
        Err(BrokerError::Unavailable("model call cancelled".into()))
    );
    broker.invocation = None;
    assert_eq!(
        broker.complete(completion(16)),
        Err(BrokerError::NotAvailableInPhase)
    );
    assert!(model.calls.lock().unwrap().is_empty());
    assert_eq!(broker.take_fault(), None);
}
