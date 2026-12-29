## ADDED Requirements

### Requirement: Background task identity and output isolation

Smith SHALL never reuse an ID in session history, including after resume,
fork or runtime replacement. Each task, including a child's or a handed-off
command, MUST start with a fresh spool and count all output toward its cap.

#### Scenario: Earlier task in history

- **WHEN** a new task runs with old history or logs on disk
- **THEN** polling and completion tails show only the new command's output
- **AND** polling or stopping a gone task by its old ID fails

### Requirement: Empty file observation

A current observation of an existing zero-byte file SHALL count as a full read.

#### Scenario: Fill an empty file

- **WHEN** Smith reads or observes an empty file and it remains unchanged
- **THEN** the read precondition for overwrite or delete is satisfied
