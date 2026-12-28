## ADDED Requirements

### Requirement: A child reports briefly to its parent

Smith SHALL tell every child agent, and no root agent, that its final message
goes to the parent agent and should give the result, the files it changed, the
checks it ran, and any open problem in about 250 words, unless the task asks
for a specific form or length. It SHALL say that the parent can ask for
more. A child on an installed coding agent SHALL receive the same instruction
where Smith supplies that agent's instructions.

#### Scenario: A child's prompt carries the instruction

- **WHEN** a parent spawns a child
- **THEN** the child's instructions contain the reporting rule once
- **AND** the root session's instructions do not

#### Scenario: The task asks for a long deliverable

- **GIVEN** a task that asks the child to return a complete document
- **WHEN** the child follows its instructions
- **THEN** the reporting rule yields to the task's requested form

## MODIFIED Requirements

### Requirement: Child-completion delivery is bounded but never refused for size

An automatic `delegation.child-completion` delivery SHALL be built within a
4 KiB report budget, or the effective `context.tool_output_inline_bytes` or
`limits.tool_output_limit_bytes` when either is smaller, so a long report does
not fill the parent's context.
Each completed child's reply
SHALL be delivered in full while it fits the remaining budget, in the
delivery's existing deterministic order; a reply of at most 1,024 bytes SHALL
always be delivered in full. Every reply longer than 1,024 bytes SHALL be
stored unchanged as an artifact owned by the parent session when the child
completes. A reply that does not fit SHALL be delivered as its first 1,024
bytes together with that artifact's reference. Smith MUST NOT refuse, defer,
or drop an admission because of the size of its replies, and an oversized
outcome MUST NOT delay the delivery of any other outcome.

#### Scenario: A long report is delivered as excerpt and reference

- **GIVEN** a parent that does not read its child's result
- **AND** the child's final reply is larger than the report budget
- **WHEN** the child completes and the parent is idle
- **THEN** one child-completion turn starts without a user turn
- **AND** it carries the start of the reply and a parent-owned artifact
  reference
- **AND** `artifact.read` on that reference returns the exact reply

#### Scenario: A reply within the budget is delivered whole

- **GIVEN** a child whose final reply fits the report budget
- **WHEN** its outcome is delivered automatically
- **THEN** the delivery contains the reply verbatim
- **AND** the delivery carries no excerpt marker or artifact reference for it

#### Scenario: A 30 KB report under default settings

- **GIVEN** default limits and a child whose final reply is 30,000 bytes
- **WHEN** its outcome is delivered automatically
- **THEN** the delivery contains the reply's first 1,024 bytes and its artifact
  reference, not the whole reply

#### Scenario: A long reply does not block a later child

- **GIVEN** a long-reply child completed while its delivery was pending
- **WHEN** a second child with a short reply completes
- **THEN** both outcomes are delivered
- **AND** the short reply is inline

#### Scenario: Several replies together exceed the budget

- **GIVEN** three children each with a reply under the budget but together
  over it
- **WHEN** their outcomes are delivered in one batch
- **THEN** replies are inlined in deterministic order while each fits the
  remaining budget
- **AND** each reply that does not fit is delivered as an excerpt and
  reference

#### Scenario: The session has no artifact store

- **GIVEN** a non-persistent session without an artifact store
- **WHEN** a reply larger than the budget is delivered
- **THEN** the delivery carries a bounded excerpt and points the parent to
  that child's result, which `agent result` returns under the ordinary
  output limits
- **AND** the admission is not refused

### Requirement: A child's reply read through the agent tool stays inline

When the parent calls `agent` with action `result`, Smith SHALL keep the
completed child's reply inline up to the resolved
`limits.tool_output_limit_bytes`, because the parent asked for all of it. An
`agent` `wait` that returns a completed child's reply SHALL follow the 4 KiB
report budget delivery uses, or the effective `context.tool_output_inline_bytes`
or `limits.tool_output_limit_bytes` when either is smaller, and above it SHALL
show the reply's beginning and say that
`agent` `result` returns the whole reply. A reply larger than the ceiling SHALL
follow the ordinary offloading rule.

#### Scenario: The parent asks for a 30 KB report

- **GIVEN** default limits and a completed child whose reply is 30,000 bytes
- **WHEN** the parent calls `agent` with action `result` for that child
- **THEN** the outcome holds the whole reply inline
- **AND** no artifact reference replaces it

#### Scenario: A wait finds a 30 KB report

- **GIVEN** the same child, whose outcome the parent has not received
- **WHEN** the parent calls `agent` with action `wait`
- **THEN** the outcome shows the reply's beginning, bounded by the report
  budget
- **AND** it says that `agent` `result` returns the whole reply

### Requirement: Root agents can inspect a child's committed conversation

