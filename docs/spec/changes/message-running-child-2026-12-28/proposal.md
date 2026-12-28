---
created_at: 2026-12-28T10:43:45Z
updated_at: 2026-12-28T10:43:45Z
---

# Proposal: Message a child while it works

Status: approved by the owner on 2026-12-28.

## Why

The owner wants subagents to be interactive, as in Codex and Claude Code.
`agent follow_up` refuses a child that is not idle, so a parent that sees a
child going the wrong way can only wait for it or stop it.

## What Changes

- `agent follow_up` on a running child sends the text into the child's current
  turn through agent-runtime 0.16.2's `DelegationCoordinator::steer`. The child
  sees it at its next step and reports once, as before.
- The result says which happened: a new task started, or a message reached the
  running task.
- A child that finishes at that moment gets the text as an ordinary follow-up,
  so the message is not lost.
- The session's child view shows the message where the child received it.
- Move Smith from agent-runtime 0.15.0 to 0.16.2. That release also fixes long
  sessions that failed with `invalid_pairing` once compaction ran.

## Not Included

- A new `agent` action. One verb for "tell this child something" is easier for
  a model than choosing between two by the child's state.
- Messages from a child to its parent before it finishes.

## Impact

- Affected spec: `child-agents`. Affected code: `smith-runtime` delegation and
  prompt sections, and the runtime pin.
