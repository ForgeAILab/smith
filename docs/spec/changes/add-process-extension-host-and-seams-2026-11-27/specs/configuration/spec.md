## ADDED Requirements

### Requirement: Process modules in plugin manifests and local extension directories

Smith SHALL support declaring subprocess modules in `.smith-plugin/plugin.json`
under `modules` with either an explicit command or a confined `./`-relative
script entrypoint (`entry`) plus `capabilities`, bound to the plugin bundle's
whole-directory digest and install/update review just like WASM modules.

Smith SHALL also discover local extensions from `~/.smith/extensions/` (user
layer) and `.smith/extensions/` (project layer). A single-file local extension
without a companion manifest SHALL default to zero broker capabilities. A
project-layer extension MUST remain inert until confirmed through hash-bound
project trust, and MUST remain inert in non-interactive `smith -p` runs when
untrusted. A user-layer extension whose declared capabilities widen MUST be
reviewed and confirmed before those new capabilities are granted.

#### Scenario: Plugin manifest declares a process module

- **GIVEN** a plugin bundle whose `.smith-plugin/plugin.json` declares a
  `process` module with `entry: "./ext.ts"` and `capabilities: { model: true }`
- **WHEN** the user runs `smith plugin add ./my-plugin`
- **THEN** the review names the process tier, the resolved command/entry, the
  requested `model` capability, and the bundle digest
- **AND** nothing runs until the user confirms

#### Scenario: Untrusted project extension is inert

- **GIVEN** a repository contains `.smith/extensions/helper.ts` with no trust
  record
- **WHEN** a session opens interactively or runs via `smith -p`
- **THEN** Smith does not spawn the extension
- **AND** reports it as untrusted with the command to review and trust it

#### Scenario: Single-file user extension defaults to zero broker capabilities

- **GIVEN** a user drops `~/.smith/extensions/quick.ts` with no manifest file
- **WHEN** Smith discovers it
- **THEN** it loads with zero broker capability grants (no `workspace_read`,
  `workspace_write`, `network`, `model`, `session_history`, or
  `session_notify`)
- **AND** any call to a gated host broker service is denied

### Requirement: User narrowing and runtime selection for process extensions

Smith SHALL allow user configuration to narrow any process module's or local
extension's granted broker capabilities, lower its `model_max_output_tokens` or
`model_max_calls_per_turn`, and configure the preferred JavaScript/TypeScript
runner via `extensions.runtime` under `[extensions]`. Repository and profile configuration MUST
NOT grant or widen capabilities, raise model limits, or override the user's
runner executable path; such settings MUST be ignored and reported.

#### Scenario: Project config attempts to widen a process extension grant

- **GIVEN** a project config file sets `model = true` or overrides
  `extensions.runtime`
- **WHEN** configuration resolves
- **THEN** the project overrides are ignored and reported in diagnostics
- **AND** the extension's effective grants remain unchanged

#### Scenario: User withholds a granted broker capability

- **GIVEN** a plugin process module was confirmed with `session_history = true`
- **WHEN** the user sets `session_history = false` in user configuration
- **THEN** `host/session.history` fails as ungranted
- **AND** `/extensions` and `/modules` show the capability as withheld by the
  user
