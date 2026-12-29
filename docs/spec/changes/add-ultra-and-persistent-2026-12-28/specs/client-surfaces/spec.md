## ADDED Requirements

### Requirement: Ultra and Persistent change how the agent works

While `ultra` is selected and the session can delegate, Smith SHALL instruct the
main agent to delegate independent work to subagents without being asked. While
`persistent` is selected, Smith SHALL instruct it to continue until the user's
goal is met and checked, within the scope the user set. Each instruction MUST be
present only while its mode is selected, MUST NOT change during a turn, and MUST
NOT widen approval, sandbox, or delegation permissions. A mode SHALL NOT pass to
subagents. Choosing a mode SHALL show one line saying what it does and how to
stop it.

#### Scenario: Choosing Persistent

- **WHEN** the user runs `/effort persistent`
- **THEN** Smith says that it keeps working until the goal is met and checked,
  and that Esc stops it
- **AND** the footer shows `persistent`

#### Scenario: Leaving a mode

- **GIVEN** a session in `ultra`
- **WHEN** the user selects `high`
- **THEN** the next request has no delegation-without-asking instruction

#### Scenario: Approvals stay the same

- **GIVEN** a session in `persistent` that asks before shell commands
- **WHEN** the agent wants to run one
- **THEN** Smith asks as before

#### Scenario: A subagent started in Ultra

- **WHEN** the main agent starts a subagent
- **THEN** the subagent runs at its own profile's effort, without the instruction
