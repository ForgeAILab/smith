---
created_at: 2026-12-28T08:16:14Z
updated_at: 2026-12-28T08:45:25Z
---

# Show the signed-in ChatGPT account

## Why

`authfile:chatgpt` identifies a storage slot, not the login in it. Users need
to tell which subscription they connected and distinguish pooled accounts.

## What Changes

- Show `name@example.com · Pro` for the active ChatGPT login in `/status`,
  for each login in `/account`, and for the login just connected on success.
  Extend setup with a read-only `smith setup account` for shell users.
- Read existing access-token claims locally. Codex's `login/src/token_data.rs`
  checks `email`, then `email` under `https://api.openai.com/profile`, and
  `chatgpt_plan_type` under `https://api.openai.com/auth`. No new sign-in,
  network request or bundle migration is required.
- Validate email and plan independently. Show a safe email alone if there is
  no usable plan. If the email is missing, unsafe or oversized, show
  `Signed in · email not available`, the reference and any usable plan.
- List pooled logins in order from the shell without refreshing or rewriting them.
- Keep the unverified label out of identity decisions, shared account state,
  persisted data, diagnostics, feedback and machine output.

## Impact

`client-surfaces`; ChatGPT bundle display, local CLI and TUI presentation,
fixture tests and user guides. No changes to credential selection or storage.
