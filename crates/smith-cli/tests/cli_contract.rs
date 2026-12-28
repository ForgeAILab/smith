//! Black-box contracts for the installed `smith` process.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output};
use std::thread;
use std::time::Duration;

const CONFIG: &str = r#"
default_profile = "dev"

[profiles.dev]
provider = "local"
model = "example-model"

[providers.local]
kind = "fake"

[models."local/example-model"]
context_tokens = 128000
max_input_tokens = 124000
max_output_tokens = 4096
"#;

pub(crate) struct Fixture {
    home: tempfile::TempDir,
    project: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self::with_config(CONFIG)
    }

    fn with_config(config: &str) -> Self {
        let home = tempfile::tempdir().expect("a home");
        let project = tempfile::tempdir().expect("a project");
        let config_dir = project.path().join(".smith");
        std::fs::create_dir_all(&config_dir).expect("a config directory");
        std::fs::write(config_dir.join("config.toml"), config).expect("a config");
        Self { home, project }
    }

    #[cfg(unix)]
    fn with_private_user_config(config: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;

        let fixture = Self::unconfigured();
        let config_dir = fixture.home.path().join(".smith");
        std::fs::create_dir_all(&config_dir).expect("a user config directory");
        let path = config_dir.join("config.toml");
        std::fs::write(&path, config).expect("a user config");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .expect("an owner-only user config");
        fixture
    }

    fn unconfigured() -> Self {
        Self {
            home: tempfile::tempdir().expect("a home"),
            project: tempfile::tempdir().expect("a project"),
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_smith"));
        command
            .current_dir(self.project.path())
            .env_clear()
            // Keep child temporary files within the test runner's selected root.
            .env("TMPDIR", std::env::temp_dir())
            .env("HOME", self.home.path());
        command
    }

    fn assert_workspace_stderr(&self, output: &Output) {
        let project = self.project.path().canonicalize().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            format!("smith: workspace: {}\n", project.display())
        );
    }

    fn run(&self, args: &[&str]) -> Output {
        support::run_command(
            self.command().args(args),
            support::Deadline::after(Duration::from_secs(30)),
        )
    }
}

fn json(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "stdout was not JSON: {error}\n{}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

#[test]
fn workspace_explanation_needs_no_model_and_distinguishes_dot_from_discovery() {
    let fixture = Fixture::unconfigured();
    let repo = fixture.project.path().canonicalize().unwrap();
    let nested = repo.join("src");
    std::fs::create_dir(&nested).unwrap();
    std::fs::create_dir(repo.join(".smith")).unwrap();
    std::fs::create_dir(repo.join(".git")).unwrap();
    for (args, root, rule) in [
        (vec![], &repo, ".smith"),
        (vec!["--project", "."], &nested, "--project"),
    ] {
        let output = support::run_command(
            fixture
                .command()
                .current_dir(&nested)
                .args(["config", "explain", "workspace"])
                .args(args),
            support::Deadline::after(Duration::from_secs(10)),
        );
        assert!(output.status.success(), "{output:?}");
        let explanation = String::from_utf8(output.stdout).unwrap();
        assert!(
            explanation
                .lines()
                .any(|line| line == format!("workspace = {}", root.display()))
        );
        assert!(explanation.contains(rule), "{explanation}");
    }
}

#[cfg(unix)]
#[test]
fn explicit_symlink_ignores_parent_config_and_keeps_resume_in_the_named_project() {
    let fixture = Fixture::with_private_user_config(CONFIG);
    let outer = fixture.project.path();
    let copy = outer.join("copy");
    std::fs::create_dir(&copy).unwrap();
    std::os::unix::fs::symlink(&copy, outer.join("link")).unwrap();
    std::fs::create_dir(outer.join(".smith")).unwrap();
    std::fs::write(outer.join(".smith/config.toml"), "invalid parent config").unwrap();
    let explained = fixture.run(&["config", "explain", "workspace", "--project", "link"]);
    assert!(explained.status.success(), "{explained:?}");
    let explanation = String::from_utf8(explained.stdout).unwrap();
    let root = copy.canonicalize().unwrap();
    assert!(explanation.contains(root.to_str().unwrap()) && explanation.contains("--project"));
    let first = fixture.run(&[
        "--project",
        "link",
        "-p",
        "hello",
        "--output-format",
        "json",
    ]);
    assert!(first.status.success(), "{first:?}");
    let result = json(&first);
    assert_eq!(result["workspace"], serde_json::json!(root));
    let session = result["session_id"].as_str().unwrap();
    let resume = fixture.run(&[
        "--project",
        "copy",
        "--resume",
        session,
        "-p",
        "again",
        "--output-format",
        "json",
    ]);
    assert!(resume.status.success(), "{resume:?}");
    assert_eq!(json(&resume)["session_id"], session);
    assert_eq!(json(&resume)["workspace"], result["workspace"]);
}

#[test]
fn invalid_project_fails_before_a_provider_or_session_can_start() {
    let fixture = Fixture::new();
    std::fs::write(fixture.project.path().join("file"), "not a directory").unwrap();
    for path in ["missing", "file"] {
        let output = fixture.run(&["-p", "hello", "--project", path, "--output-format", "json"]);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(
            diagnostic.contains("--project") && diagnostic.contains(path),
            "{diagnostic}"
        );
        assert!(!fixture.home.path().join(".smith/sessions").exists());
    }
}

fn serve_one_openai_request(listener: TcpListener) -> Vec<u8> {
    serve_one_openai_delta(&listener, r#"{"content":"Hello from the endpoint."}"#)
}

/// Answers one completion with a single `delta` and returns the raw request.
fn serve_one_openai_delta(listener: &TcpListener, delta: &str) -> Vec<u8> {
    loop {
        let (mut stream, _) = listener.accept().expect("one provider request");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("a read timeout");
        let mut request = Vec::new();
        let mut buffer = [0_u8; 4096];
        let header_end = loop {
            let read = stream.read(&mut buffer).expect("request bytes");
            assert!(read > 0, "request ended before its headers");
            request.extend_from_slice(&buffer[..read]);
            if let Some(index) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                break index + 4;
            }
        };
        let headers = String::from_utf8_lossy(&request[..header_end]);
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().expect("content length"))
            })
            .unwrap_or(0);
        while request.len() < header_end + content_length {
            let read = stream.read(&mut buffer).expect("request body");
            assert!(read > 0, "request body ended early");
            request.extend_from_slice(&buffer[..read]);
        }

        // User-owned providers now refresh metadata in the background. Discovery
        // may arrive before the serving request; it must not consume the fixture's
        // one completion response or make this credential contract depend on timing.
        if request.starts_with(b"GET /v1/models ") {
            let body = r#"{"data":[{"id":"test-model"}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
             content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream
                .write_all(response.as_bytes())
                .expect("model discovery response");
            continue;
        }

        let body = format!(
            "data: {{\"choices\":[{{\"delta\":{delta}}}]}}\n\n{}",
            concat!(
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],",
                "\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":5,",
                "\"prompt_tokens_details\":{\"cached_tokens\":3}}}\n\n",
                "data: [DONE]\n\n",
            )
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream
            .write_all(response.as_bytes())
            .expect("provider response");
        return request;
    }
}

