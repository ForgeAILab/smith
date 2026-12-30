---
created_at: 2026-12-30T21:37:25Z
updated_at: 2026-12-30T21:37:25Z
---

# Proposal: /compact always runs

Status: approved by the owner on 2026-12-30 ("should always run and model should decide what file to keep").

## Why
`/compact` used the retention of automatic compaction, a tenth of the window. On a 1M model it refused every chat under about 100K tokens.

## What Changes
- `/compact` keeps recent user messages and the latest exchange, and summarizes everything before it.
- The summary model chooses which opened files stay in full. This holds for every summary of the main conversation.
- The notice for an empty request says what is really the case.

## Impact
- Affected spec: `runtime-integration`. No agent-runtime change. Automatic retention stays as it is.
