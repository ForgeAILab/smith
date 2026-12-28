---
created_at: 2026-12-28T11:23:00Z
updated_at: 2026-12-28T11:23:00Z
---

# Proposal: Work in the folder the user named

Status: approved by the owner on 2026-12-28.

## Why

`smith --project a/b/c` works in `a` when `a` holds a `.smith` folder, even
if `c` is its own git repository. Discovery takes the nearest ancestor with
`.smith` and nothing stops it. A headless job with `--approval allow-all` meant
for a private copy of a repository ran in the main tree instead, and only
stopped because its input files were missing there. Nothing in the output said
which folder Smith used.

## What Changes

- **`--project PATH` is the project root.** Smith does not search above it.
- **Without `--project`, the search stops at the git repository.** Starting from
  the current folder, the root is the nearest folder with `.smith`, no higher
  than the nearest git root. Without a `.smith` there, the root stays the
  current folder, as today.
- **Smith says where it works.** Interactive startup shows the root. A headless
  run prints it on stderr and adds `workspace` to the JSON result.
- **`smith config explain workspace`** prints the root and why it was chosen,
  without a model request.
- The help text says what each form does.

## Compatibility

`smith --project .` inside a subfolder now stays in that subfolder; before, it
moved up to a parent with `.smith`. The owner accepted this. Sessions are stored
by project root, so earlier sessions of such a run stay under the parent root.

## Impact

- Affected spec: `configuration`. Affected code: `smith-config` discovery, CLI
  help, headless output, and startup.
- The headless result gains one field; no field changes or is removed.
