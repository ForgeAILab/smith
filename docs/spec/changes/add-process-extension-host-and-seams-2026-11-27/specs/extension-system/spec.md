## MODIFIED Requirements

### Requirement: Multiple extension tiers without unstable native loading

Smith SHALL support trusted compile-time Rust registration, MCP, a sandboxed
WASM component host, and a capability-brokered subprocess extension host. It
MUST NOT load arbitrary Rust dynamic libraries as a stable extension ABI. Both
the WASM host and the subprocess extension host SHALL implement the same
versioned contribution contract as compiled-in modules without changing
agent-loop semantics.

#### Scenario: Register an MCP tool server

- **GIVEN** a trusted extension manifest declares an MCP server
- **WHEN** its process and tool schemas initialize successfully
- **THEN** Smith registers the MCP tools through the shared ability/tool
  registry
- **AND** applies the same approval and attribution rules as built-ins

#### Scenario: Same contract across tiers

- **GIVEN** a compiled-in module, a WASM module, and a subprocess extension
  that each contribute one tool
- **WHEN** all three are mounted
- **THEN** all three tools are registered through the same registry path
- **AND** all three modules appear in the same module listing with their
  respective tier (`built-in`/`third-party`, `sandboxed`, or `process`)

### Requirement: Native registration is trusted embedding only

In-process Rust provider, tool, and host-service registration SHALL be
classified as a trusted native embedding tier and MUST NOT be described or
configured as sandboxed user plugin execution. A module crate that a build
adds to the compiled-in module list SHALL be trusted native, and when it is
not part of Smith's own source it MUST be recorded and listed with a
third-party provenance naming its crate. User-installed executable
extensions that are not compiled in MUST run either in the sandboxed WASM
component host or in the separate-process extension host; Smith MUST NOT load
user-installed native dynamic libraries or embed a JavaScript VM in the Rust
core. A subprocess extension MUST be labelled with its process tier and MUST
NOT be described as syscall-sandboxed WASM.

#### Scenario: Embedder supplies an in-process tool

- **GIVEN** a trusted host supplies an `Arc<dyn Tool>` during harness resolution
- **WHEN** Smith composes the runtime
- **THEN** composition evidence labels the module trusted native
- **AND** Smith makes no claim that syscalls from that code are mediated

#### Scenario: User manifest requests native loading

- **GIVEN** a user-installed extension manifest requests an in-process native
  library
- **WHEN** Smith resolves the module
- **THEN** Smith rejects the unsupported execution tier
- **AND** directs the extension to the WASM component host or the process
  extension host

#### Scenario: Declarative panel is rendered

- **GIVEN** an external extension contributes bounded declarative panel data
- **WHEN** a client renders it
- **THEN** the extension receives no renderer memory or runtime handle
- **AND** presentation failure cannot mutate canonical session state

#### Scenario: Third-party crate is compiled in

- **GIVEN** a build adds a module crate that is not part of Smith's source
  to the compiled-in module list
- **WHEN** Smith composes the runtime with that module mounted
- **THEN** composition evidence labels it trusted native with third-party
  provenance naming the crate
- **AND** every module listing marks it as third-party
- **AND** Smith makes no claim that its code is mediated

#### Scenario: Subprocess extension provenance is honest

- **GIVEN** a trusted plugin declares a subprocess extension
- **WHEN** Smith composes the runtime and renders `/modules` or `/extensions`
- **THEN** composition evidence and listings label it as the process tier
- **AND** do not label it as syscall-sandboxed WASM

## ADDED Requirements

### Requirement: Capability-brokered subprocess extension host

Smith SHALL provide a versioned, language-neutral JSON-RPC 2.0 subprocess
extension protocol (`smith-ext/1`) over newline-delimited stdio that adapts
each trusted subprocess extension onto the `smith_module::Module` contract.
Every spawned extension process SHALL run under Smith's Unix watchdog so it
cannot outlive Smith, SHALL have resolved Smith credentials scrubbed from its
environment, and SHALL have its stderr captured, ANSI-stripped, secret-redacted,
logged, and retained as a bounded tail off the terminal.

Every call between Smith and a subprocess extension SHALL be bounded by a
1 MiB message limit and a per-phase deadline. Every Smith host service call
(`fs.read`, `fs.write`, `kv.get`, `kv.set`, `http`, `session.history`,
`model.complete`, `log`) MUST pass through the shared capability broker and
enforce the extension's granted capabilities, user narrowing, and spend limits.
Tools contributed by a subprocess extension MUST remain subject to the
conservative unreviewed tool authority floor and Smith's ordinary approval
path. A crash, EOF, timeout, invalid message, or oversized payload MUST fail
only that invocation, record a diagnostic with retained stderr, and disable the
extension for the session after three consecutive failures.

#### Scenario: TypeScript subprocess extension mounts and serves a tool

- **GIVEN** a trusted TypeScript extension using the first-party SDK registers
  a tool and a status item
