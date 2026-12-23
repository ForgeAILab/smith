## Context

Smith currently supports four extension mechanisms: compiled-in Rust modules
(`smith-module`), Claude Code plugin bundles (`smith-plugin`), MCP servers, and
WASM Component Model modules (`smith-wasm-host`, `smith:module@0.1.0` and
`0.2.0`). All executable module contributions adapt to Agent Runtime's shared
contracts (`Tool`, the six `PipelineComponent` phases, `EventObserver`) and
mount through one factory (`smith-runtime/src/factory/modules.rs`).

Compared to TypeScript-native coding agents like Pi and DSH (Cordis), Smith has
two structural gaps:

1. **Authoring & iteration friction**: WASM modules require a Rust +
   `wasm32-unknown-unknown` + `wit-component` build and an out-of-session
   `smith plugin add` cycle. There is no zero-compile single-file authoring or
   in-session reload path.
2. **Surface coverage**: External modules currently expose tools,
   `ContextContributor`, `ToolOutputProcessor`, `StatusItem`, and 5-second
   `poll` watchers—omitting executable slash commands, `ToolViewResolver`,
   `ModelInterceptor`, `TurnCommitHook`, `HistoryProjector`, and push-based
   `EventObserver`.

This change is **Phase 1** of a four-phase extensibility roadmap:

- **Phase 1 (this change)**: Capability-brokered subprocess extension host +
  first-party TypeScript SDK/runner + full module seam coverage (commands, all
  6 pipeline phases, push observers) + fast local dev/reload loop.
- **Phase 2**: Declarative interactive UI (`ctx.ui` prompts/pickers/panels,
  custom tool cards, data-driven TOML themes) in `smith-client` and `smith-tui`.
- **Phase 3**: Bidirectional RPC server mode (`smith serve`) over `SmithEvent`
  v1 for DSH-style replaceable frontends and external orchestrators.
- **Phase 4**: WASM `smith:module@0.3.0` parity with Phase 1–2 seams and
  `smith ext init` / `smith ext check` developer tooling.

## Goals / Non-Goals

- **Goals**:
  - Enable single-file TypeScript (and polyglot) extension authoring with no
    Rust or WASM toolchain and fast in-session `/extensions reload` at the next
    safe boundary.
  - Honor `docs/spec/project.md` Principle 7: keep the Rust binary free of an
    embedded JavaScript VM and preserve `unsafe_code = "forbid"` in workspace
    crates.
  - Reuse Smith's existing `smith_module::Module` trait, capability broker
    semantics, conservative unreviewed tool authority floor, Unix watchdog,
    stderr capture/redaction, and safe-boundary rebuild.
  - Expose executable slash commands, all six Agent Runtime harness pipeline
    phases, and redaction-safe `SmithEvent` observers through one versioned
    protocol.
  - Keep trust provenance completely honest: distinguish syscall-sandboxed WASM
    from process-isolated extensions that have host-process OS visibility.
- **Non-Goals**:
  - Embedding QuickJS, V8, or Lua in the Rust binary.
  - OS-level syscall sandboxing (Seatbelt/Landlock) for subprocesses in Phase 1
    (may be added later as an opt-in confinement hardening layer without
    changing the protocol).
  - Declarative interactive UI panels/pickers (Phase 2) or `smith serve`
    bidirectional frontend RPC (Phase 3).
  - Allowing user-installed extensions to replace built-in tools, providers,
    approval gates, compaction policy, or keybindings.

## Decisions

### 1. Distinct honest trust tier: `ProcessHost` (never misrepresented as `Sandboxed`)

A subprocess running Node, Bun, Deno, or Python executes in its own OS process
and can make OS syscalls directly unless OS-confined. Calling it `Sandboxed`
would violate Smith's honesty principle.

- Introduce `ModuleOrigin::ProcessHost` and `ModuleTrust::ProcessHost` beside
  `TrustedNative` and `Sandboxed`.
