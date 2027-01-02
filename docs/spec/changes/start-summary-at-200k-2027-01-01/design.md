## Context

Words used here:

- **Input budget**: the model's `max_input_tokens`. 828,400 for `chatgpt/gpt-6.1-sol`.
- **Estimate**: the size Smith's planner gives the next request. **Billed**: the provider's own count.
- **Start size**: the estimate at which the automatic summary starts.

Code was read in `tui-compact` at c4e8466e and agent-runtime at 7c152e7 (v0.20.0). Paths under `runtime/` are in agent-runtime.

What runs today:

- Start size = input budget × 85% (`runtime/crates/agent-runtime/src/harness/semantic_summary.rs:50`, `:418-423`). Smith supplies the budget and leaves the percent alone (`crates/smith-runtime/src/factory/construction.rs:159-160`).
- It is checked in two places. Between two steps of a turn, from the second request of the turn on (`runtime/.../agent/driver/provider.rs:640-661`, `driver/summary.rs:18`). After a turn (`driver/turn.rs:941-985`).
- Evidence (audit of 2027-01-01, RT-1 and its verifier): 153 sessions, 7,989 requests. No step came above 68.4% of its budget, so no summary ran. 1,289 requests (16.1%) were 200K or more and carried 377.1M input tokens (43.1%), 99.2% of them read from cache. 119.3M tokens sat above 200K, in 17 sessions. A turn has 43 requests on average.

## Goals / Non-Goals

- Goals: the owner's rule of 2027-01-01, working with no setting; no summary started by a wrong size; a conversation well below the start size after a summary.
- Non-Goals: `/compact` (always runs, decision of 2026-12-30), idle compaction, the summary before a model switch, what the summary model writes, the hard input limit, any agent-runtime change.

## Decisions

### 1. The rule

**Start size = the smaller of `context.compaction.compact_above` (200,000) and 85% of the input budget.**

- Reason: 200K is the owner's number. The 85% part must stay, or a 128K model would fill its window before any summary.
- The 85% part is the smaller one up to an input budget of 235,294 tokens (200,000 / 0.85). For those models nothing changes: not the start size, not what is kept.
- In the owner's configuration: `zai/glm-4.7` (196,000) stays at 166,600, `zai/glm-4.5-air` (122,880) at 104,448. `chatgpt/gpt-6.1-sol` goes from 704,140 to 200,000. The 1M models go from 850,000 or more to 200,000. The 262,144 model goes from 222,823 to 200,000.
- The estimate runs 5 to 6% above the billed count (median 1.05 to 1.06, audit RT-9). So a summary starts at about 190K billed tokens.
- Alternatives: a plain 200K for every model (breaks small windows); a lower percent (one percent of 828,400 is 8,284 tokens, and the result differs per model); a lower `max_input_tokens` (works today with no code, but lowers the hard limit too).

### 2. The setting

**`context.compaction.compact_above`, whole tokens, default `200000`.**

- `0` turns the 200K rule off. Only the 85% rule is left, which is today's behaviour.
- A larger value starts later. A value above 85% of the input budget has no effect on that model.
- 1 to 49,999 is rejected at load, with the file and the line. At 50,000 the room for notes and files is 8,823 tokens, enough for full notes (4,000 tokens). Under about 23,000 full notes would not fit and a summary would be thrown away after it was paid for.
- Layers as usual. A profile overrides it in `[profiles.<name>.context.compaction]`. That needs no extra code: every key under a profile is read as the same key without the profile prefix (`crates/smith-config/src/resolve/agent.rs:106-123`). `smith config explain context.compaction.compact_above` shows the source.
- Reason for the name: it sits beside `context.compaction.fallback_compact_above` (default 100000, `0` off), which is the same kind of number for the summary before a fallback.
- Alternatives: `trigger_tokens` (no sibling with that shape); a key per model under `[models."provider/model"]` (more to set, nobody asked); wiring the old percent key (see decision 6).

### 3. Which size is compared

How the estimate is made:

