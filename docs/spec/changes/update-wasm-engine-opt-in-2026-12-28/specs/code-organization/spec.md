## MODIFIED Requirements

### Requirement: The WASM host is an optional, isolated crate

The WASM component host SHALL live in its own crate, compiled only when the
`wasm-modules` cargo feature of `smith-cli` is enabled. That feature MUST be off
by default, so released builds carry no WASM engine, and CI SHALL test
`smith-cli` with it on. No other
workspace crate MAY take a WASM engine, or the host crate, as a production
dependency. A test-only dependency on the host crate is permitted. The host crate MUST depend on
the module contract crate and MUST NOT depend on `smith-tui` or `smith-cli`.
A build without the feature MUST compile, run, and report WASM modules as
not supported in that build. Architecture tests SHALL check these rules from
manifests.

#### Scenario: Default build

- **WHEN** `smith-cli` is built with its default features
- **THEN** no WASM engine crate is in the dependency graph
- **AND** a plugin's skills, commands, and MCP servers still work when the
  plugin also carries a WASM module

#### Scenario: Build without the feature

- **WHEN** `smith-cli` is built without `wasm-modules`
- **THEN** no WASM engine crate is in the dependency graph
- **AND** an installed WASM module is listed as not supported in this build

#### Scenario: Engine dependency leaks

- **GIVEN** a contributor adds a WASM engine as a production dependency of
  `smith-runtime`
- **WHEN** the architecture tests run
- **THEN** they fail naming the crate and the dependency
