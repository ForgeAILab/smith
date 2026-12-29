---
created_at: 2026-12-29T03:10:48Z
updated_at: 2026-12-29T03:20:23Z
---

# Proposal: Let long answers finish

Status: part of the stability work the owner asked for on 2026-12-28.

## Why

One 300-second limit covered a whole request, so a model that was still answering
was cut off, its output discarded, and the request sent again. In 818 sessions
from the last 30 days this ended 37 requests. In 36 of them ordinary output was
arriving at that moment: 60,000 to 100,000 characters on GLM, mostly long files.
Some were cut off six times in a row, which is half an hour of paid work with no
result.

## What Changes

- The endpoint gets five minutes to begin its response.
- Once it has begun, only silence for 60 seconds, the byte limit, or one hour in
  total ends it.

## Impact

- Affected code: `smith-runtime`'s HTTP transport. No setting changes.
- A stream that never ends is now stopped after an hour instead of five minutes.
  The user can interrupt it at any time.
