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

## MODIFIED Requirements

### Requirement: Module selection is configuration

Smith SHALL decide which modules mount from `modules.<id>.enabled`,
resolved through the ordinary layered resolution with provenance, so that a
profile, a project file, or a session override can carry its own module set.
When no layer sets the key, the module's declared default applies. A command
line, environment, or session setting naming an id that no known module has
MUST be rejected with the list of known ids. A configuration file naming such
an id MUST be reported with its source and the known ids, MUST NOT affect any
module, and MUST NOT stop Smith from starting, because a user file is shared by
projects that hold different local extensions and outlives removed ones. Local
extensions SHALL be known from the resolved project root, wherever below it
Smith starts. A module that is switched on but not compiled into the running
binary MUST be reported and MUST NOT be treated as mounted.

#### Scenario: Module value is explained

- **GIVEN** `modules.image-generation.enabled = false` in the user
  configuration
- **WHEN** configuration resolves
- **THEN** `image-generation` is off
- **AND** its provenance names the user file and that key

#### Scenario: Profile carries its own module set

- **GIVEN** the user file turns `image-generation` on
- **AND** the selected profile turns it off
- **WHEN** configuration resolves
- **THEN** `image-generation` is off
- **AND** its provenance names the profile

#### Scenario: Unknown module id in a file

- **GIVEN** a configuration file sets `modules.nope.enabled = true`
- **WHEN** Smith starts
- **THEN** it reports `nope`, the file, and the known module ids
- **AND** the session starts

#### Scenario: Unknown module id for one run

- **GIVEN** a command line, environment, or session setting names `nope`
- **WHEN** configuration resolves
- **THEN** resolution fails naming `nope`
- **AND** lists the known module ids

#### Scenario: Project extension is switched off from the user file

- **GIVEN** the user ran `/modules helper off` in the project that holds
  `helper`
- **WHEN** Smith starts in another project
- **THEN** the session starts and reports that the setting has no effect

#### Scenario: Module is on but not compiled in

- **GIVEN** a binary built without the `image-generation` module
- **AND** `modules.image-generation.enabled = true`
- **WHEN** Smith starts
- **THEN** the module is reported as not built
- **AND** the session starts without it
