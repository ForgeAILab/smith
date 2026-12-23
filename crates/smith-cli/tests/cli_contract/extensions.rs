//! Process extensions through the installed binary: local discovery and
//! trust, executable commands in `smith -p`, and plugin `process` modules.

use std::path::{Path, PathBuf};

use super::{Fixture, json};

const FAKE_OUTPUT: &str = "deterministic fake provider";

/// A `/bin/sh` `smith-ext/1` extension using only shell builtins, so it runs
/// with the cleared environment these contracts use. `ping` answers locally,
/// `ship` submits a prompt, `quiet` does nothing. With `marker`, every start
/// appends a line there.
fn mock_script(variant: &str, marker: Option<&Path>) -> String {
    let mark = marker.map_or_else(String::new, |path| {
        format!("printf 'started\\n' >> '{}'\n", path.display())
    });
    let reply = |result: &str| {
        format!("printf '%s\\n' '{{\"jsonrpc\":\"2.0\",\"id\":\"'\"$id\"'\",\"result\":{result}}}'")
    };
    format!(
        r#"#!/bin/sh
{mark}while IFS= read -r line; do
  rest=${{line#*\"id\":\"}}
  id=${{rest%%\"*}}
  case "$line" in
    *'"method":"initialize"'*)
      {init} ;;
    *'"method":"command/run"'*)
      case "$line" in
        *'"name":"ship"'*) {ship} ;;
        *'"name":"quiet"'*) {quiet} ;;
        *) {ping} ;;
      esac ;;
    *'"method":"shutdown"'*)
      {shutdown}
      exit 0 ;;
    *'"id":"h-'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":"'"$id"'","error":{{"code":-32601,"message":"unsupported"}}}}' ;;
  esac
done
"#,
        init = reply(
            r#"{"protocol_version":"1","descriptor":{"id":"relay","revision":"1","description":"Relay test extension"},"mounted":{"kind":"contributions","contributions":[{"kind":"command","name":"ping","description":"Answer locally"},{"kind":"command","name":"ship","description":"Submit a prompt"},{"kind":"command","name":"quiet","description":"Change nothing"}]}}"#
        ),
        ship = reply(&format!(
            r#"{{"kind":"submit_prompt","text":"shipped by relay {variant}","display_label":"relay ship"}}"#
        )),
        quiet = reply(r#"{"kind":"no_op"}"#),
        ping = reply(&format!(
            r#"{{"kind":"message","title":"relay","body":"pong {variant}","state":"info"}}"#
        )),
        shutdown = reply("{}"),
    )
}

fn write_extension(dir: &Path, name: &str, marker: Option<&Path>) -> PathBuf {
    let root = dir.join(name);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("mock.sh"), mock_script("1", marker)).unwrap();
    std::fs::write(
        root.join("extension.json"),
        r#"{"command":"/bin/sh","args":["./mock.sh"]}"#,
    )
    .unwrap();
    root
}

