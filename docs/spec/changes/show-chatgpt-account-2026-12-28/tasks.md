---
created_at: 2026-12-28T08:16:14Z
updated_at: 2026-12-28T08:45:25Z
---

# Show the signed-in ChatGPT account

- [x] Check claim paths against Codex and identify the local display surfaces.
- [x] Decode bounded, terminal-safe labels from existing ChatGPT bundles only for display.
- [x] Show the active login in `/status`, single and pooled logins in `/account`,
      and the newly connected login after a successful commit.
- [x] Add read-only `smith setup account` and document it and the TUI commands.
- [x] Test fixture logins, missing and hostile claims, switching and the privacy
      boundary, including versioned `-p` JSON.
- [x] Run affected workspace tests, the `smith` binary tests, formatting and strict validation.

## Restore usage and preserve logins

- [x] Observe single and pooled usage, prefer the safe server plan, and throttle background refreshes without losing newer replies or stale evidence.
- [x] Show measured windows, reset times and freshness in the picker, status, footer and read-only shell inspection.
- [x] Preserve the configured list on targeted sign-in and confirm listed removals before keeping one account.
- [x] Cover these paths with fixtures, check the privacy boundary and update the guides.
- [ ] Run affected tests, binary tests, formatting and strict validation again.
