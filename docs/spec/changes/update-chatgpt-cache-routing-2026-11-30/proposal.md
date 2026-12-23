---
created_at: 2026-11-30T12:16:51Z
updated_at: 2026-11-30T12:16:51Z
---

# Proposal: Keep the ChatGPT cache route and the tool list stable

## Why

Short gpt-5.6-luna canaries on 2026-11-30 (Smith harbor report
`prog-bench-2026-11-29/canaries-cache-fix.md`) found two avoidable misses on
runtime v0.13.0.

1. **`write_todos` changed the tool list on request 2.** Nearly every luna
   session found it through `registry.search` and activated it, so the
   provider re-read the whole prompt (about 5K tokens per session).
   `artifact.read` was already pinned for the same reason.
2. **A request without a cache identity was routed to another server.** The
   ChatGPT adapter sent the plan's cache identity key as `prompt_cache_key`
   and `session-id`. That key changes on every tool activation, and Agent
   Runtime omits the identity when a request has a changing system block after
   history was sealed (the low-budget notice, or a todo plan reconciled at the
   end of an interrupted turn). The adapter then fell back to the session id.
   In a three-turn session, the first request of turn 2 re-read 57K of a 61K
   prompt; the next request, keyed again, read 59.8K from cache.

## What Changes

- `write_todos` joins the tools pinned from the first request when the session
  registers it (about 153 tokens of schema per request).
- The ChatGPT adapter sends the session id as `prompt_cache_key` and
  `session-id` on every request of the session, as Codex sends its conversation
  id. The cache identity still identifies the cached prefix for evidence and
  maintenance; it no longer chooses the route.

## Impact

- Affected spec: `runtime-integration`.
- Affected code: `smith-runtime` (`capability_limits.rs`,
  `chatgpt/provider.rs`), tests and headless fixtures.
- Read-only child agents also hold `write_todos`; it changes only the child's
  own plan.
- The route of an existing ChatGPT session changes once on upgrade.
