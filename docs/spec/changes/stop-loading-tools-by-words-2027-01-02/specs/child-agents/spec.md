## ADDED Requirements

### Requirement: A root session that delegates holds agent from its first request
Smith SHALL send the `agent` tool in every request of a root session whose effective profile has delegation on and whose limits admit `tool:agent`, from the first request, whatever the user's message says and in every effort mode. The delegation guidance and the `agent` tool SHALL be sent together or both be absent. A child session, a profile with delegation off, and a profile or session that denies `tool:agent` SHALL receive neither. A session on a `cli/*` model SHALL keep its own tools and receive `agent` through the bridge as before. The line that names the tools the agent can activate SHALL NOT name `agent` in a session that already holds it.

#### Scenario: Default profile
- **GIVEN** a root session of a profile that does not set `delegation`
- **WHEN** the first message is "Say hi."
- **THEN** the first request holds the `agent` tool and the delegation guidance
- **AND** the line of activatable tools does not name `agent`

#### Scenario: Delegation is off
- **GIVEN** a profile with `delegation = false`
- **WHEN** the first message is "Please review this."
- **THEN** the first request holds neither the `agent` tool nor the delegation guidance

#### Scenario: The profile denies the tool
- **GIVEN** a profile with `capabilities.deny = ["tool:agent"]`
- **WHEN** the first message is "Please review this."
- **THEN** the first request holds neither the `agent` tool nor the delegation guidance

#### Scenario: A child
- **GIVEN** a child whose profile has delegation on
- **WHEN** the child's requests are sent
- **THEN** none of them holds the `agent` tool

#### Scenario: A CLI model
- **GIVEN** a root session on a `cli/*` model with delegation on
- **WHEN** a turn runs
- **THEN** the CLI keeps its own tools
- **AND** `agent` is bridged as before this change

#### Scenario: Ultra
- **GIVEN** a root session of a profile that delegates
- **WHEN** the user switches to Ultra and back
- **THEN** the tool list holds `agent` before, during and after

### Requirement: A saved session gains agent once
When a session saved by a build from before this rule is resumed, Smith SHALL add `agent` to its tools once under the same rule and SHALL keep every tool the session had loaded whose definition is unchanged. Smith MUST NOT change the checkpoint schema version, the turn transition revision or the saved form of the loaded tools for this.

#### Scenario: An old session without agent
- **GIVEN** a session saved by the earlier build whose tools do not include `agent`
- **WHEN** it is resumed and answers two more messages
- **THEN** each request holds `agent` exactly once
- **AND** a second resume adds nothing

#### Scenario: An old session that loaded tools by a word
- **GIVEN** a session saved by the earlier build that started with "Reply as json." and holds seven extra tools
- **WHEN** it is resumed
- **THEN** every one of the seven whose definition is unchanged is still in the tool list
- **AND** `agent` is among them once

#### Scenario: A finished session still resumes
- **GIVEN** a session saved by the earlier build whose last turn finished
- **WHEN** the new build resumes it
- **THEN** it resumes without a compatibility error
