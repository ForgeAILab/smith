---
created_at: 2026-12-29T03:28:39Z
updated_at: 2026-12-29T03:28:40Z
---

# Proposal: Wait for the connection to come back

Status: part of the stability work the owner asked for on 2026-12-28.

## Why

Smith gave up after a fixed number of retries, so an outage of a few minutes
ended the turn. That stopped a 20-minute unattended run on 2026-12-28.

## What Changes

- When an endpoint that has already answered in the session can no longer be
  reached, the request is tried again for up to 30 minutes,
  with a gap that grows from 15 seconds to one minute. `limits.offline_wait_ms`
  changes the time, and `0` turns the wait off. Esc still stops it at once.
- The live row says that Smith is waiting for the connection. One notice covers
  the whole wait.

## Impact

- Needs Agent Runtime's `offline_wait_ms`. Adds one setting.
- Errors the endpoint returns are retried as before.