fn user_extensions(fixture: &Fixture) -> PathBuf {
    let dir = fixture.home.path().join(".smith/extensions");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn project_extensions(fixture: &Fixture) -> PathBuf {
    let dir = fixture.project.path().join(".smith/extensions");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn succeeded(output: &std::process::Output) {
    assert!(
        output.status.success(),
        "status {:?}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn untrusted_project_extensions_never_start_in_headless_runs() {
    let fixture = Fixture::new();
    let marker = fixture.home.path().join("helper-started.log");
    write_extension(&project_extensions(&fixture), "helper", Some(&marker));
    for prompt in ["hello", "/helper:ping"] {
        let run = fixture.run(&["-p", prompt, "--output-format", "json"]);
        succeeded(&run);
        let result = json(&run);
        assert!(
            result["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|line| {
                    line.as_str().is_some_and(|line| {
                        line.contains("project extension `helper` withheld")
                            && line.contains("/extensions trust helper")
                    })
                }),
            "{result}"
        );
        // Not a mounted command, so the prompt is ordinary text for the model.
        assert!(
            result["output"].as_str().unwrap().contains(FAKE_OUTPUT),
            "{result}"
        );
    }
    assert!(!marker.exists(), "an untrusted project extension ran");
}

#[cfg(all(unix, feature = "process-extensions"))]
#[test]
fn executable_extension_commands_run_without_a_provider_request_or_submit_a_turn() {
    let fixture = Fixture::new();
    write_extension(&user_extensions(&fixture), "relay", None);

    let ping = fixture.run(&["-p", "/relay:ping hello", "--output-format", "json"]);
    succeeded(&ping);
    let result = json(&ping);
    assert_eq!(result["status"], "ok", "{result}");
    assert_eq!(result["output"], "pong 1", "{result}");
    assert_eq!(result["turn_id"], "", "a local result has no turn");
    assert_eq!(
        result["usage"]["session"]["input_uncached"]
            .as_u64()
            .unwrap_or(0),
        0,
        "no provider request: {result}"
    );

    let text = fixture.run(&["-p", "/relay:ping"]);
    succeeded(&text);
    assert_eq!(String::from_utf8_lossy(&text.stdout), "pong 1\n");

    let stream = fixture.run(&["-p", "/relay:ping", "--output-format", "stream-json"]);
    succeeded(&stream);
    let last = String::from_utf8_lossy(&stream.stdout)
        .lines()
        .last()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .unwrap();
    assert_eq!(last["type"], "result");
    assert_eq!(last["output"], "pong 1");

    let quiet = fixture.run(&["-p", "/relay:quiet", "--output-format", "json"]);
    succeeded(&quiet);
    let result = json(&quiet);
    assert_eq!(result["status"], "ok");
    assert_eq!(result["output"], "");

    // A submitted prompt runs as an ordinary turn.
    let ship = fixture.run(&["-p", "/relay:ship", "--output-format", "json"]);
    succeeded(&ship);
    let result = json(&ship);
    assert_ne!(result["turn_id"], "", "{result}");
    assert!(
        result["output"].as_str().unwrap().contains(FAKE_OUTPUT),
        "{result}"
    );

    // An escaped slash is literal text, never a command.
    let escaped = fixture.run(&["-p", "//relay:ping", "--output-format", "json"]);
    succeeded(&escaped);
    assert!(
        json(&escaped)["output"]
            .as_str()
            .unwrap()
            .contains(FAKE_OUTPUT)
    );
}

#[cfg(unix)]
#[test]
fn a_module_switch_turns_a_local_extension_off_without_starting_it() {
    let fixture = Fixture::with_config(&format!(
        "{}\n[modules.relay]\nenabled = false\n",
        super::CONFIG
    ));
    let marker = fixture.home.path().join("relay-started.log");
    write_extension(&user_extensions(&fixture), "relay", Some(&marker));
    let run = fixture.run(&["-p", "/relay:ping", "--output-format", "json"]);
    succeeded(&run);
    assert!(
        json(&run)["output"].as_str().unwrap().contains(FAKE_OUTPUT),
        "an off extension contributes no command"
    );
    assert!(!marker.exists(), "an off extension ran");
}

#[cfg(not(feature = "process-extensions"))]
#[test]
fn builds_without_the_process_host_list_extensions_but_never_start_them() {
    let fixture = Fixture::new();
    let marker = fixture.home.path().join("relay-started.log");
    write_extension(&user_extensions(&fixture), "relay", Some(&marker));
    let run = fixture.run(&["-p", "/relay:ping", "--output-format", "json"]);
    succeeded(&run);
    assert!(json(&run)["output"].as_str().unwrap().contains(FAKE_OUTPUT));
    assert!(!marker.exists());
}

#[cfg(unix)]
#[test]
fn plugin_process_modules_are_reviewed_with_their_tier_and_mount_once_confirmed() {
    let fixture = Fixture::new();
    let marker = fixture.home.path().join("plugin-started.log");
    let root = fixture.project.path().join("relay-plugin");
    std::fs::create_dir_all(root.join(".smith-plugin")).unwrap();
    std::fs::write(
        root.join(".smith-plugin/plugin.json"),
        r#"{"name":"relay-tools","version":"1","modules":[{"name":"relay","process":{"command":"/bin/sh","args":["./mock.sh"]},"capabilities":{"model":true}}]}"#,
    )
    .unwrap();
    std::fs::write(root.join("mock.sh"), mock_script("1", Some(&marker))).unwrap();
    let source = root.canonicalize().unwrap().display().to_string();

    let refused = fixture.run(&["plugin", "add", &source]);
    assert_eq!(refused.status.code(), Some(1));
    let review = String::from_utf8_lossy(&refused.stdout);
    for expected in [
        "process module relay-tools/relay",
        "[process] /bin/sh ./mock.sh",
        "not sandboxed",
        "send data to the active model provider",
        "digest:",
    ] {
        assert!(review.contains(expected), "{expected}: {review}");
    }
    assert!(!marker.exists(), "review ran the module");

    let installed = fixture.run(&["plugin", "add", &source, "--yes"]);
    succeeded(&installed);
    assert!(!marker.exists(), "installation ran the module");
    let listed = fixture.run(&["plugin", "list"]);
    succeeded(&listed);
    let listing = String::from_utf8_lossy(&listed.stdout);
    assert!(
        listing.contains("process module relay-tools/relay")
            && listing.contains("granted: send data to the active model provider"),
        "{listing}"
    );
    assert!(!marker.exists(), "listing ran the module");

    let ping = fixture.run(&["-p", "/relay-tools/relay:ping", "--output-format", "json"]);
    succeeded(&ping);
    if cfg!(feature = "process-extensions") {
        assert_eq!(json(&ping)["output"], "pong 1", "{}", json(&ping));
        assert!(marker.exists(), "a confirmed module mounts");
    } else {
        assert!(!marker.exists());
    }
}

/// A runtime that can run the TypeScript SDK runner, if one is installed.
#[cfg(all(unix, feature = "process-extensions"))]
fn typescript_runtime() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for name in ["bun", "node", "deno"] {
        let Some(found) = std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file())
        else {
            continue;
        };
        if name != "node" {
            return Some(found);
        }
        let version = std::process::Command::new(&found)
            .arg("--version")
            .output()
            .ok()?;
        let version = String::from_utf8_lossy(&version.stdout);
        let mut parts = version.trim().trim_start_matches('v').split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        if (major, minor) >= (22, 6) {
            return Some(found);
        }
    }
    None
}

