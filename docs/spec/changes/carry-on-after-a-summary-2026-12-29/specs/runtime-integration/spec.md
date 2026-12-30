## MODIFIED Requirements

### Requirement: Semantic summarization triggers on context pressure
Smith SHALL compact by post-prefix token pressure between steps, retaining recent complete exchanges, not a minimum number of turns. Obsolete options SHALL load with a notice.

#### Scenario: Long first round
- **WHEN** one round crosses the threshold twice
- **THEN** both summaries preserve a stable request prefix until the next compaction

## ADDED Requirements

### Requirement: Working set survives compaction
Smith SHALL freeze up to eight permitted current text files (5K tokens each, 25K total), newest edits before newest reads, skipping visible versions. It SHALL label snapshots and omissions, prefer recent ranges, filter keys and include missing child, task and todo state.

#### Scenario: Resume a whole snapshot
- **WHEN** a session resumes after a summary
- **THEN** an unchanged whole attachment permits editing with restored keys, but a changed version needs a new read for destructive edits

### Requirement: Bounded continuation notes
Smith SHALL carry findings from tool exchanges through successive bounded parts and retry failed or exhausted summary routes with the active login's small model then the session model. Diagnostics SHALL identify model and reason.

#### Scenario: Small window
- **WHEN** the transcript exceeds the summary window
- **THEN** the next part includes the notes so far

### Requirement: Handoff to a different model
Smith SHALL request compaction before a remembered fallback above fallback_compact_above (default 100000, zero disables), and before any switch that cannot fit. On failure it SHALL preserve the chat where possible and trim only as a last resort.

#### Scenario: Mid-round switch
- **WHEN** a fallback can fit the ongoing round
- **THEN** it continues with full context and Smith reports the switch

### Requirement: The wait for a summary is visible
While the conversation waits for its summary, the terminal's status line SHALL say so. A summary SHALL be reported once, with the tokens before and after, and leaving out older parts SHALL be reported only when something new is left out.

#### Scenario: Summary inside a round
- **WHEN** a summary is written between two steps
- **THEN** the status line reads "Summarizing earlier work" until it is done or interrupted, one line reports the tokens before and after, and later requests with the same notes report nothing