- Require explicit executable trust (just like stdio MCP servers):
  - Installed plugin bundles bind the subprocess command/entrypoint and
    requested Smith capabilities to the plugin's SHA-256 bundle digest.
  - Local project extensions (`.smith/extensions/`) fail closed until explicitly
    trusted via hash-bound trust (`/extensions trust <name>`), identical to
    project skills, file commands, and MCP servers.
  - Local user extensions (`~/.smith/extensions/`) are user-owned files; on
    first load or when their declared Smith capabilities (`model`,
    `session_notify`, `session_history`, `workspace_write`, etc.) widen, Smith
    displays the requested capabilities and requires confirmation before
    granting them, and never silently widens grants on `/extensions reload`.
- Process hygiene reuses Smith's existing MCP subprocess defenses:
  - Spawned under the Unix watchdog (`crates/smith-cli/src/mcp_watchdog.rs`) so
    extensions cannot outlive Smith even on `SIGKILL`.
  - Resolved `CredentialRef::Env` secrets are scrubbed with `Command::env_remove`
    before spawn (matching v0.8.2 shell/MCP scrubbing).
  - Stderr is drained continuously, ANSI-stripped, secret-redacted, written to
    the session log, and tailed (last 64 lines / 16 KiB) for diagnostics—never
    reaching the TUI terminal.

### 2. Shared capability broker across WASM and Process hosts

`crates/smith-wasm-host/src/broker.rs` already implements confined `fs_read` /
`fs_write` (`cap-std` + symlink refusal + host-state exclusion), `kv_get` /
`kv_set`, `http` (exact-host allowlist + redirect refusal + `data_egress`),
`session_history`, and `model.complete` (tool-phase only, 4 calls/turn, 4096
output tokens, 120s deadline, usage attribution).

- Extract the transport-independent broker core into a shared internal module
  (or small `smith-ext-broker` crate) consumed by both `smith-wasm-host` and
  `crates/smith-process-host`.
- Subprocess extensions call brokered Smith services over bidirectional JSON-RPC
  requests on stdio (`host/fs.read`, `host/fs.write`, `host/kv.get`,
  `host/kv.set`, `host/http`, `host/session.history`, `host/model.complete`,
  `host/log`).
- Every broker call checks the exact granted `ModuleCapability` set and payload
  bounds, identical to WASM. User config narrowing
  (`[plugins.<p>.modules."<id>"]` or `[extensions."<id>"]`) withholds Smith
  broker capabilities and lowers model spend ceilings, while project/profile
  layers cannot widen grants.

### 3. Versioned JSON-RPC 2.0 over newline-delimited stdio (`smith-ext/1`)

- Framing: one UTF-8 JSON object per line over stdin/stdout (1 MiB aggregate
  message ceiling, matching `smith-wasm-host` limits; oversized messages fail
  the call and never silently truncate).
