## MODIFIED Requirements

### Requirement: Account usage visibility and manual switching
Setup and chat SHALL show ids, masked identity, usage, reserve, active login and temporary reset. Both SHALL persist manual selections. Setup edits SHALL preserve comments and connect SHALL distinguish replace from named addition without losing other logins. Addition SHALL store the login under `authfile:<id>` and reject occupied entries. Switches SHALL be announced in chat or stderr and identified by position and id in structured output, never by secrets.

#### Scenario: Add and choose
- **WHEN** a user adds a new login and runs `smith setup account use backup`
- **THEN** the chosen main persists without overwriting unrelated entries
