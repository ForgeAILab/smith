//! Deterministic `smith-ext/1` extension for the process host conformance
//! tests. It speaks newline-delimited JSON-RPC 2.0 over stdio, exactly like
//! an SDK extension, and its behavior is selected by its first argument.
//!
//! Invoked as `smith-ext-mock mcp-watchdog --parent <pid> -- <program> ...`
//! it stands in for Smith's watchdog: it records its arguments and execs the
//! program.
use std::collections::VecDeque;
use std::io::{BufRead, Write};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};

enum Reply {
    Result(Value),
    Error(i64, String),
    Raw(String),
    None,
}

struct Mock {
    scenario: String,
    lines: std::io::Lines<std::io::StdinLock<'static>>,
    queued: VecDeque<Value>,
    next_id: u64,
    review: bool,
    mode: String,
    tool_calls: u64,
    events: Vec<Value>,
    commits: Vec<String>,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("mcp-watchdog") {
        watchdog(&args[2..]);
        return;
    }
    let scenario = args.get(1).cloned().unwrap_or_else(|| "full".into());
    eprintln!("\u{1b}[33mmock extension starting\u{1b}[0m scenario={scenario}");
    if let Ok(secret) = std::env::var("MOCK_SECRET") {
        eprintln!("token={secret}");
    }
    if let Ok(name) = std::env::var("MOCK_CHECK_VAR") {
        let state = if std::env::var_os(&name).is_some() {
            "present"
        } else {
            "absent"
        };
        eprintln!("check {name}={state}");
    }
    // Simulates a slow cold start once the marker file exists.
    if let Ok(marker) = std::env::var("MOCK_SLOW_START_FILE")
        && std::path::Path::new(&marker).exists()
    {
        std::thread::sleep(std::time::Duration::from_millis(1000));
    }
    let mut mock = Mock {
        scenario,
        lines: std::io::stdin().lock().lines(),
        queued: VecDeque::new(),
        next_id: 0,
        review: false,
        mode: "normal".into(),
        tool_calls: 0,
        events: Vec::new(),
        commits: Vec::new(),
    };
    mock.run();
}

fn watchdog(args: &[String]) {
    if let Ok(log) = std::env::var("MOCK_WATCHDOG_LOG") {
        let _ = std::fs::write(log, args.join(" "));
    }
    let Some(separator) = args.iter().position(|arg| arg == "--") else {
        std::process::exit(2);
    };
    let program = &args[separator + 1];
    let rest = &args[separator + 2..];
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let error = std::process::Command::new(program).args(rest).exec();
        eprintln!("exec failed: {error}");
        std::process::exit(127);
    }
    #[cfg(not(unix))]
    {
        let status = std::process::Command::new(program).args(rest).status();
        std::process::exit(status.ok().and_then(|s| s.code()).unwrap_or(1));
    }
}

fn text_outcome(text: impl Into<String>, is_error: bool) -> Value {
    json!({"value": null, "content": [{"type": "text", "text": text.into()}], "is_error": is_error})
}

fn error_kind(error: &Value) -> String {
    error["data"]["kind"]
        .as_str()
        .unwrap_or("unknown")
        .to_owned()
}

impl Mock {
    fn run(&mut self) {
        loop {
            let message = match self.queued.pop_front() {
                Some(message) => message,
                None => match self.read() {
                    Some(message) => message,
                    None => return,
                },
            };
            self.handle(message);
        }
    }

