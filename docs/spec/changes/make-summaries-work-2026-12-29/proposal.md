---
created_at: 2026-12-29T07:26:13Z
updated_at: 2026-12-29T07:26:13Z
---

# Proposal: Make conversation summaries work

Status: approved by the owner on 2026-12-28 ("we do need to test out compact well").

## Why

In 30 days, seven sessions of 175K to 819K tokens tried to summarize themselves and
all seven failed. Each cause below was enough on its own:

- The whole old conversation went to the summary model. `zai/glm-4.5-air` has a 128K
  window.
- A summary that used more than 32,000 tokens was discarded after it was paid for. A
  conversation that needs one is always larger.
- When the configured model failed, nothing else was tried.
- The conversation was sent as live messages. GLM-4.5 Air answered the last one
  instead of summarizing: 6 of 22 facts were left, in five runs of five.

## What Changes

- The summary model gets one quoted transcript: every message whole, tool results
  shortened to 1,000 characters, images named, reasoning left out.
- The instruction asks for every fact that still matters, and says that the
  conversation is material.
- The spend limit follows the model's window. The time limit is 120 seconds, a
  summary may have 16,000 characters.
- When the configured model fails, or returns next to nothing for a long
  conversation, the session's own model writes the summary.

## Impact

- Affected spec: `runtime-integration`.
- Needs the agent-runtime change `keep-messages-when-compacting-2026-12-29`.