#[test]
fn json_mode_runs_through_config_and_returns_a_resumable_identity() {
    let fixture = Fixture::new();
    let first = fixture.run(&["-p", "hello", "--output-format", "json"]);
    assert!(
        first.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    fixture.assert_workspace_stderr(&first);
    let result = json(&first);
    assert_eq!(result["schema_version"], 3);
    assert_eq!(result["type"], "result");
    assert_eq!(result["status"], "ok");
    assert_eq!(result["provider"], "local");
    assert_eq!(result["model"], "example-model");
    let activated = result["lifecycle"]["activation"]["capabilities"]
        .as_array()
        .expect("a frozen activation projection");
    assert!(!activated.is_empty());
    // The core tools and `write_todos` are pinned from the first request;
    // anything else still arrives only by discovery.
    let activated = activated
        .iter()
        .filter_map(|id| id.as_str())
        .collect::<Vec<_>>();
    for core in ["edit", "shell", "read"] {
        assert!(
            activated.iter().any(|id| id.ends_with(core)),
            "{core} is not active: {activated:?}"
        );
    }
    assert!(
        activated.iter().any(|id| id.contains("write_todos")),
        "{activated:?}"
    );
    assert!(
        result["output"]
            .as_str()
            .is_some_and(|text| text.contains("deterministic fake provider"))
    );
    let session = result["session_id"].as_str().expect("a session id");

    let listed = fixture.run(&["sessions", "list"]);
    assert!(listed.status.success());
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains(session),
        "session was not listed"
    );

    let resumed = fixture.run(&[
        "-p",
        "again",
        "--resume",
        session,
        "--output-format",
        "json",
    ]);
    assert!(
        resumed.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    assert_eq!(json(&resumed)["session_id"], session);
}

#[cfg(unix)]
#[test]
fn command_jsonl_provider_runs_a_headless_turn_through_the_normal_host() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::unconfigured();
    let executable = fixture.project.path().join("command-bridge.sh");
    let process_log = fixture.project.path().join("command-processes.log");
    let script = r#"#!/bin/sh
log=$1
shift
printf '%s\n' "$1" >> "$log"
if [ "$1" = "--smith-provider-probe" ]; then
  printf '%s\n' "{\"protocol\":\"smith-command-provider\",\"schema_version\":1,\"model\":\"$2\",\"implementation\":\"cli-fixture\",\"implementation_version\":\"1.0.0\"}"
  exit 0
fi
if [ "$1" = "--smith-provider-attempt" ]; then
  IFS= read -r request
  printf '%s\n' '{"protocol":"smith-command-provider","schema_version":1,"type":"text_delta","text":"Hello from the command bridge."}'
  printf '%s\n' '{"protocol":"smith-command-provider","schema_version":1,"type":"usage","input_tokens":12,"output_tokens":6}'
  printf '%s\n' '{"protocol":"smith-command-provider","schema_version":1,"type":"finish","reason":"stop"}'
  exit 0
fi
exit 2
"#;
    std::fs::write(&executable, script).expect("a command bridge fixture");
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))
        .expect("an executable bridge fixture");

    let user_dir = fixture.home.path().join(".smith");
    std::fs::create_dir_all(&user_dir).expect("a user config directory");
    let config = format!(
        r#"
default_profile = "local"

[profiles.local]
provider = "bridge"
model = "local-model"

[providers.bridge]
kind = "command-jsonl"

[providers.bridge.command]
executable = {executable:?}
args = [{process_log:?}]
cwd = "workspace"

[models."bridge/local-model"]
context_tokens = 32768
max_input_tokens = 28672
max_output_tokens = 4096
"#,
        executable = executable.display().to_string(),
        process_log = process_log.display().to_string(),
    );
    let config_path = user_dir.join("config.toml");
    std::fs::write(&config_path, config).expect("a command-provider user config");
    std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o600))
        .expect("an owner-only user config");

    let invalid = fixture.run(&[
        "-p",
        "hello",
        "--project",
        "missing",
        "--output-format",
        "json",
    ]);
    assert!(!invalid.status.success() && invalid.stdout.is_empty());
    assert!(
        !process_log.exists(),
        "invalid project triggered a provider probe"
    );

    let output = fixture.run(&["-p", "hello", "--output-format", "json"]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let result = json(&output);
    assert_eq!(result["status"], "ok");
    assert_eq!(result["provider"], "bridge");
    assert_eq!(result["model"], "local-model");
    assert_eq!(result["output"], "Hello from the command bridge.");
    assert_eq!(result["usage"]["current_turn"]["input_uncached"], 12);
    assert_eq!(result["usage"]["current_turn"]["output"], 6);
    assert_eq!(
        std::fs::read_to_string(process_log).expect("process log"),
        "--smith-provider-probe\n--smith-provider-attempt\n",
        "preflight and the visible attempt each use one fresh process"
    );
}

