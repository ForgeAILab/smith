## ADDED Requirements

### Requirement: Private session pictures

Smith SHALL atomically store filtered pictures once by digest in private
session files, reference them from snapshots and local checkpoints, migrate
inline saves on write and preserve fork independence and child cleanup.

#### Scenario: Missing or damaged picture

- **WHEN** a referenced file cannot be verified on resume
- **THEN** a text placeholder replaces only that picture
