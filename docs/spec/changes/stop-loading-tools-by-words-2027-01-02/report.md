# Offline checks: stop loading tools by words

## 1.1 — before changing the runtime

Fake provider, same checkout. Bytes below are compact JSON of `ProviderRequest.tools`, **not** Chat Completions wire bytes. A1 mounts vision, web, artifact storage and harness feedback. It isolates tools from skill loading because several old words also occur in guide metadata.

| A1 input | Before: tools / bytes |
| --- | ---: |
| Say hi.; Please check this. | 13 / 8,760 |
| Please review this.; Please investigate this. | 14 / 11,304 |
| Reply as json.; Reply in plain text.; Look at notes.json please. | 20 / 14,755 |
| All old list words | 19 / 14,394 |
| Affordances including file-read and network-http | 19 / 12,314 |
| Short unpinned-tool word list | 18 / 11,850 |

- **A1 failed**: the tools varied. **A2 failed**: ordinary delegating root sent guidance but no `agent`. Child, delegation off, profile/session denial, configured advisor and existing Ultra checks passed.
- **A3 passed**: 3 requests, unchanged tools and prior messages.
- **A5 passed**: searches, early refusal (`was not active`), then activation and successful `get_goal`. The additional MCP assertion failed: `docs` already put the remote tool on request 1. Both new artifact hint assertions failed: results still suggested search words.
- **A6 passed**: authored troubleshooting keywords loaded the guide; `edit the file` did not; shared words did not load the installed skill but its full name did. A single `troubleshoot` alone did not load the guide in this fixture; the positive test uses its authored phrase `troubleshoot troubleshooting diagnostics`.
- **A8 passed**: `web_fetch` loaded by exact name, but not behind 70 earlier distinct words.
- A2 CLI stand-in: 9/9 bridge-agent contracts passed after building the required local example.

## 2.1–2.3 — after the descriptor and pin changes

All 10 A1 prompts had the same 14 tools (11,304 bytes) and identical pre-user messages. Compared with the baseline `Say hi.` prefix, the only difference was removal of `, agent` (7 bytes) from the activatable line. A2, A3, A5, A6 and A8 passed.

7 plain queries found all 9 expected tools: `video` → `video_view`, `web page` → `web_fetch`, `image` → `generate_image`, `goal` → `get_goal`, `create_goal`, `update_goal`, `artifacts` → `artifact.list`, `question` → `ask_user`, `docs` → `mcp__docs__search`. No description or schema changed, so no tool should be dropped on resume for a definition change. This is not a cross-build resume test.

## 2.4 — fixture review (A7)

The first run found 7 text mismatches and a restored-question watchdog: that setup still relied on `ask` to load `ask_user`. Naming the tool fixed the setup. The text comparator now checks current wording and maps it back to historical spelling for the shared recorder. With this fix, exactly 7 mismatches printed the recorder command. `SMITH_UPDATE_FIXTURES=1 cargo test -p smith-cli --locked --bin smith fixtures_ -- --test-threads=4` passed 34/34.

Exactly 21 files changed: text, JSON and JSONL for answered-turn, attempts-todos-artifacts, denied-edit, empty-current-answer, forced-question, goal-complete and rejected-submission. Compared text exactly after the expected tool changes and checked the structured diffs by field:

- `agent` enters all 7. In denied-edit the candidates go from `edit, read` to `edit`. In goal-complete only `create_goal` remains a candidate; its dependency `update_goal` stays loaded, `get_goal` leaves, and the goal completes. All retained tools have identical revisions.
- 13 plan events: 9 gain 634 tool tokens and 4 goal plans gain 566, each with one fewer developer token (net +633 and +565). Remaining changes are corresponding segment and cache-prefix counts. No unrelated fixture changes.

## 3.1 — final offline gate

All six 1.1 checks passed (7 bootstrap tests plus the existing and extended advisor, Ultra, CLI bridge, image, MCP and installed-skill cases). The first workspace run found two more obsolete expectations. The index test now checks that `agent` is absent from the activatable list and uses `video_view` to test denial. The vision test records that the old `screenshot` alias no longer finds `view_image`; `image`, `vision` and `view image` do, and the mounted tool is still pinned. Its definition was not changed.