- The planner counts 4 characters per token. After each answered request it scales the parts that were in that request by billed / counted × 1.05 (`runtime/.../agent/planning.rs:283-311`, `:841-856`).
- That correction is in memory only. A new process starts without it. Then the estimate is 1.37 to 2.01 times the billed count (12 of 15 resumes, audit SES-7 and RT-9). The second request is back at 0.90 to 1.07.

What each check compares:

| Check | Size compared | Can it be uncorrected? |
| --- | --- | --- |
| Between steps | Estimate of the next request, with the correction of that moment | Only when a turn is resumed midway in a new process. Otherwise the first request of a process is the first of its turn, which is not checked, and the correction is back for the second |
| After a turn | The larger of (estimate of the last request + the answer) and the billed count of the last attempt (`semantic_summary.rs:425-432`) | Yes, when the turn had one request and it was the first of the process. The last request keeps the estimate it was planned with |
| On resume, before a model switch | Uncorrected count against the whole window, or against `fallback_compact_above` for a remembered fallback (`crates/smith-runtime/src/factory/handoff.rs:86-150`) | Yes, and it stays that way. It does not use the start size |

So the risk named in the audit is narrower than it reads. A summary at 100K to 190K billed needs a one-request turn right after a start, or a turn resumed midway. In the audit's 22 restarts it would not have happened once:

- All 22 were the first request of a turn.
- 4 had an estimate of 200K or more with a billed size of 136K to 152K. They began turns of 32 to 90 requests.
- 7 began one-request turns, all in one picture session at 78K to 86K billed.

It will still happen in the terminal: open yesterday's chat of 150K and ask one short question.

**Decision: in the main conversation, Smith does not apply `compact_above` while the process has planned fewer than two requests for the model. The 85% rule still applies.**

- Reason: it closes both cases without a runtime version. It also covers sessions saved by older versions and the first request after a model switch, which a saved correction would not.
- Cost: a resumed conversation that really is above 200K gets its summary before its third request, not its second.
- A child agent has one policy and no hook of this kind, so this does not cover it. A child that is recovered in a new process can get an early summary in the two cases above. That is rare and is left as it is.
- How: the hook that hands the runtime its summary policy (`handoff.rs:70-79`) already swaps policies for `/compact`. It would also serve today's policy until the process has planned two requests for the model.
- Alternative A (runtime, cleaner, needs a runtime version): after a turn, compare the billed count of the last request when there is one. This needs no new saved state, because usage records are saved already. And save the correction with the session. The scale alone is not enough: it applies only to parts whose counted size was recorded with it. This also repairs the hard-limit check and `/context` after a resume (SES-7). It is task 3.1, a follow-up that this change does not wait for.
- Alternative B: do nothing, and accept a rare early summary. Originals stay on disk.

### 4. What is kept after a summary

Every kept size derives from the same number as the start size (decision 5). At the default:

| | Today, 828,400 budget | New, 200K |
| --- | ---: | ---: |
| Start size | 704,140 | 200,000 |
| Earlier user messages kept | up to 20,000 | up to 20,000 |
| Recent exchanges kept (the last tool batch always) | up to 82,840 | up to 23,529 |
| Ceiling for notes and files | 124,260 | 35,294 |
| Growth needed before a failed summary is tried again | 41,420 | 11,765 |

- Smith's own limits hold notes and files to 126,000 characters (16,000 + 110,000), which is 31,500 tokens. So the ceiling of 35,294 throws no summary away.
- After a summary at 200K: at most about 75,000 tokens of kept text and summary (20,000 + 23,529 + 31,500), plus the fixed part (2.2K to 4.6K measured) and the last tool batch. That is about 40% of the start size.
- Why no second summary at once: requests in these sessions grow by 920 tokens at the median (p90 3,229). In the replay (decision 8) two summaries are 50 to 170 requests apart. The runtime also refuses a new cut until there is something new to cut (`semantic_summary.rs:445`, `:526-530`).
- Reason: with today's sizes a summary at 200K could leave 134K (20,000 + 82,840 + 31,500) and start the next one soon. With that much left, the replay gives 49 summaries, up to 6 in a session, and a saving of 9.7%. With 75K left it gives 29 summaries, up to 3 in a session, and 20.2%.
- These are exactly the sizes a model with an input budget of 235,294 keeps today. For any other setting, read "a model with an input budget of `compact_above / 0.85`". The eight working files and the outstanding-work note come on top (change `carry-on-after-a-summary`).
- Alternatives: keep a tenth of the window (numbers above); a fixed 40,000 of exchanges (about 95K left, a few more summaries).

