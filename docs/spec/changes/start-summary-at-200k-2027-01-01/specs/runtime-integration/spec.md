## MODIFIED Requirements

### Requirement: Semantic summarization triggers on context pressure
Smith SHALL start the automatic summary of a conversation when the estimated size of the next request reaches the smaller of `context.compaction.compact_above` (default 200,000 tokens) and 85% of the model's input budget. It SHALL check between the steps of a turn and after a turn, SHALL retain recent complete exchanges, and SHALL NOT require a minimum number of turns. A child agent's conversation SHALL follow the same rule as its parent. Obsolete options SHALL load with a notice.

#### Scenario: Large window
- **GIVEN** a model with an input budget of 828,400 tokens and no `compact_above` setting
- **WHEN** the next request between two steps of a turn is estimated at 200,000 tokens or more
- **THEN** a summary is written before that request is sent
- **AND** a request estimated below 200,000 tokens starts no summary

#### Scenario: Small window
- **GIVEN** a model with an input budget of 196,000 tokens
- **WHEN** a conversation grows
- **THEN** the summary starts at 166,600 tokens and keeps what it kept before this change

#### Scenario: The setting is off
- **GIVEN** `compact_above = 0` and an input budget of 828,400 tokens
- **WHEN** the next request is estimated at 300,000 tokens
- **THEN** no summary is written, and one starts at 704,140 tokens

#### Scenario: Fallback model during a turn
- **GIVEN** a turn that goes on with a fallback model
- **WHEN** the next request reaches the smaller of `compact_above` and that model's window
- **THEN** a summary is written before that request is sent

#### Scenario: Long first round
- **WHEN** one round crosses the threshold twice
- **THEN** both summaries preserve a stable request prefix until the next compaction

## ADDED Requirements

### Requirement: A summary at the setting leaves room to go on
The sizes an automatic summary keeps SHALL derive from the same number as its start. When `compact_above` decides the start, Smith SHALL keep what a model with an input budget of `compact_above / 0.85` kept before this change: earlier user messages, recent complete exchanges, the last tool batch, and notes and files under the same ceiling. On a fallback model it SHALL keep what a model with an input budget of `compact_above` kept. The next request SHALL NOT start another summary unless the conversation has grown back to the start size.

#### Scenario: Default setting on a large window
- **GIVEN** an input budget of 828,400 tokens and the default setting
- **WHEN** a summary is written at 200,000 tokens
- **THEN** at most 20,000 tokens of earlier user messages and 23,529 tokens of recent exchanges stay, with the last tool batch
- **AND** notes and files take at most 35,294 tokens

#### Scenario: The step after a summary
- **GIVEN** a summary was just written in the middle of a turn
- **WHEN** the next step adds one tool result
- **THEN** no summary request is sent

### Requirement: The setting waits for the second request of a process
In the main conversation Smith SHALL NOT apply `compact_above` while the process has planned fewer than two requests for the model, between steps or after a turn, because the first size is estimated before the provider has reported a count. The 85% rule SHALL still apply. From then on `compact_above` SHALL apply as usual.

#### Scenario: One short question after a restart
- **GIVEN** a saved conversation of 150,000 billed tokens whose first estimate after a restart is 220,000
- **WHEN** the new process answers one message in one request
- **THEN** no summary is written

#### Scenario: A turn resumed midway
- **GIVEN** a turn that stopped between two steps
- **WHEN** a new process goes on with it
- **THEN** no summary starts at `compact_above` before its first two requests

#### Scenario: A resumed conversation that is above the setting
- **GIVEN** a saved conversation of 250,000 billed tokens
- **WHEN** a new process runs a turn of several steps
- **THEN** a summary is written before the third request at the latest

### Requirement: Other summaries keep their own rules
`compact_above` SHALL change the automatic summary during and after a turn only. `/compact`, idle compaction, and the summary on resume or before a model switch SHALL keep their rules and the sizes they keep. Smith SHALL NOT apply `compact_above` to a conversation on a `cli/*` model.

#### Scenario: Manual compaction
- **WHEN** the user runs `/compact` in a chat of 30,000 tokens
- **THEN** it runs as before this change

#### Scenario: Idle compaction on a large window
- **GIVEN** an input budget of 828,400 tokens and a chat of 60,000 tokens
- **WHEN** the idle timer fires
- **THEN** idle compaction keeps up to 82,840 tokens of recent exchanges, as before

#### Scenario: CLI model
- **GIVEN** a conversation on a `cli/*` model whose reported input passes 200,000 tokens
- **WHEN** a turn ends
- **THEN** `compact_above` starts no summary
