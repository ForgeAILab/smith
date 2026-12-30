---
created_at: 2026-12-29T23:39:35Z
updated_at: 2026-12-30T00:24:39Z
completed_at: 2026-12-30T00:24:39Z
---

## 1. Implementation
- [x] 1.1 Classify plan errors and validate reset times in HTTP and stream responses.
- [x] 1.2 Persist and show provider/login resets without storing keys.
- [x] 1.3 Skip spent logins across routes, with session notices, explicit choices and last-route probes.
- [x] 1.4 Verify with local servers, workspace checks and strict spec validation.

## 2. Fallback isolation
- [x] 2.1 Test and isolate primary model overrides from fallback settings.
- [x] 2.2 Warn once and omit a broken shared fallback; keep explicit lists strict.
- [x] 2.3 Repeat the workspace, CLI and spec checks.