- Handshake:
  1. Host spawns extension process and sends `initialize` (`protocol_version:
     "1"`, `mount_context` matching WIT's safe `MountContext` projection).
  2. Extension replies with `descriptor` + `mounted` (`contributions` or
     `inactive(reason)`).
  3. Unsupported protocol versions fail cleanly naming both versions without
     blocking session startup.
- Host-to-extension calls (bounded by per-kind deadlines and serialized or
  bounded-concurrency per extension instance):
  - `tool/call` (5s default guest compute budget; `host/model.complete` pauses
    guest deadline under its own 120s deadline, matching WASM 0.2)
  - `command/run` (5s deadline; returns typed `CommandOutcome`)
  - `pipeline/history_project`, `pipeline/contribute_context`,
    `pipeline/resolve_tool_view`, `pipeline/intercept_model`,
    `pipeline/process_tool_output`, `pipeline/turn_commit` (500 ms deadline each)
  - `observer/event` (one-way notification; bounded queue with drop-oldest /
    lag reporting so a slow extension never stalls Agent Runtime's synchronous
    `EventObserver::observe` hot path)
  - `watcher/poll` (host-owned >=5s interval, 500 ms deadline, <=8 notices,
    <=4096 bytes each; requires `session_notify`)
  - `status/read` (5 ms cached refresh after mount/tool/command/pipeline calls;
    rendering reads host cache, never blocks on IPC)
  - `shutdown` (graceful exit with 500 ms–3 s bounded cleanup matching MCP)
- Failure isolation: crash, EOF, timeout, invalid JSON, or oversized payload
  fails only that invocation, records a diagnostic (including retained stderr
  tail), and increments the existing three-consecutive-failure `ModuleHealth`
  counter to disable the extension for the session without crashing Smith.

### 4. Executable module slash commands without a second registry

- Extend `smith_module::SlashCommand` with an optional async handler trait
  `ModuleCommandHandler`:
  - Input: `CommandInvocation { session, args, interactive }` (bounded UTF-8).
  - Output: `CommandOutcome`:
    - `Message { title, body, state }` (rendered inline via existing
      `LocalResult::Message`, excluded from canonical model history)
    - `SubmitPrompt { text, display_label }` (submitted as an ordinary user
      turn through the normal submission path—cannot bypass approvals or
      inject forged assistant/system history)
    - `NoOp`
- Routing & collisions:
  - Extension commands are registered into `smith-client`'s single command
    registry under `<extension-id>:<command>` (never shadowing built-ins or
    unprefixed user file commands) and appear automatically in `/` completion,
    `Ctrl+P`, and `/help`.
  - Executable commands also work in headless `smith -p "/<ext>:<cmd> args"`:
    `SubmitPrompt` runs the turn normally; `Message` writes the bounded result
    and exits cleanly without issuing a provider request.

### 5. Full harness pipeline coverage & redaction-safe push observers

- Wire all six `PipelineComponent` adapters in `smith-process-host`:
  - `ToolViewResolver`: extension may return `deny` tool ids (narrowing only;
    cannot *add* or *allow* tools denied by posture, capability limits, or user
    denials—enforced by host intersection).
  - `ModelInterceptor`: extension may patch a bounded allowlist of non-context
    options (e.g., temperature / stop sequences / metadata hints within model
    profile bounds); cannot override provider, model, credentials, or exceed
    configured output token ceilings.
  - `TurnCommitHook`: read-only notification at `before_provider` / commit
    boundaries with bounded usage/turn metadata (cannot mutate canonical
    history).
  - `HistoryProjector`: projects a bounded message view without mutating stored
    canonical history; fails open to unmodified history on error/timeout.
  - `ContextContributor` and `ToolOutputProcessor`: identical semantics and
    bounds to WASM v0.2.
- `EventObserver`:
  - Receives the redaction-safe `SmithEvent` v1 JSON projection (the same
    envelope emitted by `stream-json`), **never** raw unredacted canonical
    `RuntimeEvent`s or protected arguments/credentials.
  - Delivered via a bounded async `mpsc::channel` (e.g., 256 events) fed from a
    non-blocking `EventObserver::observe` bridge (matching `EventRing` in
    `crates/smith-runtime/src/host/observers.rs`) so the runtime hot path never
    blocks on IPC.

### 6. First-party TypeScript authoring DX & `/extensions reload`

- Provide `packages/smith-ext-sdk` (zero runtime dependencies, pure ESM
  TypeScript) with a minimal ergonomic API modeled on Pi's clarity:
  - `export default defineExtension({ id, description, capabilities, setup(ctx) { ... } })`
  - `ctx.registerTool(...)`, `ctx.registerCommand(...)`, `ctx.onEvent(...)`,
    `ctx.onContext(...)`, `ctx.onToolView(...)`, `ctx.onToolOutput(...)`,
    `ctx.registerStatus(...)`, `ctx.registerWatcher(...)`.
- Runner discovery: when a local extension or plugin declares a `.ts` / `.js`
  entrypoint (`"entry": "./index.ts"`), Smith resolves an installed runtime in
  deterministic order (`bun`, `node` >= 22.6 native strip-types, `deno`, or
  explicit user config `runtime = "..."` under `[extensions]`) and reports an actionable setup
  message if none is installed.
- Fast local dev/reload:
  - Local layout: `~/.smith/extensions/<name>/` (or single file
    `~/.smith/extensions/<name>.ts` with optional companion
    `<name>.ext.json` capability declaration; zero capabilities by default if
    omitted) and `.smith/extensions/<name>/` (project-scoped, hash-bound trust).
  - `/extensions` lists installed plugin modules + local extensions with tier,
    health, capabilities, and stderr diagnostics.
  - `/extensions reload` re-scans local extensions and triggers Smith's
    existing safe-boundary session rebuild when idle (or rejects with the
    standard idle-required local message during an active turn), stopping old
    extension processes cleanly and starting fresh ones.

## Alternatives Considered

- **Embed QuickJS + `oxc` inside the Rust binary**: Gives zero external runtime
  dependency and sub-millisecond calls, but directly contradicts
  `docs/spec/project.md` Principle 7, introduces a C build dependency
  (`rquickjs`) or slower pure-Rust interpreter (`boa_engine`), and cannot use
  existing npm packages. Deferred unless external runtime friction proves
  unacceptable.
- **WASM-only with `componentize-js` CLI**: Preserves a single `wasmtime`
  sandbox, but still requires a multi-second compile/componentize build step
  and produces multi-MB SpiderMonkey binaries per extension, preventing
  instant single-file editing and live agent self-extension. WASM remains the
  strictly sandboxed portable tier (and gains seam parity in Phase 4).
- **Allowing process extensions to register arbitrary custom TUI widgets in
  Phase 1**: Mixes protocol design with TUI layout/focus invariants. Separating
  declarative UI into Phase 2 keeps Phase 1 testable across both TUI and
  `smith -p` headless surfaces.

## Risks / Trade-offs

- **Subprocess ambient OS access**: Because Node/Bun/Python subprocesses are
  not syscall-sandboxed in Phase 1, a malicious process extension could read
  local files outside the broker even if `workspace_read = false`. Mitigated by
  (1) labelling the tier `process` (never `sandboxed`), (2) requiring explicit
  install/project trust identical to stdio MCP servers, (3) scrubbing Smith's
  resolved credentials from the child environment, and (4) keeping WASM as the
  syscall-sandboxed tier for untrusted marketplace plugins.
- **IPC latency on pipeline hooks**: `ContextContributor`, `ToolViewResolver`,
  and `ToolOutputProcessor` run on the turn path. Mitigated by persistent
  warm subprocesses (no per-call spawn), 500 ms strict deadlines, skipping
  unsubscribed phases (zero IPC when an extension didn't register that hook),
  and cached `StatusItem` reads.
- **Runtime availability for TypeScript**: Users without Bun, Node 22+, or Deno
  cannot run `.ts` extensions directly. Mitigated by supporting arbitrary
  explicit commands in manifests (`"command": [...]`) so any language works,
  and showing a clear diagnostic naming supported runtimes when a `.ts` file
  cannot start.

## Open Questions

- Should single-file `~/.smith/extensions/<name>.ts` without a sidecar
  manifest default to **zero** Smith broker capabilities (tools/commands/events/
  status only, no `model`/`session_history`/`session_notify`) so dropping a
  quick script requires zero capability confirmation, while adding capabilities
  uses `<name>.ext.json` or directory manifest? (Proposed: **yes**.)
- Should `ToolViewResolver` in Phase 1 also support declaring named mode
  presets (e.g., `/mode` switching) or keep Phase 1 strictly to per-turn
  narrowing via `ToolViewResolver` + executable slash commands that toggle
  extension state? (Proposed: **extension state + slash command** in Phase 1;
  mode presets can layer on top cleanly.)
