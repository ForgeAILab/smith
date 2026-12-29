## ADDED Requirements

### Requirement: User configuration in the home folder

Smith SHALL treat the user directory as the user's own when the home folder is
the workspace. It MUST still refuse authority and persistence settings from a
user directory or file that links into the repository Smith works in.

#### Scenario: A session starts in the home folder

- **GIVEN** the user's configuration sets approval and persistence
- **WHEN** Smith starts a session or lists sessions in the home folder
- **THEN** the settings apply and nothing is refused

#### Scenario: The user directory links into the repository

- **GIVEN** the user directory is a link to the repository's `.smith`
- **WHEN** Smith starts in that repository
- **THEN** its authority settings are refused as the repository's