### 5. Smith only

**No agent-runtime change. Smith sets `input_budget_tokens = min(max_input_tokens, compact_above × 100 / 85)` and leaves `trigger_percent` at 85.**

For 200,000 that is 235,294, and 85% of it is 200,000. Every reader of the field was checked:

| Reader | Uses it for | With 235,294 |
| --- | --- | --- |
| `semantic_summary.rs:333` | must not be zero | fine |
| `semantic_summary.rs:418-423` | start size | 200,000 |
| `semantic_summary.rs:453` | 5% growth before another try | 11,765 |
| `semantic_summary.rs:634-640` | ceiling for notes and files, 15% | 35,294 |
| `semantic_summary/selection.rs:70` | default for recent exchanges | not used, Smith sets its own |
| `construction.rs:162-166` | earlier user messages, recent exchanges | 20,000 and 23,529 |
| `construction.rs:251`, `summary/files.rs:130` | room for files under the ceiling | full 110,000 characters |
| `construction.rs:235` | the copy shown to clients | used for `/context` |

- None of them is the hard input limit. The planner takes that from the model's limits.
- Through `trigger_percent` instead: whole percents only (24% of 828,400 is 198,816), and the kept sizes would still derive from 828K.
- A new runtime field would express nothing more.
- Fallback models are built at 100% of their window today (`construction.rs:268-282`). For them Smith sets `input_budget_tokens = min(window, compact_above)` and keeps the 100%. At 200,000 that keeps 20,000 tokens of user messages and 20,000 of exchanges, with a ceiling of 30,000 for notes and files. Smith fills files only up to the ceiling (`summary/files.rs:130-133`), so nothing is thrown away there either.
- The policy built this way is used for the two checks during a turn only, and it is the one policy a child agent has. `/compact`, idle compaction and the summary on resume or before a model switch keep the policy built from the whole window. The hook already chooses a policy per call for `/compact`. Smith starts idle compaction and the resume summary itself, so it can mark them the same way.
- Correction to the brief: `construction.rs:268-282` is not the `/compact` policy. It builds, for each fallback model, the automatic and the `/compact` policy. The `/compact` policy is line 262.

### 6. The watermark keys

- `context.compaction_high_watermark_percent` is dead. Its only reader is `maybe_compact` (`runtime/crates/agent-runtime-context/src/compaction.rs:1347`), called from tests and the testkit only. In Smith it also goes into a revision string and into the check "low below high".
- `context.compaction_low_watermark_percent` is live. When a request is over the hard limit, trimming aims for it (`compaction.rs:1367`, through `compact_for_budget`). `/context` and `/status` print it as the recovery target. It stays. Its documentation line gets the right words.
- The runtime lowers the low value to the high one (`compaction.rs:775-779`). So Smith passes a high value of 85% or the low value, whichever is larger. A configuration that sets neither key then gets the same numbers and the same revision string as today.

**Decision: retire the high key the way `min_turns` was retired. It still loads, does nothing, and gives one notice at startup that names `compact_above`. It leaves the documentation and the complete example.**

- Reason: `[context]` rejects unknown keys, and the documentation's complete example sets this key. Deleting it would stop Smith at startup for anyone who copied the example, with the file, key and line.
- The owner's configuration sets neither key (sanitized copy in the audit lab: `[context]` holds `output_reserve`, `capability_budget`, `compaction.model`, `compaction.instructions`, `cache.idle_compaction`). The owner sees no notice.
- Alternatives: delete it (an unknown-key error); wire it to the summary's percent (two settings for one start size, and a percent cannot say 200K across models).

### 7. Scope

