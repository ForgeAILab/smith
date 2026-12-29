## ADDED Requirements

### Requirement: Installed skills load only when asked for

Smith SHALL load an installed skill's instructions without a request from the
agent only when the user's message contains the skill's full name or invokes it as
a command. Words shared with a skill's description MUST NOT load it. The agent
SHALL still be able to find the skill by name and description with
`registry.search` and activate it.

#### Scenario: An order shares words with a description

- **GIVEN** an installed skill described as "delegates all code writing"
- **WHEN** the user sends a long order about writing code that does not name it
- **THEN** the first request does not contain the skill's instructions

#### Scenario: The user names a skill

- **WHEN** the user writes "use spec-toolkit for this"
- **THEN** the first request contains the instructions of `spec-toolkit`
