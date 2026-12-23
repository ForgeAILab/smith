---
created_at: 2026-11-27T23:25:00Z
updated_at: 2026-11-28T03:56:56Z
---

## Why

Smith's compiled Rust modules and WASM Component Model host (`smith:module@0.2.0`)
provide strong capability isolation, but authoring even a small workflow
extension requires a Rust/WASM build pipeline, componentisation, and an
out-of-session plugin install, while the external module surface currently omits
executable slash commands, four of Agent Runtime's six harness pipeline phases,
and push-based event observers. To reach Pi- and DSH-level extensibility without
embedding a JavaScript VM in the Rust core (`docs/spec/project.md` Principle 7)
or abandoning Smith's least-privilege trust model, Smith needs a
capability-brokered subprocess extension host with a first-party TypeScript
runner, full module seam coverage, and a fast local dev/reload loop.

## What Changes

- **Process extension host (`crates/smith-process-host`)**: Implement the
  versioned newline-delimited JSON-RPC 2.0 subprocess protocol reserved in
  `docs/extensions.md` as an adapter onto the existing `smith_module::Module`
  contract. Subprocess extensions run under the existing Unix watchdog, have
  resolved Smith credentials scrubbed from their environment, have stderr
  captured and redacted off-terminal, and access Smith services (workspace/data
  files, KV, HTTP, session history, model `complete`) through the shared
  capability broker. They are labelled with a distinct `ProcessHost` trust tier
  and never misrepresented as syscall-sandboxed WASM.
- **First-party TypeScript extension runner & SDK (`packages/smith-ext-sdk`)**:
  Provide a thin TypeScript authoring SDK (`defineExtension`) and stdio runner
  invoked via the user's installed Node, Bun, or Deno runtime (while keeping the
  JSON-RPC wire protocol language-neutral for Python, Go, or Rust subprocesses).
- **Executable module commands**: Extend `ModuleContribution::Command` with an
  optional typed command handler returning bounded `CommandOutcome` values
  (`LocalMessage`, `LocalReport`, `SubmitPrompt`, `Error`) dispatched through
  `smith-client`'s single command registry under `<extension>:<command>`
  namespacing without shadowing built-in commands.
- **Expanded harness pipeline and push observer seams**: Expose the remaining
  Agent Runtime pipeline phases (`ToolViewResolver`, `ModelInterceptor`,
  `TurnCommitHook`, `HistoryProjector`) and a bounded, redaction-safe
  `SmithEvent` observer push channel across the module boundary, keeping
  pipeline ordering runtime-owned and failure-isolated.
- **Fast local extension dev & reload loop**: Discover local extensions under
  `~/.smith/extensions/` and `.smith/extensions/` (project extensions gated by
  hash-bound trust, user extensions reviewed when manifest/capabilities change)
  and add `/extensions` (listing, trust, and `/extensions reload`) backed by
  Smith's existing safe-boundary session rebuild.
- **Plugin bundle declarations**: Allow `.smith-plugin/plugin.json` `modules`
  entries to declare a `"process"` module alongside existing `"wasm"` modules,
  bound to the plugin's whole-directory digest and capability confirmation flow.

## Out of Scope (Follow-up Phases)

- **Phase 2 (Declarative Interactive UI & Themes)**: Interactive extension
  prompts (`ui.confirm`, `ui.select`, `ui.input`, `ui.form`), declarative
  anchored/side panels beyond `StatusItem`, custom tool-call display blocks, and
  data-driven TOML themes.
- **Phase 3 (Bidirectional RPC Server — `smith serve`)**: Full bidirectional
  JSON-RPC daemon/stdio server over `SmithEvent` v1 enabling DSH-style
  replaceable TUIs, web workbenches, and remote approval/questionnaire
  responders.
- **Phase 4 (WASM `v0.3` Parity & Ecosystem Tooling)**: Bringing
  `smith:module@0.3.0` WIT to parity with Phase 1–2 seams and adding
  `smith ext init` / `smith ext check` scaffolding.
- **Embedding a JS/Lua VM in the Rust core** (explicitly rejected per
  `docs/spec/project.md` Principle 7).
- **Replacing built-in tools, providers, approval gates, or keybindings** from
  user-installed extensions (remains compiled-in only).

## Impact

- Affected specs: `extension-system`, `configuration`, `client-surfaces`
- Affected code:
  - `crates/smith-module` (executable command contribution, `ModuleTrust` /
    `ModuleOrigin::ProcessHost`, shared broker traits)
  - `crates/smith-process-host` (new workspace crate: versioned JSON-RPC 2.0
    stdio protocol, watchdog/stderr wiring, broker adapter, health/deadline
    bounds)
  - `crates/smith-wasm-host` (extract shared capability-broker logic into a
    reusable crate or module used by both WASM and process hosts)
  - `crates/smith-plugin` (`process` module manifest declarations and capability
    review)
  - `crates/smith-config` (local extension discovery, trust record kind, user
    capability narrowing)
  - `crates/smith-runtime` (module wiring for `ProcessHost` tier, redaction-safe
    observer projection, executable command bridge)
  - `crates/smith-client` (unified command registry entry for executable module
    commands, `/extensions` command and typed report)
  - `crates/smith-cli` (local command dispatch, watchdog/stderr reuse,
    `/extensions reload` safe-boundary rebuild, `smith config modules` /
    `smith plugin` output)
  - `packages/smith-ext-sdk` (first-party TypeScript SDK and stdio runner)
  - `docs/extensions.md`, `docs/guides/extending.md`, `examples/`
