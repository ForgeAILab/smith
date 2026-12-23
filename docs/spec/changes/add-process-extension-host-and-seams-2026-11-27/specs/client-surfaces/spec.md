## ADDED Requirements

### Requirement: Extension listing, trust, and safe-boundary reload commands

Smith SHALL expose `/extensions` in the unified command registry to list local
and plugin extensions with their tier, mount/health state, capabilities, and
bounded stderr failure tails, `/extensions trust <name>` to review and confirm
a project extension's hash-bound trust, and `/extensions reload` to re-scan
local extensions and apply changes at the next safe idle boundary. Reloading
MUST NOT interrupt an active turn, MUST cleanly shut down replaced extension
processes, and MUST roll back or report failed reloads without terminating the
session.

#### Scenario: User reloads local extensions after editing a TypeScript file

- **GIVEN** an interactive session is idle with `~/.smith/extensions/dev.ts`
  mounted
- **WHEN** the user edits `dev.ts` and runs `/extensions reload`
- **THEN** Smith shuts down the previous `dev` process, re-scans local
  extensions, rebuilds the session at the safe boundary, and mounts the updated
  contributions

#### Scenario: Reload requested while a turn is running

- **GIVEN** a model turn is actively streaming
- **WHEN** the user submits `/extensions reload`
- **THEN** Smith reports locally that reload requires an idle session
- **AND** does not interrupt the running turn or kill active extension
  processes

### Requirement: Executable extension commands join unified command discovery

Executable slash commands contributed by mounted modules SHALL appear in `/`
slash completion, `Ctrl+P`, and `/help` alongside built-in and file commands
using the single `smith-client` command registry. Invoking an executable
extension command in headless `smith -p "/<ext>:<cmd> [args]"` SHALL execute
its handler and either emit the bounded local result without a provider request
or run the returned prompt turn normally.

#### Scenario: Extension command appears in completion and help

- **GIVEN** a mounted extension registers `relay:ping`
- **WHEN** the user types `/relay` in the composer or runs `/help`
- **THEN** `/relay:ping` appears with its description from the unified command
  registry
- **AND** `Tab` completes it without executing it
