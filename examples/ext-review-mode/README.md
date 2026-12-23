# `ext-review-mode`

A zero-capability TypeScript process extension demonstrating Smith's `smith-ext/1` seams:

- **Executable slash command** (`toggle [on|off]`) toggling review state without issuing a provider request.
- **`ToolViewResolver`** narrowing the active tool view by denying `edit` and `shell` while review mode is on.
- **`ContextContributor`** adding a brief ephemeral review instruction while active.
- **`EventObserver`** counting completed turns from redaction-safe `SmithEvent` projections.
- **`StatusItem`** showing `review-mode on|off (N turns)` in the status surface.

## Try it

```sh
smith plugin add ./examples/ext-review-mode
```

The command is then `/ext-review-mode/index:toggle`.

Or copy `index.ts` to `~/.smith/extensions/review-mode.ts` and run `/extensions reload`; the command is then `/review-mode:toggle`.
