---
created_at: 2026-12-29T14:58:46Z
updated_at: 2026-12-29T15:33:23Z
---

# Proposal: Fix three reported tool bugs

Status: approved by the owner on 2026-12-29.

## Why

Reused task IDs and logs can pass off old test results as new. Agents are
sent to a question tool they cannot activate, and a full read of an empty
file does not count for editing.

## What Changes

Give each task a fresh identity and bounded spool, advertise questions only
when available, and count observed empty files as fully read. Do not restore
processes on resume or relax version checks.

## Impact

`tool-execution` and `client-interaction` in smith-runtime and smith-tools.