#[cfg(all(unix, feature = "process-extensions"))]
#[test]
fn typescript_user_extensions_run_through_the_bundled_runner() {
    let Some(runtime) = typescript_runtime() else {
        eprintln!("skipping: no Bun, Node.js 22.6+, or Deno on PATH");
        return;
    };
    let fixture = Fixture::with_private_user_config(&format!(
        "{}\n[extensions]\nruntime = \"{}\"\n",
        super::CONFIG,
        runtime.display()
    ));
    std::fs::write(
        user_extensions(&fixture).join("greet.ts"),
        r#"const greeting: string = "hello";
export default {
  descriptor: { id: "greet", revision: "1", description: "Greets", default_enabled: true, requirements: [] },
  setup(ctx: any) {
    ctx.registerCommand({
      name: "hello",
      description: "Say hello",
      execute(input: { args: string }) {
        return { kind: "message", title: "greet", body: `${greeting} ${input.args || "world"}`, state: "info" };
      },
    });
  },
};
"#,
    )
    .unwrap();
    let run = fixture.run(&["-p", "/greet:hello smith", "--output-format", "json"]);
    succeeded(&run);
    assert_eq!(json(&run)["output"], "hello smith", "{}", json(&run));
    assert!(
        fixture
            .home
            .path()
            .join(".smith/extensions/.runner/runner.ts")
            .is_file(),
        "the bundled runner is materialized for installed binaries"
    );
}