#[test]
fn unconfigured_headless_and_non_tty_setup_refuse_without_writing_user_state() {
    let fixture = Fixture::unconfigured();
    let headless = fixture.run(&["-p", "hello", "--output-format", "json"]);
    assert!(!headless.status.success());
    assert!(headless.stdout.is_empty());
    let diagnostic = String::from_utf8_lossy(&headless.stderr);
    assert!(
        diagnostic.contains("no configured provider/model"),
        "{diagnostic}"
    );
    assert!(diagnostic.contains("smith setup"), "{diagnostic}");
    assert!(
        !fixture.home.path().join(".smith").exists(),
        "headless refusal mutated user state"
    );

    let accounts = fixture.run(&["setup", "account"]);
    assert!(accounts.status.success());
    assert!(accounts.stderr.is_empty());
    assert!(accounts.stdout.starts_with(b"No ChatGPT login configured"));
    assert!(!fixture.home.path().join(".smith").exists());

    let setup = fixture.run(&["setup"]);
    assert!(!setup.status.success());
    assert!(setup.stdout.is_empty());
    let diagnostic = String::from_utf8_lossy(&setup.stderr);
    assert!(diagnostic.contains("interactive terminal"), "{diagnostic}");
    assert!(
        !fixture.home.path().join(".smith").exists(),
        "non-TTY setup mutated user state"
    );
}

#[test]
fn help_at_every_command_level_prints_usage_without_startup() {
    let fixture = Fixture::unconfigured();
    for path in [
        &[][..],
        &["setup"][..],
        &["setup", "add-provider"][..],
        &["setup", "add-model"][..],
        &["setup", "credential"][..],
        &["setup", "checkpoint-key"][..],
        &["config"][..],
        &["config", "explain"][..],
        &["config", "explain", "model"][..],
        &["sessions"][..],
        &["sessions", "list"][..],
        &["plugin"][..],
        &["plugin", "add"][..],
        &["plugin", "list"][..],
        &["plugin", "update"][..],
        &["plugin", "remove"][..],
        &["plugin", "marketplace"][..],
        &["plugin", "marketplace", "add"][..],
        &["plugin", "marketplace", "list"][..],
        &["plugin", "marketplace", "update"][..],
        &["plugin", "marketplace", "remove"][..],
    ] {
        for help in ["help", "-h", "--help"] {
            let args = path.iter().copied().chain([help]).collect::<Vec<_>>();
            let output = fixture.run(&args);
            assert_eq!(output.status.code(), Some(0), "{args:?}: {output:?}");
            assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
            let text = String::from_utf8(output.stdout).expect("UTF-8 help");
            assert!(text.contains("USAGE:"), "{args:?}: {text}");
            if !path.is_empty() {
                let command_path = if path == ["config", "explain", "model"] {
                    &path[..2]
                } else {
                    path
                };
                assert!(
                    text.contains(&format!("smith {}", command_path.join(" "))),
                    "{args:?}: {text}"
                );
            }
            if path.first() == Some(&"setup") {
                assert!(text.contains("SETUP OPTIONS:"), "{text}");
                assert!(text.contains("--no-color"), "{text}");
                assert!(text.contains("--no-motion"), "{text}");
            }
            assert!(!text.contains('\u{1b}'), "help entered the terminal");
        }
    }
    assert!(
        !fixture.home.path().join(".smith").exists(),
        "help created user state"
    );
}

