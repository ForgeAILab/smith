# Unreleased

## Fixes

- **Tool results say how to go on**: `task_output` ends with `[next_offset N]`;
  `task_output`, `search` and `list` stay under the inline window and say how
  to get the rest; a cut `read` points at `read` with the next line number;
  `search` says that the pattern is literal text when a pattern that looks
  like a regular expression finds nothing.
- **Prompt text**: the fault-report guidance is sent once in full; Smith's own
  text names tools as the model is given them (`registry_activate`,
  `artifact_read`); no guidance for a tool the profile denies.
- **Configuration**: `api_key = "env:NAME"` is refused with an error that names
  `credential` (it was sent to the provider as the key); a shared
  `inactivity_limit_ms` under 120000 works; guided setup no longer writes an
  8,192-token output cap for a custom endpoint.
- **Terminal**: a profile switch that cannot start keeps the previous profile
  in place of ending Smith; legacy-mode and withheld-plugin warnings show as
  one notice in place of text over the input row.

## Changes

- **`smith config show`** lists every resolved setting with its source;
  `smith config explain` with no key prints the same list. Secrets are not
  shown.
- **Faster start**: saved sessions are listed from a small
  `<session-id>.listing.json` beside each snapshot, a headless run does not
  list them at all, and one start reads each configuration file once.
- **Leftovers are swept**: temporary files of dead processes older than one
  hour are removed from the project's session folder, and the npx launcher
  removes fetched releases that are not the current one, older than 24 hours
  and not running. Logs are not touched.
