## ADDED Requirements

### Requirement: A working parent receives finished child results

Smith SHALL deliver a finished child's outcome to a parent that is serving a turn
on a model provider after its next tool step, before the next model request. The
delivery MUST be appended to the conversation without changing what was sent
before, and MUST NOT be repeated by a later turn.

#### Scenario: A child finishes while its parent works

- **GIVEN** a parent that spawned a child and goes on calling tools
- **WHEN** the child finishes
- **THEN** the parent's next request ends with the child's outcome
- **AND** no child-completion turn follows for it

#### Scenario: The parent has given its final answer

- **WHEN** the child finishes after the parent's last tool step
- **THEN** a child-completion turn delivers the outcome, as before

## MODIFIED Requirements

### Requirement: Delegation guidance favors completed outcome delivery

Smith's root delegation guidance SHALL tell the model to continue independent
work or end its turn and park while a child runs, receive completed outcomes
through automatic delivery, use `agent.wait` only to set a deadline at which it
wants to be woken, and use transcript inspection on demand for understanding or
diagnosis. It SHALL discourage repeated status/transcript polling and
repeated re-arming as a way to obtain completion and SHALL distinguish child
control from shell-task control.

The guidance and the `agent` results that start or re-arm child work SHALL
tell the model that ending its turn means ending the response with no further
tool calls, that a child's outcome reaches it only as a host message, between its
steps or starting a later turn, and that it must never write that message, announce an unreceived
completion, or guess a child's findings. The guidance SHALL require artifact
IDs to be copied exactly from a tool result or host message and SHALL say that
an `artifact not found` error means the ID is wrong, not that another guess
should be tried. The guidance SHALL NOT quote the host's delivery sentinels
(the child-completion prefix or internal-turn source kinds), so that those
strings keep identifying genuine host messages.

The guidance SHALL tell the parent to build on a child's report without reading its
sources again, to check only a claim that looks wrong, conflicts with another, or
carries a change it is about to make, and to review the diff and run the checks
once when a child changed files.

#### Scenario: The parent has no independent work remaining

- **GIVEN** a child is still running and no independent parent work remains
- **WHEN** Smith presents delegation guidance
- **THEN** the guidance directs the parent to end its turn and await automatic
  delivery, optionally after arming a wait deadline
- **AND** it does not direct repeated reads of partial child output

#### Scenario: The parent is woken by a wait timer

- **GIVEN** a wait-timeout continuation reports a child still running
- **WHEN** Smith presents delegation guidance
- **THEN** the guidance lets the parent re-arm, inspect, stop, or continue
- **AND** it does not suggest re-arming as the default

#### Scenario: The parent needs to stop a child

- **GIVEN** the parent is diagnosing a child rather than a background shell task
- **WHEN** Smith describes the available controls
- **THEN** it names `agent` action `stop` with the child ID
- **AND** it identifies `task_stop` as a shell-task operation

#### Scenario: The parent announces that it is waiting

- **GIVEN** the parent has spawned or followed up a child and has no
  independent work
- **WHEN** Smith presents delegation guidance and the `agent` result
- **THEN** both direct the parent to end its response with no further tool
  calls
- **AND** both forbid writing, predicting, or announcing the child's outcome
  before a host message delivers it

#### Scenario: The parent reads a child's artifact

- **GIVEN** a child-completion delivery named an artifact ID
- **WHEN** Smith presents delegation guidance
- **THEN** the guidance requires that ID to be copied exactly
- **AND** treats `artifact not found` as a wrong ID rather than a cue to retry
  with a constructed one

#### Scenario: Delivery sentinels stay unique

- **GIVEN** the root delegation guidance is in the parent's context
- **WHEN** a provider request is inspected for a child-completion or
  wait-timeout delivery
- **THEN** neither the child-completion prefix nor either internal-turn source
  kind appears in the guidance text

### Requirement: Terminal child completion may wake an idle parent

After injecting one or more terminal child outcomes, Smith SHALL attempt to
admit one attributed internal continuation only when the parent remains idle.
The continuation SHALL use the parent runtime, provider, model, profile,
context policy, and exact cache identity applicable at admission time; consume
all ready terminal outcomes in deterministic order; be attributed as
`delegation.child-completion`; and run through ordinary limits, context
planning, provider/tool policy, approvals, checkpoints, cancellation, retries,
usage accounting, and cache observation.

The continuation MUST NOT queue behind real user work, start concurrently with
another parent turn, or fabricate a user-role message.

#### Scenario: Parent is parked and idle

- **GIVEN** the parent is `parked-awaiting-child`
- **WHEN** a terminal child outcome is injected
- **THEN** Smith attempts one conditional internal continuation
- **AND** the parent can integrate the result without a new user message

#### Scenario: Parent is serving user input

- **GIVEN** a child completes while the parent processes a real user turn
- **WHEN** the outcome is injected
- **THEN** Smith starts no competing internal turn
- **AND** the outcome joins that turn after its next tool step, or stays protected
  for a later turn when there is none

#### Scenario: Several outcomes are ready at admission

- **GIVEN** multiple terminal outcomes are ready while the parent is idle
- **WHEN** one child-completion continuation is admitted
- **THEN** it consumes every ready outcome in deterministic order
- **AND** Smith does not create one provider turn per child by default
