---
created_at: 2026-12-29T16:13:25Z
updated_at: 2026-12-29T16:50:00Z
---

# Setup warnings and copy

## Why
Standalone screens capture drags they ignore. A stale model can undo a valid key replacement and custom Responses endpoints cannot refresh their model list.

## What changes
Reserve mouse reporting for chat, distinguish warnings from failures and refresh models after saving a key without tying credential storage to model readiness. Owner approved 2026-12-29.
