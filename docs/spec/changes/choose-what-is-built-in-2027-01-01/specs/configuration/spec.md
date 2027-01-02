## ADDED Requirements

### Requirement: Configuration means the same in every build

Smith SHALL accept the same configuration keys and values in every build. An
`[mcp]` table, a `[harness.<kind>]` table, a `cli/*` model id and a
`command-jsonl` provider MUST NOT be rejected as unknown by a build that
leaves `mcp` or `cli-agents` out, and MUST NOT stop a session that does not
use them. When the selected profile needs a block that is not built, Smith
SHALL stop before terminal or provider I/O with one line that names the
profile, what is missing, and the cargo feature to build with.

#### Scenario: An MCP table in a build without MCP

- **GIVEN** a build without `mcp`
- **AND** a configuration that declares two MCP servers
- **WHEN** Smith starts
- **THEN** the session starts and no server is started
- **AND** one notice says MCP is not in this build and names `--features mcp`

#### Scenario: The selected profile uses a CLI agent

- **GIVEN** a build without `cli-agents`
- **AND** the selected profile's model is `cli/claude-code/sonnet`
- **WHEN** Smith starts, interactively or with `-p`
- **THEN** it exits non-zero before the terminal starts
- **AND** prints one line with the profile, the model and
  `--features cli-agents`

#### Scenario: Another profile uses a CLI agent

- **GIVEN** a build without `cli-agents`
- **AND** a configuration whose selected profile uses an HTTP provider and
  whose other profile uses a `cli/*` model
- **WHEN** Smith starts
- **THEN** the session starts without a notice about the other profile
- **AND** the other profile is not offered to the model as a child

#### Scenario: The selected profile uses a command provider

- **GIVEN** a build without `cli-agents`
- **AND** the selected profile's provider has `kind = "command-jsonl"`
- **WHEN** Smith starts
- **THEN** it exits non-zero with the same line, naming
  `--features cli-agents`

#### Scenario: The same file in a default build

- **GIVEN** the configuration files of the scenarios above
- **WHEN** a build with default features starts
- **THEN** it behaves as it did before these features existed
