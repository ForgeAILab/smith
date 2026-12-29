---
created_at: 2026-12-29T04:43:36Z
updated_at: 2026-12-29T04:59:26Z
---

# Proposal: Stop loading skills nobody asked for

Status: approved by the owner on 2026-12-28 ("can we block claude skill for now?").

## Why

A `sol` job got an order to change a Minecraft mod and changed nothing. Smith had
loaded the `spec-apply-codex` skill by itself, which says all code must be written
by an agent that only exists in Claude Code. The order never mentioned it; it
shared words such as "code", "work", "small" and "changes" with the description.

Two shared words are enough today. In the last 30 days Smith loaded a skill this
way in 320 of 847 sessions, mostly unrelated ones such as
`remotion-to-hyperframes`. Of 2,113 prompts, 980 match some skill on two words
and 20 contain a skill's full name.

## What Changes

- Smith loads an installed skill by itself only when the prompt contains its full
  name. The agent can still find any skill with `registry.search`, and `/<name>`
  still loads one.
- `skills.shared = false` leaves out the `.agents/skills` folders that other
  agents use too. The default stays `true`.
- Built-in guides keep their own short keyword lists.

## Impact

- Affected specs: `harness-policy`, `configuration`.
- Affected code: `smith-runtime` skills, `smith-config`, `smith-cli`.