Smith SHALL expose a root-only `agent` action `transcript` for the parent's
own direct children. By default the action SHALL return an outline: the ordered
entries of the canonical conversation, each as one short line with its entry
ID, role, kind, tool name, error state, and the start of its text, with
child/session identity, current lifecycle state, and stable pagination. An
optional `query` SHALL return only the entries whose accessible content
contains that text, ignoring case, each with a short excerpt around the match.
An optional `entry` SHALL return that entry's content. An outline or query page
SHALL stay within 4 KiB. Without a cursor, Smith SHALL return the newest
entries or matches that fit the page size and byte budget. Each page SHALL
list its entries in chronological order. `next_cursor` SHALL lead to the
next older page of the same snapshot and search, without skipping or
repeating entries. Smith SHALL omit `next_cursor` when no older entry or
match remains.

Accessible content SHALL include the delegated task, assistant messages,
reasoning permitted by existing visibility policy, tool invocations/results,
and final replies. Internal instructions, credentials, and protected reasoning
MUST remain excluded.

#### Scenario: The parent diagnoses a running child

- **GIVEN** a child has committed assistant messages and tool results
- **WHEN** its parent requests `agent transcript` for that child
- **THEN** the parent receives an outline of those messages in order with their
  roles and tool identities, rather than only a status summary
- **AND** an unfinished model request is not reported as a completed result

#### Scenario: The latest step in a long conversation is on the first page

- **GIVEN** a running child with 200 visible committed entries
- **WHEN** its parent requests an outline without a cursor
- **THEN** the first page ends with entry 200, the latest committed step
- **AND** following `next_cursor` returns successively older pages, each in
  chronological order, until all 200 entries have appeared exactly once
- **AND** the page containing entry 1 has no `next_cursor`

#### Scenario: Search pages start with the most recent matches

- **GIVEN** only entries 27 and 197 of 200 match the query
- **WHEN** the parent searches with `page_size` 1
- **THEN** the first page contains entry 197 and a `next_cursor`
- **AND** that cursor returns entry 27 without another cursor

#### Scenario: A large entry requires more than one context insertion

- **GIVEN** a child tool result exceeds the ordinary inline output budget
- **WHEN** the parent requests that `entry`
- **THEN** the response remains bounded and provides a parent-readable
  reference to the complete accessible entry
- **AND** every entry an outline shortens can be read in full by its ID

#### Scenario: A live child appends while the parent pages history

- **GIVEN** the parent is reading a transcript snapshot over multiple pages
- **WHEN** the child commits additional messages
- **THEN** existing page cursors continue to identify the same ordered snapshot
- **AND** later content is reachable through an explicit subsequent read

#### Scenario: Transcript access preserves ownership and visibility

- **GIVEN** a request names an unknown child or a child owned by another parent
- **WHEN** the transcript action resolves the target
- **THEN** it returns a clear error without reading the unrelated history
- **AND** successful reads apply existing credential and reasoning redaction

#### Scenario: The parent looks for one fact in a long log

- **GIVEN** a child with 200 entries, two of which mention `ECONNRESET`
- **WHEN** the parent requests its transcript with `query` `econnreset`
- **THEN** it receives those two entries with excerpts, in at most 4 KiB
- **AND** no other entry's text

#### Scenario: A query matches nothing

- **WHEN** no accessible entry contains the query
- **THEN** the result says so instead of returning unrelated entries

### Requirement: Delegation guidance favors completed outcome delivery

Smith's root delegation guidance SHALL tell the model to continue independent
work or end its turn and park while a child runs, receive completed outcomes
through automatic delivery, use `agent.wait` only to set a deadline at which it
wants to be woken, and use transcript inspection on demand for understanding or
diagnosis. It SHALL discourage repeated status/transcript polling and
repeated re-arming as a way to obtain completion and SHALL distinguish child
control from shell-task control. It SHALL tell the model to ask a finished
child for detail with `follow_up`, and to read the child's transcript when the
child cannot answer or is still running. Both the guidance and the `agent`
tool description SHALL say that transcript pages show the newest steps or
matches first and that a cursor leads to older ones.

The guidance and the `agent` results that start or re-arm child work SHALL
tell the model that ending its turn means ending the response with no further
tool calls, that a child's outcome reaches it only as a host message starting a
later turn, and that it must never write that message, announce an unreceived
completion, or guess a child's findings. The guidance SHALL require artifact
IDs to be copied exactly from a tool result or host message and SHALL say that
an `artifact not found` error means the ID is wrong, not that another guess
should be tried. The guidance SHALL NOT quote the host's delivery sentinels
(the child-completion prefix or internal-turn source kinds), so that those
strings keep identifying genuine host messages.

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

#### Scenario: The parent needs more detail than the reply gives

- **GIVEN** a finished child whose reply leaves out a detail the parent needs
- **WHEN** Smith presents delegation guidance
- **THEN** it directs the parent to ask that child with `follow_up` first