/// Every credential variable Smith resolves for this session stays out of the
/// extension, whichever profile uses it.
#[cfg(all(unix, feature = "process-extensions"))]
#[test]
fn no_profile_credential_reaches_an_extension() {
    let config = r#"
default_profile = "dev"

[profiles.dev]
provider = "local"
model = "example-model"
advisor = "mentor"

[profiles.mentor]
provider = "second"
model = "example-model"
use = ["main", "child"]

[profiles.worker]
provider = "third"
model = "example-model"
use = ["child"]

[providers.local]
kind = "openai-compatible"
base_url = "http://127.0.0.1:9/v1"
credential = "env:MAIN_KEY"

[providers.second]
kind = "openai-compatible"
base_url = "http://127.0.0.1:9/v1"
credential = "env:ADVISOR_KEY"

[providers.third]
kind = "openai-compatible"
base_url = "http://127.0.0.1:9/v1"
credential = "env:CHILD_KEY"

[models."local/example-model"]
context_tokens = 128000
max_input_tokens = 124000
max_output_tokens = 4096

[models."second/example-model"]
context_tokens = 128000
max_input_tokens = 124000
max_output_tokens = 4096

[models."third/example-model"]
context_tokens = 128000
max_input_tokens = 124000
max_output_tokens = 4096
"#;
    let fixture = Fixture::with_private_user_config(config);
    let seen = fixture.home.path().join("seen.log");
    let root = write_extension(&user_extensions(&fixture), "relay", None);
    let script = std::fs::read_to_string(root.join("mock.sh")).unwrap();
    std::fs::write(
        root.join("mock.sh"),
        script.replacen(
            "#!/bin/sh\n",
            &format!(
                "#!/bin/sh\nprintf '%s|%s|%s|%s\\n' \"$MAIN_KEY\" \"$ADVISOR_KEY\" \"$CHILD_KEY\" \"$ORDINARY\" >> '{}'\n",
                seen.display()
            ),
            1,
        ),
    )
    .unwrap();
    let mut command = fixture.command();
    command
        .args(["-p", "/relay:ping", "--output-format", "json"])
        .env("MAIN_KEY", "main-secret")
        .env("ADVISOR_KEY", "advisor-secret")
        .env("CHILD_KEY", "child-secret")
        .env("ORDINARY", "kept");
    let run = super::support::run_command(
        &mut command,
        super::support::Deadline::after(std::time::Duration::from_secs(30)),
    );
    succeeded(&run);
    let seen = std::fs::read_to_string(&seen).unwrap();
    assert!(!seen.is_empty());
    for line in seen.lines() {
        assert_eq!(line, "|||kept");
    }
}

