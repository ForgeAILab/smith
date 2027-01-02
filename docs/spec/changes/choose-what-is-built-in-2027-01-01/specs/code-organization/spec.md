## ADDED Requirements

### Requirement: MCP and CLI agents are optional cargo features

The `smith-cli` crate SHALL expose the cargo features `mcp` and `cli-agents`,
both in its default set. `mcp` SHALL gate Smith's MCP client and its
dependency on `agent-runtime-mcp`. `cli-agents` SHALL gate the execution of
installed coding agents (`cli/*` models), the bridge that serves Smith's tools
to them, the `command-jsonl` provider, and the Agent Runtime features they
need. Neither feature MAY require the other, and `wasm-modules` SHALL enable
`mcp`. In `smith-runtime`, `agent-runtime-mcp` and `rmcp` MUST be optional
production dependencies owned by these features. No other workspace crate MAY
take either as a production dependency, except the WASM host crate, which is
itself behind `wasm-modules`; test-only dependencies are permitted. A build
with both off MUST compile, start a session with the core tools, and carry no
MCP protocol crate. Architecture tests SHALL check these rules from manifests.

#### Scenario: Default build

- **WHEN** `smith-cli` is built with its default features
- **THEN** `mcp` and `cli-agents` are on
- **AND** MCP servers, `cli/*` models and `command-jsonl` providers work as
  they did before these features existed

#### Scenario: Build with both off

- **WHEN** `smith-cli` is built with default features disabled
- **THEN** neither `rmcp` nor `agent-runtime-mcp` is in the graph of normal
  (non-test) dependencies
- **AND** the binary starts a session with the core tools

#### Scenario: One feature alone

- **WHEN** `smith-cli` is built with default features disabled and
  `cli-agents` enabled
- **THEN** the build succeeds without `agent-runtime-mcp`
- **AND** a `cli/*` model is offered Smith's tools other than MCP server tools

#### Scenario: A gated dependency becomes unconditional

- **GIVEN** a contributor makes `rmcp` a required dependency of
  `smith-runtime`
- **WHEN** the architecture tests run
- **THEN** they fail naming the crate and the dependency

### Requirement: Runtime crates are taken without default features

Every Agent Runtime dependency line in the workspace manifest SHALL set
`default-features = false`, and each Smith crate SHALL name the runtime
features it uses. The workspace line for `smith-runtime` SHALL do the same, so
that only `smith-cli`'s features decide what a build contains. Architecture
tests SHALL check these lines.

#### Scenario: The runtime gains a default feature

- **GIVEN** a later Agent Runtime release turns a new feature on by default
- **WHEN** Smith pins that release without naming the feature
- **THEN** the feature is not in Smith's build

#### Scenario: A line inherits defaults

- **GIVEN** a contributor removes `default-features = false` from a runtime
  dependency line
- **WHEN** the architecture tests run
- **THEN** they fail naming the line

### Requirement: The runtime's session journal engine is not built into Smith

Smith MUST NOT enable Agent Runtime's `journal` feature in any build, because
Smith saves sessions through its own session and checkpoint stores. Smith's
own event journal file is not part of that feature and SHALL stay. A test-only
dependency MUST NOT switch on the runtime's `journal` or `lcm` feature, so
that tests run the runtime that ships.

#### Scenario: Released build

- **WHEN** the feature graph of `smith-cli` is resolved without test
  dependencies
- **THEN** `agent-runtime-core` has no `journal` feature

#### Scenario: Test build

- **WHEN** the feature graph of the workspace is resolved with test
  dependencies
- **THEN** `agent-runtime-core` still has no `journal` feature
- **AND** `agent-runtime` has no `lcm` feature

#### Scenario: A session saved before the change

- **GIVEN** a session saved by a Smith build that compiled the journal engine
- **WHEN** a build without it resumes that session
- **THEN** the session resumes as before

### Requirement: Feature gates are built in both states in CI

CI SHALL build and test `smith-cli` with its default features and with
default features disabled on every leg, and SHALL run the minimal smoke script
there. On one leg CI SHALL also check `mcp` alone and `cli-agents` alone. CI
MUST NOT need a leg for every combination of features.

#### Scenario: Shared code breaks the minimal build

- **GIVEN** a change that uses an MCP type outside the `mcp` gate
- **WHEN** CI runs
- **THEN** the minimal build fails on every leg

#### Scenario: One block only compiles beside the other

- **GIVEN** a change after which the CLI bridge compiles only when `mcp` is
  also on
- **WHEN** CI runs
- **THEN** the check of `cli-agents` alone fails

### Requirement: A size gate has a measured saving

A cargo feature that exists to leave a block out of the binary SHALL have a
recorded measurement: the same release build, tallied by crate, before and
after the block is left out. A gate that saves less than 1% of the default
binary MUST NOT be merged without the owner's decision. Gates that share a
dependency which leaves only when all of them are off SHALL be judged
together, on the build with all of them off. Features that exist for a
user-visible switch, such as the module features, are exempt.

#### Scenario: A gate is measured

- **WHEN** a new size gate is proposed for merge
- **THEN** its change folder records the default binary's size with and
  without the block, and the command that produced it

#### Scenario: Two gates share a package

- **GIVEN** `mcp` and `cli-agents`, which both use `rmcp`
- **WHEN** their saving is judged
- **THEN** the number compared with 1% is the build with both off
- **AND** each gate's own part is recorded beside it

#### Scenario: A gate saves too little

- **GIVEN** a measured saving under 1% of the default binary
- **WHEN** the gate is ready to merge
- **THEN** the number goes to the owner first
- **AND** without a decision the code stays always compiled
