---
created_at: 2026-12-29T21:08:20Z
updated_at: 2026-12-29T21:08:20Z
---

# Proposal: Start in the home folder

## Why

Started in the home folder, Smith refused the user's own configuration:
"cannot control user-scoped persistence". There the project's `.smith` is the
user directory. Discovery knows this and does not load it as a project layer,
but the check before a session start compared paths only.

## What Changes

- The check treats the user directory of the home folder as the user's.
- A user directory or file that links into a repository stays refused when
  Smith works in that repository.

## Impact

- `smith-runtime` host policy; no configuration changes.
