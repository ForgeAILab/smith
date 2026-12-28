---
created_at: 2026-12-28T06:24:55Z
updated_at: 2026-12-28T06:24:55Z
---

# Proposal: Short child replies, detail on request

Status: approved by the owner on 2026-12-28.

## Why

The owner: "subagent usually dont need to reply that much. but if agent need
datail log, can access the full log instead or just ask the agent. like codex
does. interactive sub agent. but this artifact gets too big and fills the
context."

- Nothing keeps a child's reply short. Smith delivers up to 64 KiB of it into
  the parent's context.
- Looking at a child's log is worse. In session 0c40e97f the parent called
  `agent transcript` 14 times to see what two children were doing. Each page
  brought up to 8 KiB, and `agent` output added 109 KB to its context.
- The child keeps its whole conversation after it finishes, so asking it is
  cheaper than reading its log. The guidance does not say so.

## What Changes

- **Children are told to report briefly:** the result, files changed, checks
  run, and open problems in about 250 words, unless the task asks for a
  specific form.
- **The parent receives a long reply as its beginning.** Automatic delivery and
  `agent wait` use a 4 KiB report cut-off instead of the 64 KiB
  ceiling, bounded by `context.tool_output_inline_bytes` or
  `limits.tool_output_limit_bytes` when either is smaller. An explicit
  `agent result` still returns the whole reply up to the
  ceiling.
- **`agent transcript` answers questions about the log.** By default it returns
  an outline with one short line per entry. `query` returns the entries that
  contain a text, with a short excerpt of each. Both start with the newest
  steps or matches so the parent can see current progress in one call. Each
  page reads chronologically; the cursor goes back in time. `entry` returns
  one entry.
- **The guidance says to ask first:** use `follow_up` for detail from a finished
  child, and the transcript when the child cannot answer.

This replaces the 2026-10-25 rule that a child's report arrives whole up to the
output ceiling.

## Not Included

- Messaging a child while it runs, as Codex allows. It probably needs an
  agent-runtime change.
- A log file on disk. It would sit outside the project, where a read needs
  approval and a read-only parent has no shell to search it with. `query` gives
  the same access under the existing ownership and redaction checks.
- New configuration keys.

## Impact

- Affected spec: `child-agents`.
- Affected code: `smith-runtime` delegation, tool output, and prompt sections.
  No agent-runtime change: its delivery already falls back to an excerpt and an
  artifact reference above `delivery_inline_bytes`.
