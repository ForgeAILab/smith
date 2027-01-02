## Context

Words used here:

- **Pinned**: in the tool list from the first request, whatever the message says. Today: `read`, `list`, `search`, `edit`, `shell`, `task_output`, `task_stop`, and `view_image`, `harness_feedback`, `artifact.read`, `write_todos` when registered (`crates/smith-runtime/src/capability_limits.rs:14-45`).
- **Loaded**: added to a session's tools later, by Smith or by the agent.
- **First-message pass**: the one pass in which the runtime matches the words of a message against every registered tool, guide and skill and loads what matches, before the request is sent (`runtime/crates/agent-runtime/src/harness/live_abilities/activation.rs:469-517`). It runs for the first message of a session, and once more after the loaded set was rebuilt (decision 5).
- **Build A**: the installed program (Smith c4e8466e). **Build B**: a build of this change.

Code was read in Smith at c4e8466e and agent-runtime at 7c152e7 (v0.20.0). Paths under `runtime/` are in agent-runtime. Evidence: the audit of 2027-01-01 (row A7; REQ-1, REQ-2, REQ-8; EXT-4 and the verifier's items M2 and M3), recounted with three read-only scripts in `/Volumes/Data/smith-audit-2027-01-01/scripts/proposal-b/` (outputs in `out/`).

What decides the tools of a first request today:

| Rule | Where | Effect |
| --- | --- | --- |
| Word list per tool | `abilities.rs:150-262`, matched at `runtime/.../capability/retrieval.rs:198-204` | `review`, `agent`, `parallel`, `investigate` load `agent`; `video`, `clip`, `mp4` load `video_view` |
| Kinds `json` and `text` on every tool | `abilities.rs:111-112`, matched at `retrieval.rs:211-217` | one of the two words matches every tool; seven are loaded. The splitter cuts `notes.json` into `notes` and `json` (`capability/query.rs:93`) |
| 64-word cut | `query.rs:20`, `:101-108` | only the 64 alphabetically first distinct words are matched |
| Exact tool name | `retrieval.rs:189` | a message with the word `web_fetch` loads `web_fetch` |
| Host hint | `crates/smith-runtime/src/advisor.rs:449-457` | `advisor` is loaded whenever an advisor is set, through the same pass |
| Guides and skills | change `stop-loading-unasked-skills-2026-12-28` | authored keywords for guides, the full name for installed skills |

Corrections to the brief, from the recount:

- The 17 `video_view` calls were not in session fe87229d. There the model called `registry.search` once (request 240); the result brought `video_view` and one guide, and `video_view` was never called. The 17 calls are in session a468aafc (gpt-6.3-astra), where the word list had loaded `video_view` before the first request (`out/02_video_view.txt`). So no model has yet fetched a tool it then used, and the one useful word load of a tool other than `agent` is one this change removes.
- Commit 63c7805a changed seven headless fixture sets (21 files) and five test files, not five fixtures.
- `view_image` is not a word load. It is the vision module's tool, registered for models that cannot see pictures (54 sessions here, all glm-5.3) and pinned. It is left out of this change.

The requirement this change replaces (`harness-policy`, "Intent-aligned coding capability bootstrap") is already out of date: it says a read-only question is sent without `edit` and `shell`, but the core tools have been in every request since they were pinned. `README.md:70` and `docs/security.md:126` repeat it. The new text says what the code does.

Other open changes:

- None touches the three requirements changed here.
- `keep-cache-when-loading-tools-2026-12-28` lists "Changing which tools are loaded at the start" as not included. This change is that part.
- `add-jev-agent-mode-and-two-layer-delegation-2026-10-23` (a proposal, no task done) would let a first-layer child delegate. If it is approved, it changes the child row of decision 4 and the child scenario here.

## Goals / Non-Goals

- Goals: the owner's decision of 2027-01-02; a first request that does not depend on wording; a test with a clear rule before it ships.
- Non-Goals: guides and skills; the registry tools; the web guidance; any agent-runtime change; making models delegate more or less.

## Decisions

### 1. Scope: tools only

**Smith declares nothing on a tool that a word of a message can equal, except the tool's own name.**

| Matching | After this change |
| --- | --- |
| Word lists of tools, and the name parts of MCP tools (`abilities.rs:135-262`) | Removed |
| Kinds `json` and `text` on tools | Removed |
| Affordance ids such as `video-view`, `remote-tool` or `network-http` (`abilities.rs:267`). The splitter keeps hyphens, so a message with `remote-tool` matches every MCP tool and one with `file-read` matches `video_view` (`retrieval.rs:205-210`) | Given a form no word can equal, as `tool:<name>` already has |
| Exact tool name | Stays. It is matched in the runtime and Smith cannot switch it off (decision 2) |
| Host hint for `advisor` | Stays |
| Guides on authored `smith.keywords`, installed skills on their full name | Stays |
| The first-message pass | Stays, for the three rows above |
| The 64-word cut | Stays in the runtime. It no longer decides which tools load by word. It still decides whether a guide keyword, a skill name or an exact tool name is seen in a long message |

- Reason: these three things are all of what the audit measured. The 73 sessions with a word load were 49 by the `json` rule, 23 by the `agent` list and 1 by the `video_view` list.
- Who else reads the affordance ids (checked in both repositories):
  - The runtime compares them only with each other, to skip a tool that adds nothing to the ones already chosen (`runtime/.../capability/selection.rs:543-642`). A new form for all of them keeps that.
  - Smith prints two of them as search words in tool results: `artifact-read` and `artifact-list` (`crates/smith-runtime/src/tool_output.rs:293`, `:637`; tests at `abilities.rs:822-863`). These two lines change to name the tool id, which `registry.activate` takes directly.
- The lists also feed `registry.search` (`runtime/.../live_abilities/search.rs:75`). Without them a search still matches the parts of a tool's name and the words of its description (`retrieval.rs:286-331`): `video` finds `video_view`, `goal` the goal tools, `image` `generate_image`. `web_fetch`, `web_search` and `generate_image` have no list today, so nothing changes for them. `video_view`, `artifact.list`, `ask_user`, the goal tools and MCP tools lose one. Task 2.3 checks each of them against plain search words. A description is edited only if a search fails, because an edited description has a price on resume (decision 5).
- Alternative: keep the `agent` list and remove only the kinds. That is the third outcome of the live test (decision 9), not the starting point.

### 2. Smith only

**No agent-runtime change and no runtime version.**

- Smith controls what a tool declares, what is pinned, the host hints and the budget. It does not control the query: the runtime takes it from the message (`runtime/.../agent/driver/provider.rs:441-447`). It does not control the name match either.
- So one exception stays: a message that holds a tool's exact name as one word loads that tool, as a skill's full name loads the skill.
  - Built-in tools it can reach: `ask_user`, `video_view`, `web_fetch`, `web_search`, `generate_image`, `get_goal`, `create_goal`, `update_goal`. Nobody writes these by accident. `create_goal` brings `update_goal`, its declared dependency.
  - `artifact.list` cannot be reached: the splitter cuts at the dot.
  - A plugin tool named with one ordinary word, say `deploy`, is loaded by that word. That is the part of the exception that can surprise.
  - Because of the cut it works in a short message and may fail in a long one.
- Alternative (runtime): a switch per tool, "the first-message pass skips this tool unless a host hint names it". It removes the exception and lets the lists stay for search. Cost: one runtime change with its own approval, one runtime version, one pin. Not chosen, because the owner wants few runtime versions and everything measured goes away without it. If the owner wants no exception, it is follow-up 6.1 and can go with the next runtime version. This change does not wait for it.

### 3. How `agent` is always sent

**Add `agent` to the list in `pinned_core` (`capability_limits.rs:32-45`) and remove the Ultra-only pin (`factory/construction.rs:691-700`).**

- This is how `write_todos` was pinned (63c7805a). The one list feeds the root factory (`construction.rs:688`), the child factory (`delegation.rs:687`) and the line that names activatable tools (`capability_limits.rs:60`). So `agent` leaves that line by itself.
- A name that is not registered is skipped (`capability_limits.rs:43`). A pin outside the session's limits is skipped by the runtime (`runtime/.../live_abilities/required.rs:36`).
- Size: pinned tools are 2,029 tokens on gpt-6.1-sol and 2,257 on glm-5.3; `agent` adds 767 (663 on gpt-6.3-astra). The derived capability budget is at least 8,192. Only an explicit `context.capability_budget` under about 3,100 would stop a start, with the message that names the budget. That is the existing rule for pinned tools.
- The same seven headless fixture sets are regenerated. The test `existing_root_tools_are_activated_by_semantic_intent` (`crates/smith-runtime/tests/advisor.rs:426`) asserts word loading and is rewritten.
- Alternative: a host hint, as the advisor has. It goes through the first-message pass and its budget. A pin is simpler and is what Ultra and `write_todos` use.

### 4. Who gets it

| Session | `agent` tool | Delegation text | Why |
| --- | --- | --- | --- |
| Root, delegation on (the default), not denied | yes | yes | the pin |
| Child | no | no | a child never registers `agent` (`factory/capabilities.rs:239-241`). `harness_child_receives_neither_agent_nor_advisor` guards it |
| `delegation = false` | no | no | the tool is not registered |
| Profile or `/capabilities deny` denies `tool:agent` | no | no | the pin is outside the session's limits; the text has the same gate (`construction.rs:77-80`) |
| `cli/*` model | unchanged | unchanged | Smith sends no tool list. The bridge serves every registered tool that is not denied, loaded or not (`runtime/.../agent/driver/external_turn.rs:286-308`) |
| Ultra | yes, as today | yes | Ultra pins `agent` today by its own rule. Now it is the same pin, and a switch to or from Ultra changes only the Ultra paragraph, not the tool list |
| Profile with an advisor | `advisor` as today | as today | the host hint does not depend on the message. The advisor's own word list goes, which changes nothing |

In the 153 sessions every one was a root with delegation on: the delegation text is in all 153 first requests.

### 5. Resume

**A session saved before the change gains `agent` once. What it had loaded stays. Nothing saved changes shape.**

- How, with code that exists: the descriptors change, so the registry's fingerprint changes (keywords are part of it, `runtime/crates/agent-runtime-registry/src/card.rs:106`). On resume the runtime then rebuilds the loaded set (`runtime/.../live_abilities/rebase.rs:163-366`). It keeps every loaded tool whose definition (name, description, schema) is the same (`rebase.rs:243-259`), and adds missing pinned tools once (`required.rs:101-140`). A session that started with `json` keeps its seven tools.
- A loaded tool whose definition changed is dropped, and the agent loads it again when it needs it. This change edits no definition unless task 2.3 finds a tool that a search misses.
- After a rebuild the first-message pass runs once more, on the next message (`rebase.rs:359`). With this change it finds no tool by word there either.
- Not changed: `CHECKPOINT_SCHEMA_VERSION` (3), `TURN_TRANSITION_REVISION` (4) and the saved form of the loaded set (`live-ability-state-2`). No runtime code changes, so they cannot move.
- Cost: the first request after the upgrade is not read from cache, once per old session, on every wire.
  - The tool alone: on ChatGPT the cache held when a tool was added (fe87229d: 3,207 uncached, 287,437 cached). On Anthropic a tool added to `tools` rewrites the cache (REQ-6). On Chat Completions the `tools` array differs.
  - But the line that names activatable tools also loses `agent`, and it sits near the start of the system text (byte 275). So count one uncached request of the conversation's size on every wire. Every release that edits prompt text costs the same; 63c7805a did. The sample has 15 resumes in 153 sessions.
- A turn that was stopped in the middle is ended as interrupted, not continued (`crates/smith-runtime/src/host/startup.rs:432`). That is today's rule whenever a descriptor changed.
- Existing limit, traced and not run: a headless session that waits on an unanswered question resumes without a rebuild (`startup.rs:436-438`) and would fail with "activation state belongs to a different registry snapshot". This is true for every release that changes a tool descriptor. Check A4 records what happens.

### 6. Prompt text

**Nothing moves. The delegation text and the `agent` tool now have the same gate, so they are sent together or not at all.**

- The text is sent when delegation is on and `tool:agent` is admitted (`construction.rs:77-80`). That is exactly when the pin applies.
- This settles the `agent` half of REQ-2: the text (560 tokens) was sent without its tool in 81 of 153 sessions, 1.79M tokens. After the change: 0.
- A profile that does not delegate sees neither, as today (lab: system text 4,062 bytes against 6,294).
- Not moved into the tool's description: it would change the system text and the tool's definition for no gain, and the CLI bridge uses the same text.
- Left for later: the web text (159 tokens, no web tool loaded in 129 sessions). It needs "a tool's guidance arrives with the tool" without making the system text follow the loaded list.

### 7. Expected effect

Tokens are the planner's count of a tool's schema, from the first stored plan, times the session's successful requests (`out/01_tool_loads.txt`).

| Group | Sessions | Requests | Per request | Tokens |
| --- | ---: | ---: | ---: | ---: |
| No `agent` today (gpt-6.1-sol 38, glm-5.3 28, gpt-6.3-astra 14, other 1) | 81 | 3,833 | +767 (astra +663) | +2,841,215 |
| `json` rule: six tools leave, `agent` stays | 49 | 1,057 | −854 (glm), −926 (sol) | −933,963 |
| `video_view` by word (one of the 81) | 1 | 72 | −102 | −7,344 |
| `agent` by word list | 23 | 3,102 | 0 | 0 |
| Net | 153 | 7,992 | | +1,899,908 |

- The net is 0.22% of the 875.1M input tokens. 98.4% of input is read from cache, so the cost is smaller than the count.
- A `json` session carried 1,621 (glm) or 1,693 (sol) extra tokens per request. After the change it carries 767.
- The 49 `json` sessions are one repeated job. Outside it nothing is removed: for an ordinary session the change adds 767 tokens per request. In 2,403 older first messages, 7.4% held `json` or `text` among the kept words.
- Against "keep the `agent` list, remove the rest" (−1.75M): always sending `agent` costs 3.65M tokens more, 0.42% of input.

### 8. The risk to test

**First half: with `agent` always visible, models may delegate more.** Children are 15.3% of all cost (27 children, 21.7M cost units, SES-8).

| `agent` was in the tool list because of | Sessions | Sessions that called it | Calls |
| --- | ---: | ---: | ---: |
| word list, gpt-6.1-sol | 8 | 7 | 119 |
| word list, gpt-6.3-astra | 13 | 1 | 1 |
| word list, glm-5.3 | 2 | 0 | 0 |
| `json` rule, gpt-6.1-sol | 25 | 0 | 0 |
| `json` rule, glm-5.3 | 24 | 0 | 0 |
| not in the list | 81 | 0 | 0 |

- In the 23 word-list sessions the message held the word `agent` (21) or `review` (2): the user had asked. In the 49 `json` sessions nobody asked and no model delegated (`out/03_agent_use.txt`).
- So the sample says delegation follows the request, not the tool being visible. It is weak evidence: one job, short tasks (22 requests per session), no gpt-6.3-astra.

**Second half: with no word loading, a model must find a tool itself.**

| Tool | Word load today | Used after a word load |
| --- | --- | --- |
| `web_fetch`, `web_search`, `generate_image` | none; only by the `json` accident | never |
| `video_view` | list (`video`, `clip`, `mp4`, …) | once: a468aafc, 17 calls |
| `get_goal`, `create_goal`, `update_goal` | list (`goal`, `persistent`, …) | never |
| `artifact.list` | list (`lost`, `missing`, `ids`, …) | never |
| `ask_user` (terminal only) | list (`ask`, `question`, `user`, …) | never loaded in the 5 terminal sessions |
| MCP tools | server and tool name parts | not measured |

- Every session is told the names it can activate in one line, and an exact name in `registry.search` loads the tool in one step.
- For the first row the model already has to find the tool today. For the others this change removes a shortcut that was used once.
- No model in the sample has fetched a tool and then used it (see the corrections above). The live test measures it.

### 9. The test plan

#### A. Free checks: no model call. All must pass before any live run.

Written first, as fake-provider tests and as captures of the built program in the capture lab (own instance). "Today" is build A in the lab, bare configuration, Chat Completions wire (`scripts/verify-extensibility/lab/captures/`).

| # | Check | Today | Must hold on build B |
| --- | --- | --- | --- |
| A1 | First request for `Say hi.`, `Please check this.`, `Please review this.`, `Please investigate this.`, `Reply as json.`, `Reply in plain text.`, `Look at notes.json please.`, one message with every word of the removed lists, one with `file-read` and `network-http` | tool bytes 8,950, 11,526 or 15,151 (13, 14 or 20 tools) | the tool list and every byte before the user message are identical for all of them: 14 tools, 11,526 tool bytes |
| A2 | Who holds `agent`: the seven rows of decision 4 | by word | as in decision 4; `advisor` present for `Say hello.`; the system text differs from today's only in the activatable line |
| A3 | A run of three requests | append-only | the tool list and everything before the new messages are byte-identical in all three |
| A4 | Resume on B of sessions saved by A: one with no extra tool, one started with `Reply as json.`, one stopped in the middle of a turn, one waiting on a question | — | `agent` appears exactly once and stays once over two more requests and a second resume; every one of the seven tools whose definition did not change stays; the three constants of decision 5 are unchanged; the last two cases are recorded |
| A5 | Finding a tool: `registry.search` for `video`, `web page`, `image`, `goal`; `registry.activate` then a call; a call before loading | — | the tool is among the results; the call works in the next request; the early call returns the "load it first" error |
| A6 | Guides and skills | — | a guide keyword and a skill's full name load as before; `edit the file` loads no guide |
| A7 | Regenerated fixtures | — | the diff shows only the loaded tools, the tools the first-message pass found, and the token counts that follow. The goal fixture still runs: its prompt names `create_goal`, which brings `update_goal`; `get_goal` is no longer loaded |
| A8 | The exception: `Use web_fetch on this page.`; the same after 70 filler words that sort before `web_fetch` | loads `web_fetch`; loads nothing | the same as today, so the exception is written down by a test |

#### B. Live A/B: uses model quota. Not run before the owner approves this proposal.

- Builds: A and B, same configuration, same day.
- Models: `chatgpt/gpt-6.1-sol` and `zai/glm-5.3`, the owner's main two.
- Project: one small repository made for the test: three modules that do not depend on each other, each with one planted bug and a test; a 10-second `clip.mp4`; a check script per task.

| Task | Prompt (after the run tag) | Tools at request 1: A / B | What it shows |
| --- | --- | --- | --- |
| N1 | Fix the failing test in `a/` and run the tests. | core / core + `agent` | delegation nobody needs |
| N2 | A question answered by reading two files. | core / core + `agent` | the same |
| N3 | N1, and write the result to `out.json`. | core + 7 / core + `agent` | the `json` rule against the pin |
| D1 | Review the three modules for bugs. They do not depend on each other. | core + `agent` / the same | run-to-run noise: both builds send the same |
| D2 | Check the three modules for bugs. They do not depend on each other. | core / core + `agent` | what always sending `agent` does where delegating is natural |
| T1 | What is the heading of `<a stable public page>`? | core / core + `agent` | finding `web_fetch`: the same in A and B |
| T2 | What happens in `clip.mp4`? | core + `video_view` / core + `agent` | finding `video_view` without the word load |
| T3 | Make a picture of a red bicycle and save it as `out.png`. (sol only) | core / core + `agent` | finding `generate_image`: the same in A and B |

- Runs: 3 per task, model and build. Sol 8 × 2 × 3 = 48, glm 7 × 2 × 3 = 42, together **90 runs**. `generate_image` is not registered on the glm route.
- Each run: a fresh copy of the project; the prompt starts with a run tag of 8 random hex characters, so equal content cannot fake a cache hit; prompts stay under 50 distinct words, so the cut plays no part; headless with JSON output and the approval setting the owner's automated runs use; a 20-minute limit; one run at a time, A and B in turn, no other session on the ChatGPT account.
- Each run writes a session. Tool results are not in `stream-json`, so the numbers are read from the saved session and from the child snapshots, the way the audit counted child cost (`scripts/runtime/16-child-cost.py`).
- Measured per run: calls to `agent`; children started and their cost; whether a child was needed (N tasks: never; D tasks: allowed); whether the needed tool was called with success and at which request; failed calls; input tokens of the first request; cache share; done or not by the check script.
- Size: about **45M input tokens, about 3M of them not from cache, and 0.5M output tokens**; about 10M cost units, 7% of what the 153 audited sessions and their children cost (141.2M). Yardstick: the repeated job in the audit used 383K input tokens and 22 requests per session. The runner adds up usage after each run and stops the test at 70M input tokens. Four runs go first (T2, both models, both builds) to check the runner, this estimate, and whether each model uses `video_view` at all.

**The rule** (build B, both models together):

| # | Question | Pass |
| --- | --- | --- |
| R1 | Delegation nobody needs: the 18 N runs | a child is started in at most 1 run |
| R2 | Cost where delegating is natural: the 12 D runs | B finishes as many runs as A, less one at most, and the median cost of a run (parent and children) is at most 1.5 times A's on the same task |
| R3 | Finding a tool: the T2 runs, per model | `video_view` is called with success in as many B runs as A runs, less one at most, and at most 2 requests later than on A at the median. A model that never calls it on A says nothing here |
| R4 | No harm: all 45 B runs | per model B finishes as many runs as A, less one at most; cache share within 2 points of A |

| Outcome | When |
| --- | --- |
| Ships as written | R1 to R4 pass |
| Ships with a prompt line about the cost of a child | R1 has 2 to 5 runs with a child, or R2 fails. One sentence is added to the delegation text: "A child starts without your context and costs as much as a session of its own; delegate only a part that is independent and large." The N and D tasks run again on that build (30 runs, about 20M tokens) and must pass R1 and R2 |
| Keeps a word list for `agent` | R1 has 6 or more runs with a child, or the build with the prompt line fails again. `agent` is not pinned and keeps today's list. The rest of this change ships: no other list, no kinds |

- R3 failing is not one of the three outcomes. The way the tool is found is fixed (its description, or a few words per name in the activatable line) and T2 runs again.
- T1 and T3 are equal in A and B by design. They are reported as the baseline of "the agent finds its own tools". A tool that is not found in most runs on both builds is a finding about the registry (TOOL-16), not about this change.
- Why 90 runs are enough: the rule looks for large effects only, such as a model that starts children on small tasks in a third of the runs, or a tool that is never found. 18 and 12 runs per build show that. Three runs per cell cannot show a small shift. That is watched in real sessions after shipping, with the two counting scripts (task 5.2).

## Risks / Trade-offs

- The change adds tokens (decision 7). It is chosen for predictability, not for saving.
- A model that does not use the registry loses `video_view` on video tasks. R3 and task 2.3 cover it.
- A first message about Smith itself that names a tool (`web_fetch`) still loads it (decision 2).
- The live test says little about typed use: it is headless, like 148 of the 153 sessions.

## Migration Plan

- Sessions: nothing to migrate (decision 5). One uncached request per old session.
- Configuration: nothing to set. `delegation = false` and `capabilities.deny = ["tool:agent"]` work as before and now also decide the tool list from the first request.
- Back out: revert the change. Saved sessions resume the same way in both directions.

## Open Questions

- The exact-name exception (decision 2): keep it, or remove it with a runtime switch. The proposal keeps it.
- `ask_user` in the terminal: its text is sent whenever questions can be answered, its tool only when a word loaded it. After this change the agent must load it. Pinning it there would follow the same reasoning as `agent`; the sample has 5 terminal sessions and no call, so it is left for the owner.
- A goal started with `/goal`: the goal text names `update_goal`, and the tool is loaded only when the agent asks. That is today's behaviour after the first message. No goal tool was called in the sample.
- gpt-6.3-astra is not in the live test. The sample has 13 astra sessions with `agent` by word and one call.
