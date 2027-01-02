---
created_at: 2027-01-02T06:41:06Z
updated_at: 2027-01-02T06:53:09Z
---

# Proposal: Stop loading tools by words

Status: approved by the owner on 2027-01-02. They chose the option ("i think it is more like we need some testing. but yep 1 sounds good") and then approved this proposal and its live test ("approve.").

## Why
Smith adds tools to a request by itself, from words in the user's first message. A word list loads `agent` (`review`, `agent`, `parallel`, `investigate`). Every tool declares the kinds `json` and `text`, so a message with one of those words loads seven tools at once; a file name such as `notes.json` is enough. Only the 64 alphabetically first distinct words are looked at, so a word that works in a short message fails in a long one.

In 153 real sessions this loaded tools in 73 and the tools were called in 9. The model loaded a tool by itself once and never called it. `agent` was called in 0 of the 81 sessions where words had not loaded it (audit of 2027-01-01, row A7). The owner's earlier decision: discovery is agent-driven, not keyword lists.

## What Changes
- Smith no longer adds a tool because of a word in a message. The word lists and the `json`/`text` kinds leave the tool descriptors. The agent loads other tools itself through the registry, as it can today.
- `agent` is in every request of a root session whose profile delegates, from the first request. Not for children, not with `delegation = false`, not for a profile that denies `tool:agent`. `cli/*` models keep their own tools.
- The delegation text and the `agent` tool are now sent together or not at all. No prompt text moves.
- What stays: built-in guides load on their authored keywords, installed skills on their full name, the advisor tool whenever an advisor is set. A message that holds a tool's exact name still loads that tool; Smith cannot switch that off from its side.
- A session saved before the change gains `agent` once when it is resumed. Tools it had loaded stay, as long as their definition did not change. No checkpoint constant changes.
- Testing comes first. Free checks (fixtures and the capture lab) must pass before any live run. Then a live A/B of 90 runs on `chatgpt/gpt-6.1-sol` and `zai/glm-5.3` decides whether this ships as written, ships with one prompt line about the cost of a child, or keeps a word list for `agent`.

## Impact
- Affected specs: `harness-policy`, `child-agents`, `runtime-integration`.
- Affected code: `smith-runtime` (`abilities.rs`, `capability_limits.rs`, `factory/construction.rs`), tests, seven headless fixture sets, `README.md`, `docs/security.md`.
- No agent-runtime change and no runtime version.
- **BREAKING (behaviour):** a first message no longer decides the tool list. `video_view`, the goal tools, `artifact.list`, `ask_user` and MCP tools are loaded only when the agent asks for them.
- Expected effect, from the 153 sessions: this change costs tokens. `agent` adds 767 tokens to each request of the 81 sessions that had no `agent` (2.84M). The `json` rule's other six tools leave 49 sessions (854 to 926 tokens per request, 0.93M). Net: 1.90M more input tokens, 0.22% of all input, almost all read from cache. What it buys is a request that does not depend on wording, and delegation that is there when the model wants it.
- Live test: about 45M input tokens (about 3M not from cache) and 0.5M output tokens. The runner stops at 70M.
- Not in this change: the 64-word cut (runtime; it still applies to guides, skill names and exact tool names), the web guidance (the other half of REQ-2), `ask_user` in the terminal, the registry tools themselves. The reasons, the alternatives and the numbers are in `design.md`.
