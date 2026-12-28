---
created_at: 2026-12-28T08:16:14Z
updated_at: 2026-12-28T08:45:25Z
completed_at: 2026-12-28T08:45:25Z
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
