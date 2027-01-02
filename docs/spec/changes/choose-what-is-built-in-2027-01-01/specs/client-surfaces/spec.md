## ADDED Requirements

### Requirement: One line names what is not built

Smith SHALL answer every request for a block that is not in the build, from a
user, a configuration or a model, with one sentence of the form
`<what> is not in this build; build with --features <name>`. `/mcp`, profile
and model selection, a child call that names such a profile, the advisor
notice, plugin listings, the `/modules` refusal for a module that is not
built, and the private helper commands SHALL all use it. A refusal inside a
running session MUST leave the session and its current profile as they were.

#### Scenario: /mcp without MCP

- **GIVEN** a build without `mcp`
- **WHEN** the user runs `/mcp`
- **THEN** Smith shows the line naming `--features mcp`

#### Scenario: Choosing a CLI agent profile in a session

- **GIVEN** a build without `cli-agents` and a running session
- **WHEN** the user chooses a profile whose model is `cli/codex/gpt-6.3-astra`
- **THEN** Smith shows the line naming `--features cli-agents`
- **AND** the session stays on its current profile and does not exit

#### Scenario: A child agent on a CLI agent profile

- **GIVEN** a build without `cli-agents`
- **AND** a profile usable as a child whose model is `cli/*`
- **WHEN** the model names that profile in an `agent` call although it was
  not offered
- **THEN** the tool call fails with the line as its error
- **AND** the turn goes on

#### Scenario: A plugin that ships an MCP server

- **GIVEN** a build without `mcp` and a plugin with skills and one MCP server
- **WHEN** the plugin is installed and listed
- **THEN** its skills work
- **AND** its server is listed with the line

#### Scenario: A private helper command

- **GIVEN** a build without `cli-agents`
- **WHEN** `smith mcp-relay` is run
- **THEN** it prints the line and exits non-zero

#### Scenario: Resuming inside a CLI agent's tool call

- **GIVEN** a session saved while a CLI agent was calling a Smith tool
- **WHEN** a build without `cli-agents` resumes it
- **THEN** Smith refuses with the line and changes no file

### Requirement: The build's features are listed and unusable rows are not offered

`smith config modules` and `/modules` SHALL list the cargo features of the
running build (`mcp`, `cli-agents`, `wasm-modules`) as `built` or
`not built`, apart from the modules, and MUST NOT present them as modules or
offer a `modules.<id>` switch for them. A build without `cli-agents` MUST NOT
offer Smith's own `cli/*` catalog rows in the model picker, and MUST NOT offer
the model a child profile that needs `cli-agents`. A profile the user wrote
SHALL stay listed for the user.

#### Scenario: Minimal build listing

- **WHEN** `smith config modules` runs in a build with default features
  disabled
- **THEN** the output has the lines `mcp · not built` and
  `cli-agents · not built`

#### Scenario: Default build listing

- **WHEN** `smith config modules` runs in a build with default features
- **THEN** the output has the lines `mcp · built` and `cli-agents · built`

#### Scenario: The agent tool without CLI agents

- **GIVEN** a build without `cli-agents`
- **AND** two profiles usable as a child, one on a `cli/*` model
- **WHEN** Smith builds the `agent` tool for a session
- **THEN** the tool offers only the other profile

#### Scenario: The profile picker without CLI agents

- **GIVEN** a build without `cli-agents` and a user profile on a `cli/*` model
- **WHEN** the user opens the profile picker
- **THEN** the profile is listed

#### Scenario: Model picker without CLI agents

- **GIVEN** a build without `cli-agents`
- **WHEN** the user opens the model picker
- **THEN** no `cli/claude-code/…` or `cli/codex/…` row is listed
