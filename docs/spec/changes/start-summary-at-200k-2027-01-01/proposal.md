---
created_at: 2027-01-02T03:44:38Z
updated_at: 2027-01-02T03:53:25Z
---

# Proposal: Start the automatic summary at 200K tokens

Status: approved by the owner on 2027-01-02 ("build"). The rule was decided on 2027-01-01 ("yes auto compact should be that >200K").

## Why
The automatic summary starts at 85% of the model's input budget. That is 704,140 tokens for the owner's main model (`max_input_tokens = 828400`). In 153 real sessions it never ran. 43.1% of all input tokens were in requests of 200K or more, and 119.3M tokens sat above 200K in 17 sessions (audit of 2027-01-01, row A2).

## What Changes
- The automatic summary starts when the next request is estimated at the smaller of 200,000 tokens and 85% of the input budget. A model with an input budget of 235,294 tokens or less keeps today's behaviour exactly.
- New setting `context.compaction.compact_above`, default `200000`. `0` turns the 200K rule off. A profile can override it. Nothing has to be set.
- What a summary keeps follows the same size. At the default it keeps up to 20,000 tokens of earlier user messages and 23,529 tokens of recent exchanges, where an 828K model keeps 82,840 today. The next request does not start another summary.
- The 200K rule waits until a process has planned two requests. The first size estimate after a restart is 1.4 to 2.0 times too high.
- `/compact`, idle compaction, the summary before a model switch and `cli/*` models keep their rules.
- `context.compaction_high_watermark_percent` never had an effect. It still loads, with one notice, and leaves the documentation.
- `/context` and `/status` show where the summary starts. A headless run prints the summary line.

## Impact
- Affected specs: `runtime-integration`, `configuration`, `client-surfaces`.
- **BREAKING (behaviour):** a long conversation on a large-window model is now summarized from 200K. `compact_above = 0` brings back today's behaviour.
- No agent-runtime change and no new runtime version. One runtime follow-up is named in `design.md`; this change does not wait for it.
- The 2026-11-30 decision "no history eviction to save cache" is changed for this one rule only.
- Expected effect, from a replay of the audited sessions: 23 to 29 summaries in 18 sessions and 20 to 24% fewer input cost units. The reasons, the alternatives and the numbers are in `design.md`.
