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
