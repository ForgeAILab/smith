# Changelog

## Unreleased

- **Breaking for source builds with `--no-default-features`:** MCP servers and
  local model programs are now optional. Add `--features mcp,cli-agents` to
  keep both. `cli-agents` includes `command-jsonl`. Defaults and released
  binaries keep both features. See [build options](docs/modules.md#choose-a-build).
