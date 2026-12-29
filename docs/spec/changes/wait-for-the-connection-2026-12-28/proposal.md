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

- A request that cannot reach its endpoint is tried again every 15 seconds for up
  to 30 minutes, and for 24 hours in Persistent. Esc still stops it at once.
- The live row says that Smith is waiting for the connection. One notice covers
  the whole wait.

## Impact

- Needs Agent Runtime's `offline_wait_ms`. No setting is added.
- Errors the endpoint returns are retried as before.
