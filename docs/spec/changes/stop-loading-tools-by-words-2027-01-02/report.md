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