| Case | Rule |
| --- | --- |
| Main conversation, between steps and after a turn | New start size. In the replay all summaries start inside a turn |
| Fallback model during a turn | The smaller of `compact_above` and that model's window (today: its window) |
| Child agents | Same start size as their parent, built from the parent's limits as today (`construction.rs:249-259`, `:923-925`). Decision 3 does not cover them |
| `cli/*` models | Unchanged: today's policy, no 200K rule. They manage their own context. The after-turn check does run for them (`runtime/.../agent/driver/turn.rs:628`), on Smith's copy of the chat and the figures the CLI reports, so a low start size would be wrong there |
| `/compact` | Unchanged |
| Idle compaction | Unchanged, also in what it keeps. It has no size check, so with 23,529 tokens of recent exchanges in place of 82,840 it would summarize smaller chats than today |
| Summary on resume and before a model switch | Unchanged |
| The notice to the model "about N tokens remain before this conversation is compacted" | Unchanged. It stays tied to the hard limit |

### 8. Cost and benefit

Cost units as in the audit: fresh input 1, cached input 0.1, output 5.

One summary at about 190K billed, leaving about 60K:

- The summary call: about 65K fresh input (half of the 130K removed, since tool results are cut to 1,000 characters and thinking is left out) and about 4K of output. About 85K units, on the summary model.
- One rewrite: the next request sends 60K fresh where it would have read 190K from cache. 60K units in place of 19K.
- Together about 126K units, once. Each later request then carries about 130K fewer cached tokens, 13K units. It is paid back after about 10 requests.
- After the first crossing the 17 sessions ran 13 to 258 more requests (median 60).

The whole sample:

- From the audit: 119.3M tokens above 200K (13.6% of input), 17 sessions, so at least 17 summaries.
- From a replay of the 153 parent journals (read only; same journal list as the audit's script 25): a summary whenever billed × 1.055 reaches 200K, leaving 40K, 60K or 75K, later requests growing as they really did, with the costs of one summary as above. Result: 23, 27 or 29 summaries in 18 sessions, 1 to 3 per session. 237M to 266M fewer input tokens (27 to 30%). After the summary calls, 20.2M to 24.5M fewer cost units: 20 to 24% of input cost (100.2M), 17 to 20% of all cost (119.5M).
- The replay removes more than 119.3M because a summary brings the conversation to about 60K, not to 200K.
- Limits: the call cost is an assumption. No automatic summary has run in real use. The replay assumes the model works on as before. Children have no journals and are not counted. Task 2.2 measures one real case.

### 9. What the user sees

- In the terminal, as today: the status line reads "Summarizing earlier work" while it waits, then one line "Summarized earlier work: 200K → 58K tokens. The full chat stays on disk."
- Headless, new: the same line on stderr. Today only the terminal prints it, and 148 of the 156 audited sessions were headless. The result on stdout does not change.
- `/context` and `/status`, new: one value for where the summary starts and why, for example `summary starts at 200,000 tokens (context.compaction.compact_above)` or `summary starts at 166,600 tokens (85% of the input budget)`. For a `cli/*` model it says the CLI manages its own context.
- The status line's `% ctx` stays measured against the input budget. It is the hard limit, and users know the number.

## Risks / Trade-offs

- Summaries now matter in every long session. Before, none ran. What survives depends on the summary model. Mitigation: task 2.2 before release, `compact_above = 0`, originals on disk.
- After a summary the model may read files again. The replay does not count that.
- A summary in the middle of a turn makes the turn wait for the summary call, up to 120 seconds per try.
- The saving is in cached tokens. On a plan without a per-token price it shows as quota, not as money.

## Migration Plan

- Sessions: nothing to migrate. The summary policy revision and the runtime's two checkpoint constants do not change. Existing summaries stay valid.
- Configuration: nothing to set. A file with the retired key still loads.
- Back out: `compact_above = 0`.

## Open Questions

- What the input figure of a `cli/*` turn means (one request or the whole turn) was not traced. They are excluded either way.
- How often child agents pass 200K is unknown, since they have no journals. Decision 3 leaves a recovered child uncovered.
- When the runtime follow-up (task 3.1) is released is the owner's call.