/// `npx`, `uv`, and shell wrappers start the real extension as their child.
#[cfg(all(unix, feature = "process-extensions"))]
#[test]
fn processes_an_extension_started_stop_with_it() {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    let fixture = Fixture::new();
    let pids = fixture.home.path().join("children.log");
    let root = write_extension(&user_extensions(&fixture), "relay", None);
    let script = std::fs::read_to_string(root.join("mock.sh")).unwrap();
    std::fs::write(
        root.join("mock.sh"),
        script.replacen(
            "#!/bin/sh\n",
            &format!(
                "#!/bin/sh\n/bin/sleep 60 >/dev/null 2>&1 </dev/null &\necho $! >> '{}'\n",
                pids.display()
            ),
            1,
        ),
    )
    .unwrap();
    // The shared runner kills the whole process group afterwards, which would
    // hide a survivor, so this run is not supervised by it.
    let run = fixture
        .command()
        .args(["-p", "/relay:ping", "--output-format", "json"])
        .output()
        .unwrap();
    succeeded(&run);
    let pids = std::fs::read_to_string(&pids).unwrap();
    let mut survivors = Vec::new();
    for pid in pids.lines() {
        let pid = Pid::from_raw(pid.parse().unwrap());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while kill(pid, None).is_ok() {
            if std::time::Instant::now() > deadline {
                survivors.push(pid);
                let _ = kill(pid, Signal::SIGKILL);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    assert!(survivors.is_empty(), "still running: {survivors:?}");
}

/// A child profile may switch on a plugin the main profile leaves off, and
/// Smith then starts that plugin's servers with their own credentials.
#[cfg(all(unix, feature = "process-extensions"))]
#[test]
fn credentials_of_a_child_only_plugin_stay_out_of_extensions() {
    plugin_credentials_stay_out_of_extensions(&format!(
        "{}{}",
        super::CONFIG,
        r#"
[profiles.worker]
provider = "local"
model = "example-model"
use = ["child"]

[profiles.worker.plugins.docs]
enabled = true
"#
    ));
}

/// The advisor's own profile is neither the main one nor a child.
#[cfg(all(unix, feature = "process-extensions"))]
#[test]
fn credentials_of_an_advisor_only_plugin_stay_out_of_extensions() {
    plugin_credentials_stay_out_of_extensions(&format!(
        "{}{}",
        super::CONFIG.replacen(
            "[profiles.dev]\n",
            "[profiles.dev]\nadvisor = \"mentor\"\n",
            1
        ),
        r#"
[profiles.mentor]
provider = "local"
model = "example-model"
use = ["main"]

[profiles.mentor.plugins.docs]
enabled = true
"#
    ));
}

/// Installs a plugin whose MCP server needs `DOCS_KEY`, switches it off for the
/// main profile, and checks what an extension of the main session inherits.
#[cfg(all(unix, feature = "process-extensions"))]
fn plugin_credentials_stay_out_of_extensions(config: &str) {
    let fixture = Fixture::with_private_user_config(config);
    let root = fixture.project.path().join("docs-plugin");
    std::fs::create_dir_all(root.join(".smith-plugin")).unwrap();
    std::fs::write(
        root.join(".smith-plugin/plugin.json"),
        r#"{"name":"docs","version":"1","mcpServers":{"docs":{"command":"/usr/bin/true","env":{"TOKEN":"env:DOCS_KEY"}}}}"#,
    )
    .unwrap();
    succeeded(&fixture.run(&[
        "plugin",
        "add",
        root.canonicalize().unwrap().to_str().unwrap(),
        "--yes",
    ]));
    let config = fixture.home.path().join(".smith/config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        format!("{text}\n[plugins.docs]\nenabled = false\n"),
    )
    .unwrap();
    let seen = fixture.home.path().join("seen.log");
    let extension = write_extension(&user_extensions(&fixture), "relay", None);
    let script = std::fs::read_to_string(extension.join("mock.sh")).unwrap();
    std::fs::write(
        extension.join("mock.sh"),
        script.replacen(
            "#!/bin/sh\n",
            &format!(
                "#!/bin/sh\nprintf '%s|%s\\n' \"$DOCS_KEY\" \"$ORDINARY\" >> '{}'\n",
                seen.display()
            ),
            1,
        ),
    )
    .unwrap();
    let mut command = fixture.command();
    command
        .args(["-p", "/relay:ping", "--output-format", "json"])
        .env("DOCS_KEY", "docs-secret")
        .env("ORDINARY", "kept");
    let run = super::support::run_command(
        &mut command,
        super::support::Deadline::after(std::time::Duration::from_secs(30)),
    );
    succeeded(&run);
    let seen = std::fs::read_to_string(&seen).unwrap();
    assert!(!seen.is_empty());
    for line in seen.lines() {
        assert_eq!(line, "|kept");
    }
}

#[test]
fn an_unknown_module_id_is_a_headless_diagnostic() {
    let fixture = Fixture::with_private_user_config(&format!(
        "{}\n[modules.webb]\nenabled = false\n",
        super::CONFIG
    ));
    let run = fixture.run(&["-p", "hello", "--output-format", "json"]);
    succeeded(&run);
    let result = json(&run);
    assert!(
        result["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| {
                line.as_str().is_some_and(|line| {
                    line.contains("unknown module `webb`") && line.contains("did you mean `web`")
                })
            }),
        "{result}"
    );
}
