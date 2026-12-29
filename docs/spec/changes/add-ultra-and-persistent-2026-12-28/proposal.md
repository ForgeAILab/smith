---
created_at: 2026-12-29T01:51:14Z
updated_at: 2026-12-29T01:51:15Z
---

# Proposal: Ultra and Persistent efforts for ChatGPT models

Status: requested by the owner on 2026-12-28.

## Why

Smith offers `ultra` for ChatGPT models and sends that word to the server, which
rejects it, so choosing it fails every turn. Codex treats `ultra` and
`persistent` as modes of the client. Checked live on 2026-12-28: the endpoint
accepts `xhigh` and also `disabled`, the value Codex sends for `persistent`,
although its error message does not list `disabled`.

## What Changes

- **Ultra** sends `xhigh` and tells the model to hand independent work to
  subagents without being asked.
- **Persistent** sends `disabled` and tells the model to keep working until the
  goal is met and checked. GPT-6.3 Astra only, as in Codex.
- Each model offers only the modes it supports; Luna loses `ultra`.
- Smith says what a mode does when it is chosen.

## Not Included

- The 24-hour deadline note Codex adds. Persistent has no deadline unless the
  user sets one, so nothing in the prompt changes while it runs.
- Waiting out a lost connection, which needs Agent Runtime and follows in
  `wait-out-lost-connections-2026-12-28` there.

## Impact

- Affected specs: `provider-runtime`, `client-surfaces`.
- Affected code: the trusted ChatGPT records, the ChatGPT request, prompt
  sections, the effort picker, help and guides. No new dependency.
