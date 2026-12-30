//! A Chat Completions request must start with everything the previous one sent,
//! because such endpoints cache by exact prefix.

use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use super::{CONFIG, Fixture, json, serve_one_openai_delta, support};

#[test]
fn loading_a_tool_only_appends_to_a_chat_completions_request() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a provider listener");
    let address = listener.local_addr().expect("a provider address");
    let fixture = Fixture::with_config(&CONFIG.replace(
        "kind = \"fake\"",
        &format!(
            "kind = \"openai-compatible\"\nbase_url = \"http://{address}/v1\"\n\
             credential = \"env:ACME_API_KEY\""
        ),
    ));
    let server = thread::spawn(move || {
        let call = |id: &str, name: &str, arguments: serde_json::Value| {
            serde_json::json!({"tool_calls": [{"index": 0, "id": id, "type": "function",
                "function": {"name": name, "arguments": arguments.to_string()}}]})
        };
        [
            call(
                "load",
                "registry_activate",
                serde_json::json!({"ids": ["tool:get_goal"]}),
            ),
            call(
                "use",
                "registry_call",
                serde_json::json!({"id": "tool:get_goal", "arguments": {}}),
            ),
            serde_json::json!({"content": "Done."}),
        ]
        .map(|delta| {
            let request = serve_one_openai_delta(&listener, &delta.to_string());
            let start = request.windows(4).position(|b| b == b"\r\n\r\n").unwrap() + 4;
            serde_json::from_slice::<serde_json::Value>(&request[start..]).expect("a JSON request")
        })
    });
    let output = support::run_command(
        fixture.command().env("ACME_API_KEY", "fixture-key").args([
            "-p",
            "hello",
            "--output-format",
            "json",
        ]),
        support::Deadline::after(Duration::from_secs(30)),
    );
    assert!(output.status.success(), "{output:?}");
    let requests = server.join().expect("three provider requests");
    for pair in requests.windows(2) {
        let sent = pair[0]["messages"].as_array().unwrap();
        assert_eq!(pair[0]["tools"], pair[1]["tools"]);
        assert_eq!(&pair[1]["messages"].as_array().unwrap()[..sent.len()], sent);
    }
    let result = |index: usize| {
        requests[index]["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"]
            .to_string()
    };
    assert!(result(1).contains("input_schema"), "{}", result(1));
    assert!(
        !result(2).contains("not loaded") && !result(2).contains("not authorized"),
        "{}",
        result(2)
    );
}

#[test]
fn a_new_message_repeats_the_earlier_request_with_its_reasoning() {
    const THOUGHT: &str = " exact\n  thought ";
    let listener = TcpListener::bind("127.0.0.1:0").expect("a provider listener");
    let address = listener.local_addr().expect("a provider address");
    let fixture = Fixture::with_private_user_config(&CONFIG.replace(
        "kind = \"fake\"",
        &format!(
            "kind = \"openai-compatible\"\nbase_url = \"http://{address}/v1\"\n\
             credential = \"env:ACME_API_KEY\""
        ),
    ));
    let server = thread::spawn(move || {
        let delta = serde_json::json!({"reasoning_content": THOUGHT, "content": "First answer."});
        [(); 2].map(|()| {
            let request = serve_one_openai_delta(&listener, &delta.to_string());
            let start = request.windows(4).position(|b| b == b"\r\n\r\n").unwrap() + 4;
            serde_json::from_slice::<serde_json::Value>(&request[start..]).expect("a JSON request")
        })
    });
    let run = |arguments: &[&str]| {
        let output = support::run_command(
            fixture
                .command()
                .env("ACME_API_KEY", "fixture-key")
                .args(arguments)
                .args(["--output-format", "json"]),
            support::Deadline::after(Duration::from_secs(30)),
        );
        assert!(output.status.success(), "{output:?}");
        json(&output)
    };
    let first = run(&["-p", "hello"]);
    run(&[
        "-p",
        "again",
        "--resume",
        first["session_id"].as_str().unwrap(),
    ]);
    let [first, second] = server.join().expect("two provider requests");
    let sent = first["messages"].as_array().unwrap();
    let repeated = second["messages"].as_array().unwrap();
    assert_eq!(
        &repeated[..sent.len()],
        sent,
        "a new message must only append"
    );
    assert_eq!(repeated[sent.len()]["reasoning_content"], THOUGHT);
    assert_eq!(first["tools"], second["tools"]);
}

