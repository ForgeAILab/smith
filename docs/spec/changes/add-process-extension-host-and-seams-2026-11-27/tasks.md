---
created_at: 2026-11-27T23:25:00Z
updated_at: 2026-11-28T03:56:56Z
completed_at: 2026-11-28T03:56:56Z
---

## 1. Shared Broker & Module Contract Extensions

- [x] 1.1 Extract transport-independent capability-broker logic (`fs`, `kv`,
  `http`, `session_history`, `model.complete`, `log`, payload bounds) from
  `crates/smith-wasm-host/src/broker.rs` into a shared internal broker module
  or crate reused by both WASM and process hosts without regressing existing
  WASM tests.
- [x] 1.2 Extend `crates/smith-module` with `ModuleOrigin::ProcessHost`,
  executable `SlashCommand` handler (`ModuleCommandHandler` and bounded
  `CommandOutcome`), and non-widening guards for `ToolViewResolver` /
  `ModelInterceptor`.
- [x] 1.3 Wire `ModuleTrust::ProcessHost` (`BrokeredProcess`) provenance,
  contribution evidence, and conservative unreviewed tool authority floor in
  `crates/smith-runtime/src/factory/modules.rs` (ensuring `ProcessHost` is
  never labelled `Sandboxed` and never bypasses posture or approval floors).

## 2. Process Extension Host (`crates/smith-process-host`)

- [x] 2.1 Create `crates/smith-process-host` with workspace lints
  (`unsafe_code = "forbid"`), implementing the versioned `smith-ext/1`
  newline-delimited JSON-RPC 2.0 protocol with strict 1 MiB message bounds and
  handshake version checking.
- [x] 2.2 Reuse the Unix watchdog (`mcp_watchdog`), credential env scrubbing
  (`Command::env_remove`), and off-terminal redacted stderr draining/tailing
  for every spawned extension process.
- [x] 2.3 Implement bidirectional host-broker RPC handlers (`host/fs.read`,
  `host/fs.write`, `host/kv.get`, `host/kv.set`, `host/http`,
  `host/session.history`, `host/model.complete`, `host/log`) enforcing exact
  capability grants, user narrowing, and deadlines.
- [x] 2.4 Implement `smith_module::Module` adapters for tools, executable
  slash commands, all six `PipelineComponent` phases (`HistoryProjector`,
  `ContextContributor`, `ToolViewResolver`, `ModelInterceptor`,
  `ToolOutputProcessor`, `TurnCommitHook`), `ModuleWatcher`, cached
  `StatusSource`, and a non-blocking bounded `EventObserver` fed with
  redaction-safe `SmithEvent` v1 projections.
- [x] 2.5 Enforce per-phase deadlines, crash/EOF/timeout recovery, and the
  existing three-consecutive-failure `ModuleHealth` disablement rule with
  conformance tests using deterministic mock subprocess fixtures.

## 3. Plugin Manifests, Local Discovery & Trust

- [x] 3.1 Extend `crates/smith-plugin/src/modules.rs` to scan `"process"`
  module entries in `.smith-plugin/plugin.json` (explicit `command`/`args` or
  confined `./`-relative `entry` script + `capabilities`), binding both bytes
  and command/capabilities to the plugin bundle digest and install/update
  review text.
- [x] 3.2 Add local extension discovery under `~/.smith/extensions/` (user
  layer) and `.smith/extensions/` (project layer, hash-bound trust gated) in
  `crates/smith-config` and `crates/smith-cli`, reusing the forward-compatible
  trust store format.
- [x] 3.3 Support user-layer capability narrowing and model limit ceilings for
  process modules and local extensions while ignoring and reporting project or
  profile attempts to widen grants.

## 4. Unified Command Registry, `/extensions` & Safe-Boundary Reload

- [x] 4.1 Register executable module slash commands into `smith-client`'s
  single command registry under `<extension>:<command>` without shadowing
  built-in or unprefixed user commands, exposing them in `/`, `Ctrl+P`,
  `/help`, and headless `smith -p "/<ext>:<cmd>"`.
- [x] 4.2 Dispatch `CommandOutcome` (`Message`, `SubmitPrompt`, `NoOp`) in
  `crates/smith-cli/src/local_command.rs` and headless submission, keeping
  local messages out of canonical model history and routing submitted prompts
  through the ordinary turn path.
- [x] 4.3 Add `/extensions` (listing local and plugin extensions with tier,
  health, capabilities, and stderr tails), `/extensions trust <name>` for
  project extensions, and `/extensions reload` triggering Smith's safe-boundary
  session rebuild (idle-only, with clean process shutdown and rollback on
  failure).

## 5. TypeScript Authoring SDK, Examples & Docs

- [x] 5.1 Create `packages/smith-ext-sdk` (zero-dependency TypeScript SDK +
  `smith-ext/1` stdio runner) supporting Bun, Node 22+, and Deno runtime
  resolution with clear diagnostics when no runtime is available.
- [x] 5.2 Add end-to-end example TypeScript extensions under `examples/`
  (e.g., an executable `/review-mode` workflow extension combining a command,
  `ToolViewResolver`, `ContextContributor`, `EventObserver`, and `StatusItem`,
  plus a tool + `complete` example).
- [x] 5.3 Update `docs/extensions.md`, `docs/guides/extending.md`, and add
  `docs/process-extensions.md` documenting trust tiers, protocol `smith-ext/1`,
  and local dev/reload.

## 6. Verification Gate

- [x] 6.1 Run `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  targeted unit/integration/replay tests across `smith-module`,
  `smith-wasm-host`, `smith-process-host`, `smith-plugin`, `smith-config`,
  `smith-runtime`, `smith-client`, `smith-cli`, feature-free build check, and
  TypeScript SDK integration tests against a fake provider.
