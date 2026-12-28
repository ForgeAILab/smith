## MODIFIED Requirements

### Requirement: Existing-child follow-up and interrupted-task resume are distinct

Smith SHALL use `follow_up` to start a new turn on an idle durable child, and
on a running child SHALL use it to deliver the text into that child's current
turn. It SHALL use explicit `resume` only to continue that child's interrupted
exact checkpoint. The `follow_up` result SHALL say whether it started a new task
or reached the running one. When the child finishes before the text is accepted,
Smith SHALL send it as an ordinary follow-up. A message to a running child SHALL
NOT consume a child turn or produce a second outcome. Startup, list, result, timeline, and inspection MUST NOT execute
provider or tool work. Unknown, legacy, terminal, or incompatible child IDs
MUST return structured results and MUST NOT fall back to spawn.

#### Scenario: Resume an interrupted child

- **GIVEN** a child process exited after a committed checkpoint and before its
  task completed
- **WHEN** the user explicitly confirms resume for that child
- **THEN** Smith continues the same child turn after the committed boundary
- **AND** does not consume another task slot or repeat committed work

#### Scenario: Follow up an unknown child

- **GIVEN** the root requests a follow-up for a child ID absent from its
  parent-scoped durable catalog
- **WHEN** Smith resolves the operation
- **THEN** it returns an unknown-child result
- **AND** creates no new child or provider request

#### Scenario: Redirect a running child

- **GIVEN** a child is running a tool
- **WHEN** the parent calls `follow_up` for it with a correction
- **THEN** the child's next model request in the same turn contains the
  correction after the tool result
- **AND** the result says the message reached the running task
- **AND** the parent receives one outcome for the task

#### Scenario: The child finishes first

- **GIVEN** a child completes while the parent's `follow_up` is being submitted
- **WHEN** the runtime refuses the text because no turn is active
- **THEN** Smith starts an ordinary follow-up task with the same text
- **AND** the result says a new task started

#### Scenario: A running child cannot take a message

- **GIVEN** a child running on an installed coding agent
- **WHEN** the parent calls `follow_up` for it
- **THEN** the result says the child cannot take messages while it runs
- **AND** suggests waiting for its outcome or stopping it