#[test]
fn parse_errors_name_the_argument_and_print_one_help_hint() {
    let fixture = Fixture::unconfigured();
    for (args, argument) in [
        (vec!["--bogus"], "--bogus"),
        (vec!["sesions", "list"], "sesions"),
        (vec!["setup", "--bogus"], "--bogus"),
        (vec!["setup", "misspelled"], "misspelled"),
        (vec!["config", "misspelled"], "misspelled"),
        (vec!["sessions", "misspelled"], "misspelled"),
        (vec!["config", "explain", "model", "--bogus"], "--bogus"),
        (vec!["sessions", "list", "--bogus"], "--bogus"),
    ] {
        let output = fixture.run(&args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        let diagnostic = String::from_utf8(output.stderr).expect("UTF-8 diagnostic");
        assert_eq!(diagnostic.matches(argument).count(), 1, "{diagnostic}");
        assert_eq!(
            diagnostic.matches("smith --help").count(),
            1,
            "{diagnostic}"
        );
        assert_eq!(diagnostic.lines().count(), 2, "{diagnostic}");
    }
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
fn configured_interactive_launch_without_a_terminal_refuses_before_provider_or_session_work() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a provider listener");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let address = listener.local_addr().expect("a provider address");
    let config = CONFIG.replace(
        "kind = \"fake\"",
        &format!(
            "kind = \"openai-compatible\"\nbase_url = \"http://{address}/v1\"\n\
             credential = \"env:ACME_API_KEY\""
        ),
    );
    let fixture = Fixture::with_config(&config);
    let mut child = support::Process::spawn(
        fixture.command().env("ACME_API_KEY", "fixture-key"),
        support::Deadline::after(Duration::from_secs(30)),
    );
    if let Err(error) = child.write_stdin(b"hi\n", "interactive input") {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
    }
    child.close_stdin();
    let output = child.finish(None);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let diagnostic = String::from_utf8(output.stderr).expect("UTF-8 diagnostic");
    for text in [
        "interactive surface",
        "terminal",
        "smith -p -",
        "standard input",
        "smith -p <PROMPT>",
    ] {
        assert!(diagnostic.contains(text), "{diagnostic}");
    }
    assert!(!diagnostic.contains('\u{1b}'), "{diagnostic}");
    assert!(!diagnostic.contains("alternate screen"), "{diagnostic}");
    assert!(
        !fixture.home.path().join(".smith").exists(),
        "refusal created user state"
    );
    assert_eq!(
        listener.accept().expect_err("no provider request").kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn bare_resume_refuses_headless_and_piped_use_with_a_session_list_hint() {
    let fixture = Fixture::new();
    for args in [
        &["--resume", "-p", "hello"][..],
        &["--resume", "--no-color"][..],
    ] {
        let output = fixture.run(args);
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains("smith sessions list"), "{diagnostic}");
        assert!(diagnostic.contains("--resume <SESSION_ID>"), "{diagnostic}");
    }
}

#[test]
fn session_list_prints_bounded_local_picker_metadata() {
    let fixture = Fixture::new();
    let run = fixture.run(&["-p", "distinguish this session", "--output-format", "json"]);
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let listed = fixture.run(&["sessions", "list"]);
    assert!(listed.status.success());
    let text = String::from_utf8(listed.stdout).expect("UTF-8 listing");
    let columns = text.trim_end().split('\t').collect::<Vec<_>>();
    assert_eq!(columns.len(), 5, "{text}");
    assert_eq!(columns[2], "1", "{text}");
    assert_eq!(columns[3], "local/example-model", "{text}");
    assert!(columns[4].contains("distinguish this session"), "{text}");
}

#[test]
fn stream_json_is_json_lines_with_a_terminal_result_after_shutdown() {
    let fixture = Fixture::new();
    let output = fixture.run(&["-p", "hello", "--output-format", "stream-json"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lines: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .expect("UTF-8 stdout")
        .lines()
        .map(|line| serde_json::from_str(line).expect("one JSON value per line"))
        .collect();
    assert!(lines.len() > 3, "too few events: {lines:?}");
    assert_eq!(lines.last().expect("a result")["type"], "result");
    assert_eq!(lines.last().expect("a result")["status"], "ok");
    let streamed = &lines[..lines.len() - 1];
    assert!(
        streamed.iter().all(|line| matches!(
            line["type"].as_str(),
            Some("runtime_event" | "cache_controller")
        )),
        "stream contained an undocumented envelope: {streamed:?}"
    );
    let controller_positions = streamed
        .iter()
        .enumerate()
        .filter_map(|(position, line)| (line["type"] == "cache_controller").then_some(position))
        .collect::<Vec<_>>();
    assert_eq!(controller_positions.len(), 1, "{streamed:?}");
    let terminal_result = lines.last().expect("a result");
    let controller_envelope = &streamed[controller_positions[0]];
    assert!(
        controller_envelope["controller"].is_object(),
        "controller envelope omitted its bounded projection"
    );
    assert_eq!(
        controller_envelope["controller"], terminal_result["cache"]["controller"],
        "stream controller and terminal cache projection diverged"
    );
    let shutdown_position = streamed
        .iter()
        .position(|line| line["event"]["payload"]["event"] == "session_shutdown")
        .expect("stream omitted ordered shutdown");
    assert!(
        shutdown_position < controller_positions[0],
        "final controller must be captured after shutdown drains: {streamed:?}"
    );
}

#[test]
fn stdin_prompt_keeps_machine_stdout_clean() {
    let fixture = Fixture::new();
    let mut child = support::Process::spawn(
        fixture
            .command()
            .args(["-p", "-", "--output-format", "json"]),
        support::Deadline::after(Duration::from_secs(30)),
    );
    child
        .write_stdin(b"hello from stdin", "stdin prompt")
        .expect("prompt written");
    child.close_stdin();
    let output = child.finish(None);
    assert!(output.status.success());
    fixture.assert_workspace_stderr(&output);
    assert_eq!(json(&output)["status"], "ok");
    assert!(!output.stdout.contains(&0x1b), "stdout contained ANSI");
}

#[test]
fn config_explain_reports_the_selected_profile_source() {
    let fixture = Fixture::new();
    let output = fixture.run(&["config", "explain", "model"]);
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).expect("text output");
    assert!(text.contains("model = example-model"), "{text}");
    assert!(text.contains("selected profile"), "{text}");
}

/// A compatible binding with advertised effort choices and no credential.
const LADDER_CONFIG: &str = r#"
default_profile = "dev"

[profiles.dev]
provider = "remote"
model = "example-model"

[providers.remote]
kind = "openai-compatible"
base_url = "http://127.0.0.1:1/v1"
credential = "env:SMITH_TEST_KEY_THAT_DOES_NOT_EXIST"

[models."remote/example-model"]
context_tokens = 128000
max_input_tokens = 124000
max_output_tokens = 4096

[models."remote/example-model".reasoning]
toggle = true
efforts = ["low", "medium", "high"]
dialect = "openai-effort"
"#;

#[test]
fn help_lists_the_effort_flag() {
    let fixture = Fixture::new();
    let output = fixture.run(&["--help"]);
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).expect("text help");
    assert!(text.contains("--effort <NAME>"), "{text}");
}

#[test]
fn models_without_reasoning_metadata_refuse_an_invocation_effort() {
    let fixed = Fixture::new();
    let refused = fixed.run(&["-p", "hello", "--effort", "low", "--output-format", "json"]);
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(
        stderr.contains("missing reasoning control metadata"),
        "{stderr}"
    );
    assert!(stderr.contains("command-line flag `--effort`"), "{stderr}");
}

/// A live local endpoint whose model advertises an exact effort ladder and
/// whose profile already pins one of its rungs.
fn effort_ladder_config(address: std::net::SocketAddr) -> String {
    format!(
        r#"
default_profile = "prod"

[profiles.prod]
provider = "remote"
model = "test-model"

[profiles.prod.reasoning]
effort = "low"

[providers.remote]
kind = "openai-compatible"
base_url = "http://{address}/v1"
credential = "env:ACME_API_KEY"

[models."remote/test-model"]
context_tokens = 128000
max_input_tokens = 124000
max_output_tokens = 4096

[models."remote/test-model".reasoning]
toggle = true
efforts = ["low", "medium", "high"]
dialect = "openai-effort"
"#
    )
}

#[test]
fn an_invocation_effort_reaches_the_compatible_endpoint_even_if_unadvertised() {
    for effort in ["high", "ludicrous"] {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a listener");
        let address = listener.local_addr().expect("a listener address");
        let server = thread::spawn(move || serve_one_openai_request(listener));
        let fixture = Fixture::with_config(&effort_ladder_config(address));

        let output = support::run_command(
            fixture
                .command()
                .args([
                    "-p",
                    "hello",
                    "--profile",
                    "prod",
                    "--effort",
                    effort,
                    "--output-format",
                    "json",
                ])
                .env("ACME_API_KEY", "sk-effort-contract"),
            support::Deadline::after(Duration::from_secs(30)),
        );
        let request =
            String::from_utf8_lossy(&server.join().expect("provider server")).into_owned();

        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result = json(&output);
        assert_eq!(result["reasoning"]["effort"], effort);
        assert_eq!(
            result["reasoning"]["source"],
            "command-line flag `--effort`"
        );
        assert!(
            request.contains(&format!(r#""reasoning_effort":"{effort}""#)),
            "{request}"
        );
        // Everything else the profile pins is still the profile's.
        assert_eq!(result["provider"], "remote");
        assert_eq!(result["model"], "test-model");
    }
}

#[test]
fn without_the_flag_the_profiles_effort_is_unchanged() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a listener");
    let address = listener.local_addr().expect("a listener address");
    let server = thread::spawn(move || serve_one_openai_request(listener));
    let fixture = Fixture::with_config(&effort_ladder_config(address));

    let output = support::run_command(
        fixture
            .command()
            .args(["-p", "hello", "--output-format", "json"])
            .env("ACME_API_KEY", "sk-effort-contract"),
        support::Deadline::after(Duration::from_secs(30)),
    );
    let request = String::from_utf8_lossy(&server.join().expect("provider server")).into_owned();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result = json(&output);
    assert_eq!(result["reasoning"]["effort"], "low");
    assert_eq!(result["reasoning"]["source"], "profile");
    assert!(request.contains(r#""reasoning_effort":"low""#), "{request}");
}

#[test]
fn config_explain_names_the_flag_that_supplied_an_effort() {
    let fixture = Fixture::with_config(LADDER_CONFIG);
    let explained = fixture.run(&["config", "explain", "reasoning.effort", "--effort", "high"]);
    assert!(
        explained.status.success(),
        "{}",
        String::from_utf8_lossy(&explained.stderr)
    );
    let text = String::from_utf8(explained.stdout).expect("text output");
    assert!(text.contains("reasoning.effort = high"), "{text}");
    assert!(
        text.contains("source: command-line flag `--effort`"),
        "{text}"
    );
}

#[test]
fn interactive_startup_failure_happens_before_any_terminal_escape() {
    let fixture = Fixture::with_config(
        r#"
[providers.local]
kind = "fake"
"#,
    );
    let output = fixture.run(&[]);

    assert!(!output.status.success());
    assert!(output.stdout.is_empty(), "startup wrote to terminal stdout");
    assert!(!output.stderr.contains(&0x1b), "stderr contained ANSI");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("`provider` is not set"),
        "unexpected diagnostic: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn repository_approval_cannot_self_authorize_but_an_explicit_flag_can() {
    let fixture = Fixture::with_config(&format!("{CONFIG}\n[approval]\nmode = \"allow-all\"\n"));

    let refused = fixture.run(&["-p", "hello", "--output-format", "json"]);
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("cannot grant tool execution authority"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    let explicit = fixture.run(&[
        "-p",
        "hello",
        "--approval",
        "allow-all",
        "--output-format",
        "json",
    ]);
    assert!(
        explicit.status.success(),
        "{}",
        String::from_utf8_lossy(&explicit.stderr)
    );
    assert_eq!(json(&explicit)["status"], "ok");

    let yolo = fixture.run(&["-p", "hello", "--yolo", "--output-format", "json"]);
    assert!(
        yolo.status.success(),
        "{}",
        String::from_utf8_lossy(&yolo.stderr)
    );
    assert_eq!(json(&yolo)["status"], "ok");

    let auto = Fixture::with_config(&format!(
        "{CONFIG}\n[approval]\nauto_approve = [\"edit\"]\n"
    ));
    let refused = auto.run(&["-p", "hello", "--output-format", "json"]);
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty(), "preflight wrote machine output");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("[[approval.auto]]"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        !auto.home.path().join(".smith/sessions").exists(),
        "legacy authority failure created session state"
    );
}

#[test]
fn yolo_does_not_widen_a_read_only_plan_profile() {
    let fixture = Fixture::with_config(&format!(
        "{CONFIG}\n[profiles.plan]\nextends = \"dev\"\nposture = \"plan\"\nuse = [\"main\"]\n"
    ));

    let output = fixture.run(&[
        "-p",
        "Edit denied-proof.txt, then run a shell command",
        "--profile",
        "plan",
        "--yolo",
        "--output-format",
        "json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let activated = json(&output)["lifecycle"]["activation"]["capabilities"]
        .as_array()
        .expect("a frozen activation projection")
        .clone();
    assert!(activated.iter().all(|id| {
        id.as_str().is_some_and(|id| {
            !id.contains("edit") && !id.contains("shell") && !id.contains("write_todos")
        })
    }));
    assert!(!fixture.project.path().join("denied-proof.txt").exists());
}

#[test]
fn repository_configuration_cannot_redirect_user_session_state() {
    let outside = tempfile::tempdir().expect("an unrelated directory");
    let target = outside.path().join("repo-selected-sessions");
    let fixture = Fixture::with_config(&format!(
        "{CONFIG}\n[persistence]\nsessions_dir = {:?}\n",
        target.to_string_lossy()
    ));

    let output = fixture.run(&["-p", "hello", "--output-format", "json"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        !target.exists(),
        "repository-selected state path was created"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("user-scoped persistence"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let listed = fixture.run(&["sessions", "list"]);
    assert!(!listed.status.success());
    assert!(listed.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&listed.stderr).contains("user-scoped persistence"),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    assert!(
        !target.exists(),
        "listing created or read repository-selected session state"
    );
}

#[test]
fn user_configuration_may_choose_its_session_directory() {
    let fixture = Fixture::new();
    let target = fixture.home.path().join("private-smith-sessions");
    let user_dir = fixture.home.path().join(".smith");
    std::fs::create_dir_all(&user_dir).expect("a user config directory");
    std::fs::write(
        user_dir.join("config.toml"),
        format!(
            "[persistence]\nsessions_dir = {:?}\n",
            target.to_string_lossy()
        ),
    )
    .expect("a user config");

    let output = fixture.run(&["-p", "hello", "--output-format", "json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(target.is_dir(), "user-selected session directory missing");
}

#[test]
fn production_openai_compatible_stream_reaches_the_cli_with_usage_and_no_key_leak() {
    const KEY: &str = "sk-live-cli-contract-secret";
    let listener = TcpListener::bind("127.0.0.1:0").expect("a listener");
    let address = listener.local_addr().expect("a listener address");
    let server = thread::spawn(move || serve_one_openai_request(listener));
    let config = format!(
        r#"
default_profile = "prod"

[profiles.prod]
provider = "remote"
model = "test-model"

[providers.remote]
kind = "openai-compatible"
base_url = "http://{address}/v1"
credential = "env:ACME_API_KEY"

[models."remote/test-model"]
context_tokens = 128000
max_input_tokens = 124000
max_output_tokens = 4096
"#
    );
    let fixture = Fixture::with_config(&config);
    let output = support::run_command(
        fixture
            .command()
            .args(["-p", "hello", "--output-format", "json"])
            .env("ACME_API_KEY", KEY),
        support::Deadline::after(Duration::from_secs(30)),
    );
    let request = server.join().expect("provider server");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rendered = String::from_utf8(output.stdout).expect("UTF-8 JSON");
    assert!(!rendered.contains(KEY), "stdout leaked the credential");
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains(KEY),
        "stderr leaked the credential"
    );
    let result: serde_json::Value = serde_json::from_str(&rendered).expect("a result");
    assert_eq!(result["status"], "ok");
    assert_eq!(result["output"], "Hello from the endpoint.");
    assert_eq!(result["usage"]["current_turn"]["input_uncached"], 8);
    assert_eq!(result["usage"]["current_turn"]["input_cached"], 3);
    assert_eq!(result["usage"]["current_turn"]["output"], 5);

    let request = String::from_utf8_lossy(&request);
    assert!(request.starts_with("POST /v1/chat/completions "));
    assert!(request.contains(&format!("Bearer {KEY}")));
}

#[cfg(unix)]
#[test]
fn owner_only_inline_key_runs_headless_without_a_resolver_and_machine_output_is_redacted() {
    const KEY: &str = "sk-inline-cli-contract-secret";
    let listener = TcpListener::bind("127.0.0.1:0").expect("a listener");
    let address = listener.local_addr().expect("a listener address");
    let server = thread::spawn(move || serve_one_openai_request(listener));
    let config = format!(
        r#"
default_profile = "prod"

[profiles.prod]
provider = "remote"
model = "test-model"

[providers.remote]
kind = "openai-compatible"
base_url = "http://{address}/v1"
api_key = "{KEY}"

[models."remote/test-model"]
context_tokens = 128000
max_input_tokens = 124000
max_output_tokens = 4096
"#
    );
    let fixture = Fixture::with_private_user_config(&config);
    let output = fixture.run(&["-p", "hello", "--output-format", "json"]);
    let request = server.join().expect("provider server");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 JSON");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
    assert!(!stdout.contains(KEY), "stdout leaked the inline key");
    assert!(!stderr.contains(KEY), "stderr leaked the inline key");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).expect("result")["status"],
        "ok"
    );
    let request = String::from_utf8_lossy(&request);
    assert!(request.contains(&format!("Bearer {KEY}")));

    let explained = fixture.run(&["config", "explain", "providers.remote.api_key"]);
    assert!(
        explained.status.success(),
        "{}",
        String::from_utf8_lossy(&explained.stderr)
    );
    let explanation = String::from_utf8(explained.stdout).expect("explanation");
    assert!(explanation.contains("[redacted]"), "{explanation}");
    assert!(!explanation.contains(KEY), "{explanation}");
}

#[path = "cli_contract/plugins.rs"]
mod plugins;

#[cfg(unix)]
#[path = "cli_contract/mcp_relay.rs"]
mod mcp_relay;

#[cfg(unix)]
#[path = "cli_contract/mcp_stderr.rs"]
mod mcp_stderr;

#[path = "cli_contract/support.rs"]
mod support;

#[cfg(unix)]
#[path = "cli_contract/stand_in.rs"]
mod stand_in;

#[cfg(unix)]
#[path = "cli_contract/bridge.rs"]
mod bridge;

#[cfg(unix)]
#[path = "cli_contract/bridge_advisor.rs"]
mod bridge_advisor;
#[cfg(unix)]
#[path = "cli_contract/bridge_agents.rs"]
mod bridge_agents;
#[cfg(unix)]
#[path = "cli_contract/bridge_extensions.rs"]
mod bridge_extensions;
#[cfg(unix)]
#[path = "cli_contract/bridge_failures.rs"]
mod bridge_failures;
#[cfg(unix)]
#[path = "cli_contract/bridge_outputs.rs"]
mod bridge_outputs;
#[cfg(unix)]
#[path = "cli_contract/bridge_persistence.rs"]
mod bridge_persistence;
#[cfg(unix)]
#[path = "cli_contract/bridge_skills.rs"]
mod bridge_skills;
#[cfg(unix)]
#[path = "cli_contract/bridge_surfaces.rs"]
mod bridge_surfaces;

#[cfg(unix)]
#[path = "cli_contract/harness_supervise.rs"]
mod harness_supervise;

#[cfg(unix)]
#[path = "cli_contract/bridge_approvals.rs"]
mod bridge_approvals;

#[test]
fn config_explain_web_search_reports_missing_backend_configuration() {
    for (backend, missing) in [
        ("tavily", "tools.web_search.api_key"),
        ("brave", "tools.web_search.api_key"),
        ("searxng", "tools.web_search.searxng_url"),
    ] {
        let fixture = Fixture::new();
        let user_dir = fixture.home.path().join(".smith");
        std::fs::create_dir_all(&user_dir).expect("user config directory");
        std::fs::write(
            user_dir.join("config.toml"),
            format!("[tools.web_search]\nbackend = \"{backend}\"\n"),
        )
        .expect("user config");
        for key in ["tools.web_search", missing] {
            let output = fixture.run(&["config", "explain", key]);
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let explanation = String::from_utf8(output.stdout).expect("UTF-8 explanation");
            assert!(
                explanation.contains(&format!("diagnostic: {missing}: missing")),
                "{explanation}"
            );
            assert!(
                explanation.contains("backend search is unavailable"),
                "{explanation}"
            );
            if key == "tools.web_search" {
                assert!(
                    explanation.contains(&format!("tools.web_search.backend = {backend}")),
                    "{explanation}"
                );
                assert!(
                    explanation.contains("tools.web_search.mode = auto"),
                    "{explanation}"
                );
            }
        }
    }
}

#[test]
fn config_explain_web_fetch_reports_the_safe_default() {
    let output = Fixture::new().run(&["config", "explain", "tools.web_fetch"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let explanation = String::from_utf8(output.stdout).expect("UTF-8 explanation");
    assert!(
        explanation.contains("tools.web_fetch.allow_private_networks = false"),
        "{explanation}"
    );
    assert!(explanation.contains("built-in default"), "{explanation}");
}

#[test]
fn module_hashed_install_alias_is_readable_in_listing_and_config_explain() {
    let fixture = Fixture::new();
    let source = fixture.project.path().join("module-source");
    std::fs::create_dir_all(source.join(".smith-plugin")).unwrap();
    std::fs::write(source.join(".smith-plugin/plugin.json"),
        r#"{"name":"alias-test","modules":[{"wasm":"./module.wasm","capabilities":{"workspace_read":true}}]}"#).unwrap();
    std::fs::write(
        source.join("module.wasm"),
        include_bytes!("../../smith-wasm-host/tests/fixtures/tools.wasm"),
    )
    .unwrap();
    let installed = fixture.run(&["plugin", "add", source.to_str().unwrap(), "--yes"]);
    assert!(installed.status.success(), "{installed:?}");
    let id = "alias-test/module";
    let alias = smith_plugin::module_id_alias(id).unwrap();
    let user = fixture.home.path().join(".smith");
    let record = user.join("plugins/installed.toml");
    let before = std::fs::read_to_string(&record).unwrap();
    std::fs::write(&record, before.replace(id, &alias)).unwrap();
    std::fs::write(
        user.join("config.toml"),
        format!("[modules.\"{alias}\"]\nenabled = false\n"),
    )
    .unwrap();
    let output = fixture.run(&["config", "explain", &format!("modules.\"{alias}\".enabled")]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.starts_with(&format!("modules.\"{id}\".enabled = false")),
        "{text}"
    );
    assert!(
        text.contains(&alias),
        "original source key is retained: {text}"
    );
    let output = fixture.run(&["config", "modules"]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains(id), "{text}");
    let state = if cfg!(feature = "wasm-modules") {
        "off"
    } else {
        "not supported in this build"
    };
    assert!(
        text.lines()
            .any(|line| line.starts_with(&format!("{id} · {state}"))),
        "{text}"
    );
    std::fs::write(
        fixture.project.path().join(".smith/config.local.toml"),
        format!("[modules.\"{alias}\"]\nenabled = true\n"),
    )
    .unwrap();
    let output = fixture.run(&["config", "explain", &format!("modules.\"{id}\".enabled")]);
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .starts_with(&format!("modules.\"{id}\".enabled = true"))
    );
}

#[test]
fn config_explain_vision_distinguishes_unset_and_disabled_with_overrides() {
    let fixture = Fixture::new();
    let output = fixture.run(&["config", "explain", "vision"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "vision = unset"
    );
    let fixture = Fixture::with_config(&format!("vision = false\n{CONFIG}"));
    let output = fixture.run(&["config", "explain", "vision"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("vision = disabled by"), "{text}");
    assert!(text.contains(".smith/config.toml` key `vision`"), "{text}");
    let config = format!(
        "vision = \"local/seeing\"\n{}\n[models.\"local/seeing\"]\ninput_modalities = [\"image\"]",
        CONFIG.replace("[profiles.dev]", "[profiles.dev]\nvision = false")
    );
    let fixture = Fixture::with_config(&config);
    let output = fixture.run(&["config", "explain", "vision"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("vision = disabled by"), "{text}");
    assert!(text.contains("profiles.dev.vision"), "{text}");
    assert!(text.contains("overrode: local/seeing"), "{text}");
}

#[test]
fn config_modules_displays_setup_hints_after_inactive_reasons() {
    let fixture = Fixture::with_config(&format!(
        "{CONFIG}\n[modules.image-generation]\nenabled = true"
    ));
    let output = fixture.run(&["config", "modules"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    if cfg!(feature = "module-vision") {
        let line = text
            .lines()
            .find(|line| line.starts_with("vision ·"))
            .unwrap();
        assert!(
            line.contains("inactive · no vision model is configured"),
            "{line}"
        );
        assert!(line.contains("set up with smith.guide.vision"), "{line}");
    }
    if cfg!(feature = "module-image-generation") {
        let line = text
            .lines()
            .find(|line| line.starts_with("image-generation ·"))
            .unwrap();
        assert!(
            line.contains("inactive · the active provider has no image binding"),
            "{line}"
        );
        assert!(line.contains("set up with smith.guide.setup"), "{line}");
    }
}