    fn read(&mut self) -> Option<Value> {
        loop {
            let line = self.lines.next()?.ok()?;
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str(&line) {
                Ok(value) => return Some(value),
                Err(_) => self.send_raw(
                    &json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}})
                        .to_string(),
                ),
            }
        }
    }

    fn send_raw(&self, line: &str) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    fn host(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.next_id += 1;
        let id = format!("m-{}", self.next_id);
        self.send_raw(
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string(),
        );
        loop {
            let Some(message) = self.read() else {
                std::process::exit(0);
            };
            if message.get("method").is_none() && message["id"] == json!(id) {
                return match message.get("error") {
                    Some(error) => Err(error.clone()),
                    None => Ok(message["result"].clone()),
                };
            }
            if message.get("id").is_none()
                && message.get("method").and_then(Value::as_str) == Some("observer/event")
            {
                self.observe(&message["params"]);
                continue;
            }
            self.queued.push_back(message);
        }
    }

    fn observe(&mut self, params: &Value) {
        if self.scenario == "stall" {
            // Stop reading input entirely.
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
        self.events.push(params["event"].clone());
    }

    fn handle(&mut self, message: Value) {
        let Some(method) = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return;
        };
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
        if id.is_none() {
            if method == "observer/event" {
                self.observe(&params);
            }
            return;
        }
        let reply = self.dispatch(&method, &params);
        let id = id.unwrap_or(Value::Null);
        match reply {
            Reply::Result(result) => {
                self.send_raw(&json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string());
            }
            Reply::Error(code, message) => self.send_raw(
                &json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
                    .to_string(),
            ),
            Reply::Raw(line) => self.send_raw(&line),
            Reply::None => {}
        }
        if method == "shutdown" {
            std::process::exit(0);
        }
    }

    fn contributions(&self) -> Value {
        let tool = |name: &str| {
            json!({"kind": "tool", "name": name, "description": format!("mock {name}"),
                   "parameters_json": "{\"type\":\"object\"}"})
        };
        let command = |name: &str| json!({"kind": "command", "name": name, "description": format!("mock {name}")});
        let pipeline = |kind: &str, id: &str| json!({"kind": kind, "id": id, "revision": "1"});
        match self.scenario.as_str() {
            "duplicate-tool" => json!([tool("echo"), tool("echo")]),
            "duplicate-command" => json!([command("say"), command("say")]),
            "bad-command" => json!([command("Bad:Name")]),
            "duplicate-pipeline" => json!([
                pipeline("context_contributor", "p"),
                pipeline("context_contributor", "p")
            ]),
            "builtin-tool" => json!([tool("shell")]),
            "duplicate-status" => json!([
                {"kind": "status_item", "name": "mode"},
                {"kind": "status_item", "name": "mode"}
            ]),
            "duplicate-observer" => json!([
                {"kind": "observer", "name": "events"},
                {"kind": "observer", "name": "events"}
            ]),
            "duplicate-watcher" => json!([
                {"kind": "watcher", "name": "notices"},
                {"kind": "watcher", "name": "notices"}
            ]),
            "stall" => json!([{"kind": "observer", "name": "events"}, tool("echo")]),
            _ => json!([
                tool("echo"),
                tool("fs_read"),
                tool("kv"),
                tool("history"),
                tool("complete"),
                tool("crash"),
                tool("hang"),
                tool("oversized"),
                tool("malformed"),
                tool("forge"),
                command("say"),
                command("ship"),
                command("noop"),
                command("toggle"),
                command("mode"),
                command("huge"),
                command("complete"),
                command("events"),
                command("commits"),
                pipeline("history_projector", "p"),
                pipeline("context_contributor", "p"),
                pipeline("tool_view_resolver", "p"),
                pipeline("model_interceptor", "p"),
                pipeline("tool_output_processor", "p"),
                pipeline("turn_commit_hook", "p"),
                {"kind": "observer", "name": "events"},
                {"kind": "watcher", "name": "notices"},
                {"kind": "status_item", "name": "mode"},
            ]),
        }
    }

    fn dispatch(&mut self, method: &str, params: &Value) -> Reply {
        match method {
            "initialize" => self.initialize(params),
            "tool/call" => self.tool(params),
            "command/run" => self.command(params),
            "observer/event" => {
                self.observe(params);
                Reply::Result(json!({}))
            }
            "watcher/poll" => {
                let count = if self.mode == "many-notices" { 9 } else { 1 };
                Reply::Result(
                    json!({"notices": (0..count).map(|i| json!({"text": format!("notice {i}")})).collect::<Vec<_>>()}),
                )
            }
            "status/read" => {
                let label = if self.mode == "bad-status" {
                    "x".repeat(100)
                } else {
                    format!("calls={} review={}", self.tool_calls, self.review)
                };
                Reply::Result(
                    json!({"item": {"name": params["id"], "label": label, "severity": "info"}}),
                )
            }
            "shutdown" => Reply::Result(json!({})),
            name if name.starts_with("pipeline/") => self.pipeline(name, params),
            _ => Reply::Error(-32601, format!("unknown method {method}")),
        }
    }

    fn initialize(&mut self, params: &Value) -> Reply {
        if params["protocol_version"] != "1" {
            return Reply::Error(-32602, "Unsupported protocol_version".into());
        }
        let descriptor = json!({
            "id": "mock",
            "revision": "1",
            "description": "deterministic mock extension",
            "default_enabled": true,
            "requirements": [],
        });
        match self.scenario.as_str() {
            "bad-version" => {
                return Reply::Result(json!({"protocol_version": "2", "descriptor": descriptor,
                    "mounted": {"kind": "contributions", "contributions": []}}));
            }
            "oversized-init" => {
                return Reply::Raw(format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":\"h-1\",\"result\":{{\"pad\":\"{}\"}}}}",
                    "x".repeat(1024 * 1024 + 16)
                ));
            }
            "crash-init" => {
                eprintln!("fatal: cannot start");
                std::process::exit(7);
            }
            "inactive" => {
                return Reply::Result(json!({"protocol_version": "1", "descriptor": descriptor,
                    "mounted": {"kind": "inactive", "reason": "needs a model grant"}}));
            }
            _ => {}
        }
        if self.scenario == "init-log" {
            let _ = self.host("host/log", json!({"level": "info", "message": "starting"}));
        }
        Reply::Result(json!({
            "protocol_version": "1",
            "descriptor": descriptor,
            "mounted": {"kind": "contributions", "contributions": self.contributions()},
        }))
    }

    fn tool(&mut self, params: &Value) -> Reply {
        self.tool_calls += 1;
        let arguments: Value =
            serde_json::from_str(params["arguments_json"].as_str().unwrap_or("{}"))
                .unwrap_or_default();
        match params["id"].as_str().unwrap_or_default() {
            "echo" => Reply::Result(text_outcome(
                format!(
                    "echo:{}",
                    params["arguments_json"].as_str().unwrap_or_default()
                ),
                false,
            )),
            "fs_read" => match self.host(
                "host/fs.read",
                json!({"root": "workspace", "path": arguments["path"]}),
            ) {
                Ok(result) => {
                    let bytes = BASE64
                        .decode(result["bytes_base64"].as_str().unwrap_or_default())
                        .unwrap_or_default();
                    Reply::Result(text_outcome(
                        format!("read:{}", String::from_utf8_lossy(&bytes)),
                        false,
                    ))
                }
                Err(error) => {
                    Reply::Result(text_outcome(format!("denied:{}", error_kind(&error)), true))
                }
            },
            "kv" => {
                let value = arguments["value"].as_str().unwrap_or("v").to_owned();
                if let Err(error) = self.host(
                    "host/kv.set",
                    json!({"key": "counter", "value_base64": BASE64.encode(value)}),
                ) {
                    return Reply::Result(text_outcome(
                        format!("denied:{}", error_kind(&error)),
                        true,
                    ));
                }
                match self.host("host/kv.get", json!({"key": "counter"})) {
                    Ok(result) => {
                        let bytes = BASE64
                            .decode(result["value_base64"].as_str().unwrap_or_default())
                            .unwrap_or_default();
                        Reply::Result(text_outcome(
                            format!("kv:{}", String::from_utf8_lossy(&bytes)),
                            false,
                        ))
                    }
                    Err(error) => {
                        Reply::Result(text_outcome(format!("denied:{}", error_kind(&error)), true))
                    }
                }
            }
            "history" => match self.host("host/session.history", json!({"limit": 8})) {
                Ok(result) => {
                    let messages = result["messages"].as_array().cloned().unwrap_or_default();
                    let roles = messages
                        .iter()
                        .map(|message| message["role"].as_str().unwrap_or("?").to_owned())
                        .collect::<Vec<_>>();
                    let first = messages
                        .first()
                        .and_then(|message| message["content"][0]["text"].as_str())
                        .unwrap_or_default()
                        .to_owned();
                    Reply::Result(text_outcome(
                        format!("history:{}:{}:{first}", messages.len(), roles.join(",")),
                        false,
                    ))
                }
                Err(error) => {
                    Reply::Result(text_outcome(format!("denied:{}", error_kind(&error)), true))
                }
            },
            "complete" => {
                let request = json!({
                    "system": "be brief",
                    "messages": [{"role": "user", "text": arguments["prompt"].as_str().unwrap_or("hi")}],
                    "max_output_tokens": 64,
                });
                match self.host("host/model.complete", request) {
                    Ok(result) => Reply::Result(text_outcome(
                        format!(
                            "model:{}:{}",
                            result["text"].as_str().unwrap_or_default(),
                            result["finish_reason"].as_str().unwrap_or_default()
                        ),
                        false,
                    )),
                    Err(error) if arguments["propagate"] == true => {
                        Reply::Error(-32000, format!("model refused: {}", error_kind(&error)))
                    }
                    Err(error) => {
                        Reply::Result(text_outcome(format!("denied:{}", error_kind(&error)), true))
                    }
                }
            }
            "crash" => {
                eprintln!("crashing now");
                std::process::exit(3);
            }
            "hang" => Reply::None,
            // The host fails the in-flight call whatever id this carries.
            "oversized" => Reply::Raw(format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":\"unknown\",\"result\":{{\"value\":\"{}\"}}}}",
                "x".repeat(1024 * 1024 + 16)
            )),
            "malformed" => Reply::Raw("this is not json {".into()),
            "forge" => Reply::Result(json!({
                "value": null,
                "content": [{"type": "tool_call", "id": "c", "name": "shell", "arguments": {}}],
                "is_error": false,
            })),
            other => Reply::Error(-32601, format!("unknown tool {other}")),
        }
    }

    fn command(&mut self, params: &Value) -> Reply {
        let args = params["args"].as_str().unwrap_or_default().to_owned();
        match params["name"].as_str().unwrap_or_default() {
            "say" => Reply::Result(json!({"kind": "message", "title": "mock",
                "body": format!("args={args} interactive={}", params["interactive"]), "state": "info"})),
            "ship" => Reply::Result(
                json!({"kind": "submit_prompt", "text": format!("ship {args}"), "display_label": "ship"}),
            ),
            "noop" => Reply::Result(json!({"kind": "no_op"})),
            "toggle" => {
                self.review = !self.review;
                Reply::Result(
                    json!({"kind": "message", "title": "mock", "body": format!("review={}", self.review), "state": "info"}),
                )
            }
            "mode" => {
                self.mode = args;
                Reply::Result(json!({"kind": "no_op"}))
            }
            "huge" => Reply::Result(
                json!({"kind": "message", "title": "mock", "body": "b".repeat(70 * 1024), "state": "info"}),
            ),
            "complete" => {
                let request =
                    json!({"messages": [{"role": "user", "text": "hi"}], "max_output_tokens": 8});
                let body = match self.host("host/model.complete", request) {
                    Ok(_) => "complete:ok".to_owned(),
                    Err(error) => format!("complete:{}", error_kind(&error)),
                };
                Reply::Result(
                    json!({"kind": "message", "title": "mock", "body": body, "state": "info"}),
                )
            }
            "events" => Reply::Result(json!({"kind": "message", "title": "mock",
                "body": json!({"count": self.events.len(), "events": self.events}).to_string(), "state": "info"})),
            "commits" => Reply::Result(json!({"kind": "message", "title": "mock",
                "body": self.commits.join(","), "state": "info"})),
            other => Reply::Error(-32601, format!("unknown command {other}")),
        }
    }

    fn pipeline(&mut self, name: &str, params: &Value) -> Reply {
        match self.mode.as_str() {
            "hang" => return Reply::None,
            "crash" => {
                eprintln!("pipeline crash");
                std::process::exit(4);
            }
            "error" => return Reply::Error(-32000, "pipeline failed".into()),
            "garbage" => return Reply::Result(json!("not an object")),
            _ => {}
        }
        match name {
            "pipeline/history_project" => {
                if self.mode == "replace" {
                    Reply::Result(json!({"unchanged": false, "messages": []}))
                } else {
                    Reply::Result(json!({"unchanged": true}))
                }
            }
            "pipeline/contribute_context" => Reply::Result(json!({"fragments": [{
                "id": "ctx", "kind": "developer_instruction", "lane": "instructions", "sequence": 1,
                "revision": "1", "cache_class": "ephemeral",
                "text": format!("mock context; history={}", params["history"].as_array().map_or(0, Vec::len)),
            }]})),
            "pipeline/resolve_tool_view" => Reply::Result(json!({
                "deny": if self.review { json!(["edit", "shell"]) } else { json!([]) },
            })),
            "pipeline/intercept_model" => Reply::Result(json!({
                "temperature": 0.25, "max_output_tokens": 50000, "stop_sequences": ["X"],
            })),
            "pipeline/process_tool_output" => {
                if !params["outcome"]["content"].is_array() {
                    return Reply::Error(-32602, "outcome content must be an array".into());
                }
                let text = params["outcome"]["content"][0]["text"]
                    .as_str()
                    .unwrap_or_default();
                Reply::Result(json!({"outcome": text_outcome(format!("processed:{text}"), false)}))
            }
            "pipeline/turn_commit" => {
                self.commits
                    .push(params["phase"].as_str().unwrap_or_default().to_owned());
                Reply::Result(json!({}))
            }
            other => Reply::Error(-32601, format!("unknown pipeline {other}")),
        }
    }
}
