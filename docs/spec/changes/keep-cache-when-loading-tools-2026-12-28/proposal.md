---
created_at: 2026-12-28T21:48:06Z
updated_at: 2026-12-28T23:11:37Z
---

# Proposal: Load tools and start turns without losing the cache

Status: approved by the owner on 2026-12-28, with earlier thinking kept by
default on every Chat Completions endpoint, not only Z.ai's.

## Why

Measured on 2026-12-28 in a 14K-token session, with new content in every run:

| Event | GPT-6.1 and 6.3 | GLM-5.3 |
|---|---|---|
| Load a tool mid-session | 59 new tokens (4 of 4 runs) | about 9,600 sent again (3 of 3) |
| Send the next message | 30 new tokens (1 run) | about 9,500 sent again (3 of 3) |

The amount sent again grows with the conversation.

- **Loading a tool** adds its schema to `tools`, which GLM and Anthropic place
  ahead of the conversation. Anthropic documents that this invalidates the
  whole cache.
- **The next message** drops GLM's earlier thinking. Agent Runtime treats
  unsigned thinking as replayable only within its own turn. Z.ai documents the
  opposite for the Coding Plan endpoint: earlier `reasoning_content` must come
  back complete and unmodified.

## What Changes

- **Keep the model's thinking.** Agent Runtime returns a model's own thinking
  from earlier turns on every Chat Completions endpoint. Compaction may still
  remove it. Changing the effort or turning thinking off keeps it.
- **Never edit the tool list on GLM.** `tools` stays as it was at the first
  request. Loading a tool returns its description and schema as the result, and
  the model calls it through one fixed tool, `registry_call`. Agent Runtime
  unwraps the call before validation, approval, hooks, display and records, so
  it is the real tool everywhere else.
- **Use the native form where there is one.** Anthropic gets a `tool_addition`
  block at the end of the conversation. OpenAI keeps today's form, which is
  already cheap.
- **One step fewer.** `registry_search` returns the schema of an exact or single
  match, so the model can call it straight away.

## Not Included

- Changing which tools are loaded at the start.
- Removing a loaded tool before the session ends.

## Risks

- A model may fill in `registry_call` less reliably than a native tool.
  Arguments are checked against the schema and errors name the field. The change
  ships only if GLM-5.3 makes no more failed calls than with native tools over
  20 runs.
- Earlier thinking takes context space on GLM. It is cached, and compaction
  removes it first.

## Impact

- Affected specs: `prompt-cache`, `runtime-integration`.
- Affected code: Agent Runtime (reasoning replay, activation, tool dispatch,
  the Anthropic adapter) and Smith's provider declarations. It needs a new
  Agent Runtime release after 0.16.2.
