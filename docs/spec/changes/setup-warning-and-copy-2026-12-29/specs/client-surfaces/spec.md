## MODIFIED Requirements

### Requirement: Smith-owned pointer text selection
Only chat SHALL enable button and drag reporting, retaining wheel scrolling and selection from rendered cells, including embedded setup. Standalone setup and resume pickers SHALL leave selection to the terminal. Exit and failure SHALL leave reporting off.

#### Scenario: Copy across handoff
- **WHEN** setup hands off to chat
- **THEN** native selection gives way to Smith selection and a drag over a masked `/connect` key copies only the mask

## ADDED Requirements

### Requirement: Setup warnings and credential refresh
Setup SHALL label differing values with `warning:` in the theme warning color and retain errors for failures. Credential-only edits SHALL survive unrelated preflight failures, with a warning and model-selection guidance. Other setup edits SHALL remain transactional. Storage and read-back failures SHALL roll back. A saved key SHALL trigger a short bounded provider refresh that cannot undo the save.

#### Scenario: Missing model
- **WHEN** the refreshed list omits the configured model
- **THEN** one warning names it and up to three similar offered models

#### Scenario: Custom Responses endpoint
- **WHEN** a custom `openai-responses` provider lists models without token limits
- **THEN** sync uses the same bearer listing, trust and size limits as `openai-compatible` and pickers offer those models without assuming limits