- `cargo test --workspace --locked --no-fail-fast -- --test-threads=4`: exit 0, 3,627 passed, 0 failed, 18 ignored across 79 top-level summaries. Excludes one nested host-session subprocess result (1 passed, 71 filtered) to avoid double counting.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: exit 0, no warnings. `cargo fmt --all --check`: exit 0, no differences.
- Strict spec-toolkit validation: Valid (1 change). Rust file check: 725 files, maximum 1,499 lines.
- No dependency, pin, checkpoint, transition, journal or manifest revision changes. No capture lab, cross-build A4 or live model runs. The fake-provider counts are not a substitute for the wire checks.

## 1.2, 3.2, 3.3 — capture lab and resume (build B = bb2c1316, build A = the installed c4e8466e)

Run on 2027-01-02 with no model and scratch homes. Full tables and the exact commands:
`/Volumes/Data/smith-audit-2027-01-01/ab-b/free-gate/free-gate.md` (rerun with `gate.py` there).

| Check | bare configuration | owner configuration (`code`) |
| --- | --- | --- |
| A1 on B | pass: 14 tools / 11,523 bytes for all ten prompts | pass: 15 / 12,618 |
| A1 on A | six different lists, 13 / 8,950 to 20 / 15,148 | six lists, 14 / 9,509 to 21 / 16,243 |
| A2 | pass (five of the seven rows; Ultra and `cli/*` cannot be reached in the lab) | pass |
| A3 | pass | pass |
| A4: no extra tool, `json`, stopped midway | pass | pass |

- A4: `agent` appears once in all five requests over two resumes; the `json` session keeps its seven tools.
- Stopped in the middle of a turn: B closes the turn as failed ("available tools changed since this turn was saved"), then works normally. A does not continue that turn either.
- Waiting on a question: headless resume exits 5 (`interaction_required`) on both builds and leaves the session untouched. In the terminal B drops the question once (the call shows as failed); A asks it again. The session is usable afterwards. The "different registry snapshot" error of design decision 5 never appears.
- The wire bytes are 11,523 and 15,148, not the 11,526 and 15,151 of `design.md` (the same on A).

## 4.1 to 4.4 — live A/B, Sol and Astra half (2027-01-02, 03:29 to 04:13)

Harness, ledger and the full report: `/Volumes/Data/smith-audit-2027-01-01/ab-b/` (`README.md`, `ledger.jsonl`, `report.md`).
66 runs, all valid and all done, 2,857,328 input tokens (the estimate was 45M). The 42 `code` (GLM) runs are not run: the
zai plan is used up until 2027-01-05 02:08 and the fallback would have turned them into Sol runs.

Limits of these numbers: other Smith sessions ran on the same ChatGPT login during the whole test. Some were the owner's;
from 03:32 on, two were this program's own build jobs on `gpt-6.3-astra` (the fix batch 3 job and the feature-gates job).
Each ledger line records how many. This can move the cache share and so the cost figures; it does not touch the counts of
children started and of tools found.

| Rule | Result on the runs that exist |
| --- | --- |
| R1: delegation nobody needs | pass: 0 of 9 no-delegation runs on B started a child (0 of 9 on A) |
| R2: cost where delegating is natural | pass: B/A cost 0.96 (D1) and 0.86 (D2); children 4 and 6 on B, 6 and 6 on A |
| R3: finding `video_view` | Sol: used with success 3 of 3 on both builds, first at request 4 on B against 2 on A, which is exactly the limit of the rule (at most 2 later). Astra: 3 of 3, request 2 against 1 |
| R4: no harm | done 24 of 24 (Sol) and 9 of 9 (Astra) on both builds; cache share within 2 points |

- The task with `json` in its prompt (N3) takes 7 requests on B against 11 on A.
- Finding `video_view` costs more on B: 10,543 against 6,924 cost units on Sol, 6,283 against 4,983 on Astra.
- `web_fetch` and `generate_image` are found by the agent itself on both builds, as designed.
- `report.py` prints R3 and R4 as FAIL because a model of the rule (`code`) has no runs yet (checked in its code: a missing model sets the rule to fail; Sol passes both of its checks). The outcome by rules R1 to R4 stays open until the GLM half is in.
