## ADDED Requirements

### Requirement: Released binaries carry the default features

Every published Smith binary SHALL be built with `smith-cli`'s default
features, which include every first-party module, `mcp` and `cli-agents`, and
MUST NOT be built with a feature flag that adds or removes one. A release
SHALL publish one feature set for each platform. A test SHALL read the release
workflow and fail when a build command there names features.

#### Scenario: A release build

- **WHEN** the release workflow builds any platform artifact
- **THEN** its build command passes neither `--features` nor
  `--no-default-features`
- **AND** the binary runs MCP servers and `cli/*` models as released binaries
  did before

#### Scenario: A feature flag enters the release workflow

- **GIVEN** a change that adds `--no-default-features` to a release build
  command
- **WHEN** the tests run
- **THEN** they fail naming the workflow line

#### Scenario: A user wants a smaller binary

- **WHEN** a user wants Smith without MCP or CLI agents
- **THEN** the documented way is a source build with
  `--no-default-features` and the features they want
- **AND** no release archive or npm package selects a reduced build
