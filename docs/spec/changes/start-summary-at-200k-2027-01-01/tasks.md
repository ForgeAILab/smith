---
created_at: 2027-01-02T03:44:38Z
updated_at: 2027-01-02T03:53:25Z
completed_at:
---

## 1. Implementation
- [ ] 1.1 Add `context.compaction.compact_above`: default 200000, `0` off, 1 to 49,999 rejected at load. It resolves through the usual layers, a profile can override it, and `smith config explain` shows its source.
- [ ] 1.2 Build the summary policy that runs during a turn from the smaller of the setting and 85% of the input budget (`design.md`, decision 5), with its own formula for fallback models. Give child agents the same policy. Do not change the summary policy revision.
- [ ] 1.3 Keep today's policy for `/compact`, idle compaction, the summary before a model switch or on resume, and every `cli/*` conversation.
- [ ] 1.4 In the main conversation, serve today's policy until the process has planned two requests for the model.
- [ ] 1.5 Retire `context.compaction_high_watermark_percent`: it loads, does nothing and gives one startup notice. Validate the low watermark alone (1 to 99). Pass the runtime a high value of 85% or the low value, whichever is larger, because the runtime lowers low to high. A configuration that sets neither key must get the same numbers and the same compaction policy revision string as today.
- [ ] 1.6 Show where the summary starts in `/context` and `/status`. Print the summary line on stderr in a headless run.
- [ ] 1.7 Update `docs/configuration.md` (the compaction section, the key table, the complete example) and the changelog.

## 2. Verification
- [ ] 2.1 Fake-provider tests: large window, small window, setting at `0`, profile override, fallback model, child agent, `cli/*`, one-request turn after a restart, turn resumed midway, no second summary on the next step, `/compact` and idle compaction unchanged.
- [ ] 2.2 Run one summary in the middle of a turn on a copy of a real session over 200K tokens, headless. Record the tokens before and after, the cost of the summary call, what the run prints, and whether the work goes on without reading the same files again.
- [ ] 2.3 Resume a copy of a real session between 100K and 190K tokens and send one short message. No summary may be written.
- [ ] 2.4 Full tests, lint, formatting and strict spec validation.

## 3. Follow-up outside this change (not a task of this change)
- 3.1 agent-runtime, its own change there, not needed for 1.x: after a turn, compare the provider's count for the last request when there is one; save the size correction (the scale and the per-fragment sizes it was measured on) with the session and restore it on resume. No change to the two checkpoint constants. When Smith pins that version, remove 1.4.