- **WHEN** Smith composes the runtime and the model calls the tool
- **THEN** Smith spawns the extension under the watchdog with scrubbed
  credentials
- **AND** dispatches the tool through the shared ability registry under the
  conservative unreviewed authority floor
- **AND** updates the cached status item without entering IPC during TUI
  rendering

#### Scenario: Subprocess extension calls ungranted broker service

- **GIVEN** a subprocess extension granted no `model` or `session_history`
  capability
- **WHEN** it invokes `host/model.complete` or `host/session.history`
- **THEN** the broker refuses the request with a typed capability-denied error
- **AND** no provider request or history read occurs

#### Scenario: Subprocess extension crashes or hangs

- **GIVEN** a subprocess extension exits unexpectedly or exceeds its 5-second
  tool deadline
- **WHEN** Smith processes the failure
- **THEN** the tool call returns a recoverable tool error and the session
  continues
- **AND** the last stderr lines are retained for `/extensions` diagnostics
- **AND** three consecutive failures disable the extension for the session

#### Scenario: Smith is SIGKILLed while a subprocess extension is running

- **GIVEN** a subprocess extension is active in a session
- **WHEN** the Smith process is terminated with SIGKILL
- **THEN** the watchdog terminates and reaps the extension process within 5
  seconds

### Requirement: Executable module slash commands

A module (compiled-in or subprocess) SHALL be able to contribute executable
slash commands alongside static file commands. Each executable command SHALL be
registered in `smith-client`'s single command registry under a qualified
`<extension>:<command>` name and MUST NOT shadow built-in commands or
unprefixed user commands. Executing a module command MUST return a bounded
`CommandOutcome` (`Message`, `SubmitPrompt`, or `NoOp`). A `Message` outcome
SHALL render inline as a local result excluded from canonical model history; a
`SubmitPrompt` outcome SHALL submit an ordinary user turn through the normal
submission and approval path and MUST NOT forge assistant or system history.

#### Scenario: Executable command returns a local report

- **GIVEN** a mounted extension registers executable command `my-ext:summary`
- **WHEN** the user runs `/my-ext:summary --brief`
- **THEN** Smith invokes the extension's command handler within its deadline
- **AND** renders the returned message inline in the transcript
- **AND** emits no provider request and appends nothing to canonical model
  history

#### Scenario: Executable command submits a prompt turn

- **GIVEN** a mounted extension registers executable command `my-ext:ship`
- **WHEN** the user runs `/my-ext:ship auth`
- **THEN** the handler returns a bounded prompt string
- **AND** Smith submits that text as an ordinary user prompt subject to normal
  approvals and limits

#### Scenario: Extension command collides with a built-in name

- **GIVEN** an extension registers a command named `status`
- **WHEN** the command catalog resolves
- **THEN** it is registered only as `<extension>:status`
- **AND** built-in `/status` remains unchanged

### Requirement: Full harness pipeline and redaction-safe push observers for extensions

The subprocess extension host SHALL support all six Agent Runtime harness
pipeline phases (`HistoryProjector`, `ContextContributor`, `ToolViewResolver`,
`ModelInterceptor`, `ToolOutputProcessor`, `TurnCommitHook`) and redaction-safe
push-based `EventObserver` subscriptions, adapting each to Agent Runtime's
shared contracts.

`ToolViewResolver` contributions from non-native extensions MUST only narrow
the tool view (deny additional tools) and MUST NOT re-enable tools denied by
posture, capability limits, or user configuration. `ModelInterceptor`
contributions MUST only patch an explicit allowlist of bounded non-context
options and MUST NOT change provider, model, credentials, or exceed resolved
token ceilings. `EventObserver` subscriptions MUST receive only the
redaction-safe `SmithEvent` v1 projection over a bounded asynchronous queue so
slow extensions never block Agent Runtime's synchronous event emission path.

#### Scenario: Extension narrows tool view to implement a custom mode

- **GIVEN** a subprocess extension registers a `ToolViewResolver` and a command
  that toggles review-only state
- **WHEN** the user toggles review-only mode and starts a turn
- **THEN** the resolver denies `edit` and `shell` for that turn
- **AND** an attempt to allow a tool already denied by read-only posture is
  ignored by the host

#### Scenario: Extension observes redaction-safe events without stalling runtime

- **GIVEN** a subprocess extension subscribes to `EventObserver` and stalls
  reading stdin
- **WHEN** a burst of runtime events emits
- **THEN** Agent Runtime's emission path does not block
- **AND** the bounded observer queue drops oldest or marks lag while keeping
  protected arguments and secrets redacted in every delivered event

#### Scenario: Failing pipeline hook fails open without corrupting the turn

- **GIVEN** a subprocess `HistoryProjector` or `ModelInterceptor` times out
  after 500 ms
- **WHEN** the turn is planned
- **THEN** Smith skips that hook's patch, records a diagnostic, and proceeds
  with the unmodified request
