---
created_at: 2027-01-02T06:41:06Z
updated_at: 2027-01-02T06:53:09Z
completed_at:
---

Numbers go into `report.md` in this folder. Checks and rules are in `design.md`, decision 9.

## 1. Tests first (free: no model call)
- [x] 1.1 Write checks A1, A2, A3, A5, A6 and A8 as fake-provider tests. Run them on today's code and record which fail; A1 and A2 must fail there.
- [ ] 1.2 With build A in a capture-lab instance, save the four sessions check A4 needs: no extra tool; started with `Reply as json.`; stopped in the middle of a turn; waiting on a question.

## 2. Implementation
- [x] 2.1 Tool descriptors (`abilities.rs`): remove the word lists, the name-part words of MCP tools and the `json`/`text` kinds. Give affordance ids a form no word of a message can equal. The two search words Smith prints in tool results (`artifact-read`, `artifact-list`) become the tool id.
- [x] 2.2 Add `agent` to `pinned_core`. Remove the Ultra-only pin.
- [x] 2.3 Search words: for `video_view`, `artifact.list`, `ask_user`, the goal tools and one MCP tool, check that `registry.search` finds the tool by plain words for its job (A5). Only where it does not, say what the tool is for in its description, and note in `report.md` that a resumed session drops that tool once.
- [x] 2.4 Rewrite the tests that assert word loading (`existing_root_tools_are_activated_by_semantic_intent` and any other the change breaks). Regenerate the seven headless fixture sets; the diff must show what A7 allows and nothing else.
- [x] 2.5 Docs: `README.md` and `docs/security.md` still say tools are loaded by intent. Changelog.

## 3. Free gate (must pass before any live run)
- [x] 3.1 Every test of 1.1 passes on build B. Full tests, lint, formatting, strict spec validation.
- [ ] 3.2 Capture lab on build B, bare and owner configuration: checks A1, A2 and A3 on the real request bytes.
- [ ] 3.3 Check A4: resume the four sessions of 1.2 on build B. Record what the last two do.

## 4. Live A/B (uses model quota; only after the owner approved this proposal)
- [ ] 4.1 Make the test project, the eight prompts, the check scripts and the runner. Check each prompt against today's word lists, so build A loads exactly what the task table says.
- [ ] 4.2 Four runs first: task T2, both models, both builds. Stop and report if one run uses more than three times its estimate.
- [ ] 4.3 The 90 runs, one at a time, A and B in turn. Stop at 70M input tokens.
- [ ] 4.4 Read the saved sessions and child snapshots. Write the table and the outcome by rules R1 to R4 into `report.md`, with the session ids.
- [ ] 4.5 Act on the outcome. As written: go to 5. Prompt line: add the sentence and its delta to this change, run the N and D tasks again on that build, apply R1 and R2. Word list for `agent`: take 2.2 back, keep `agent`'s list, bring the deltas in line.

## 5. Merge
- [ ] 5.1 Report to the owner. Merge to main after the owner agrees.
- [ ] 5.2 After a week of real use, run `scripts/proposal-b/01_tool_loads.py` and `03_agent_use.py` on the new sessions: calls to `agent` per session, children and their cost share, tools the agent loaded itself.

## 6. Follow-ups outside this change (not tasks of this change)
- 6.1 agent-runtime, its own change there, only if the owner wants no exception: a switch per tool so the first-message pass skips it unless a host hint names it; and keep names out of the 64-word cut. It can go with the next runtime version.
- 6.2 The web text travels with the web tools (the other half of REQ-2).
- 6.3 `ask_user` in the terminal: pin it where questions can be answered, or leave it to the agent. Owner's call.