#[test]
fn spent_plan_is_skipped_across_processes_and_explicit_success_clears_it() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let fixture = Fixture::with_config(&format!(r#"fallback_profile = "sol"
{}
[profiles.sol]
provider = "backup"
model = "second"
[providers.backup]
kind = "fake"
[models."backup/second"]
context_tokens = 128000
max_input_tokens = 124000
max_output_tokens = 4096
"#, CONFIG.replace("kind = \"fake\"", &format!("kind = \"openai-compatible\"\nbase_url = \"http://{address}/v1\"\ncredential = \"env:ACME_API_KEY\""))));
    let state = fixture.home.path().join(".smith");
    std::fs::create_dir_all(&state).unwrap();
    let until = smith_client::time_display::now_ms() + 60_000;
    std::fs::write(state.join("accounts.json"), serde_json::json!({"plans":[{"provider":"local", "login":"env:ACME_API_KEY", "until_ms":until}]}).to_string()).unwrap();
    let run = |args: &[&str]| {
        let output = support::run_command(
            fixture
                .command()
                .env("ACME_API_KEY", "fixture-key")
                .args(["-p", "hello", "--output-format", "json"])
                .args(args),
            support::Deadline::after(Duration::from_secs(12)),
        );
        assert!(output.status.success(), "{output:?}");
        (json(&output), String::from_utf8(output.stderr).unwrap())
    };
    let (first, notice) = run(&[]);
    let session = first["session_id"].as_str().unwrap();
    let time = smith_client::time_display::local_timestamp(until);
    assert!(
        notice.contains(&format!(
            "local is used up until {}. Continuing with sol.",
            &time[11..16]
        )),
        "{notice}"
    );
    assert!(!notice.contains("model fallback:"), "{notice}");
    let (_, notice) = run(&["--resume", session]);
    assert!(
        !notice.contains("used up") && !notice.contains("model fallback:"),
        "{notice}"
    );
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    listener.set_nonblocking(false).unwrap();
    let server = thread::spawn(move || serve_one_openai_delta(&listener, r#"{"content":"back"}"#));
    run(&["--resume", session, "--model", "example-model"]);
    assert!(server.join().unwrap().starts_with(b"POST "));
    assert!(
        !std::fs::read_to_string(state.join("accounts.json"))
            .unwrap()
            .contains("env:ACME_API_KEY")
    );
}

#[cfg(unix)]
const SHARED_FALLBACK: &str = r#"
default_profile = "flash"
fallback_profile = "sol"
[profiles.flash]
provider = "local"
model = "example-model"
[providers.local]
kind = "fake"
[models."local/example-model"]
max_output_tokens = 4096
default_context_window = "60k"
[models."local/example-model".context_windows."60k"]
context_tokens = 60000
[profiles.sol]
provider = "chatgpt"
model = "gpt-6.1-sol"
[providers.chatgpt]
kind = "fake"
[models."chatgpt/gpt-6.1-sol"]
context_tokens = 872000
max_input_tokens = 828400
max_output_tokens = 128000
"#;

#[cfg(unix)]
#[test]
fn shared_fallback_flat_limit_ignores_the_primary_window() {
    let output = Fixture::with_private_user_config(SHARED_FALLBACK)
        .command()
        .args(["-p", "hi", "--profile", "flash", "--context-window", "60k"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("fallback_profile"),
        "{output:?}"
    );
}

#[cfg(unix)]
#[test]
fn shared_fallback_unavailable_warns_once_without_blocking_startup() {
    for (config, reason) in [
        (
            SHARED_FALLBACK.replace(
                "fallback_profile = \"sol\"",
                "fallback_profile = \"missing\"",
            ),
            "missing",
        ),
        (
            SHARED_FALLBACK.replace(
                "[profiles.sol]",
                "[profiles.sol]\ncontext_window = \"wrong\"",
            ),
            "wrong",
        ),
    ] {
        let output = Fixture::with_private_user_config(&config)
            .command()
            .args(["-p", "hi", "--profile", "flash", "--output-format", "json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(json(&output)["output"].is_string());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(stderr.matches("fallback_profile").count(), 1, "{stderr}");
        assert!(
            stderr
                .lines()
                .any(|line| line.contains("warning") && line.contains(reason)),
            "{stderr}"
        );
    }
}
