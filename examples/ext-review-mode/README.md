# `ext-review-mode`

A zero-capability TypeScript process extension demonstrating Smith's `smith-ext/1` seams:

- **Executable slash command** (`/ext-review-mode:toggle [on|off]`) toggling review state without issuing a provider request.
- **`ToolViewResolver`** narrowing the active tool view by denying `edit` and `shell` while review mode is on.
- **`ContextContributor`** adding a brief ephemeral review instruction while active.
- **`EventObserver`** counting completed turns from redaction-safe `SmithEvent` projections.
- **`StatusItem`** showing `review-mode on|off (N turns)` in the status surface.

## Try it

```sh
smith plugin add ./examples/ext-review-mode
```

Or copy `index.ts` into `~/.smith/extensions/review-mode.ts` and run `/extensions reload`.
