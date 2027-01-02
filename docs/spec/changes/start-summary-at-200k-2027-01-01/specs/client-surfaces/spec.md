## ADDED Requirements

### Requirement: Context views say where the automatic summary starts
`/context` and `/status` SHALL show the token count at which the automatic summary starts for the active model and which rule gives it: the `context.compaction.compact_above` setting or 85% of the input budget. For a conversation the rule does not apply to, they SHALL say so. The views SHALL stay local and SHALL NOT issue a provider request. The status line's percentage SHALL stay measured against the input budget.

#### Scenario: Large window with the default
- **GIVEN** an input budget of 828,400 tokens and no setting
- **WHEN** the user submits `/context`
- **THEN** the report says the summary starts at 200,000 tokens and names `context.compaction.compact_above`

#### Scenario: Small window
- **GIVEN** an input budget of 196,000 tokens
- **WHEN** the user submits `/context`
- **THEN** the report says the summary starts at 166,600 tokens, 85% of the input budget

#### Scenario: CLI model
- **GIVEN** a conversation on a `cli/*` model
- **WHEN** the user submits `/context`
- **THEN** the report says the CLI manages its own context

### Requirement: A headless run reports an automatic summary
When an automatic summary is written during a headless run, Smith SHALL print one line on stderr with the tokens before and after, in the words the terminal uses. The result on stdout SHALL NOT change.

#### Scenario: Summary in the middle of a headless turn
- **GIVEN** a headless run whose conversation reaches the start size between two steps
- **WHEN** the summary is written
- **THEN** stderr carries one line such as "Summarized earlier work: 200K → 58K tokens. The full chat stays on disk."
- **AND** the run goes on and its result has the same shape as before
