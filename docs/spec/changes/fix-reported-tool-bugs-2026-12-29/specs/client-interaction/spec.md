## ADDED Requirements

### Requirement: Question tool availability

Smith MUST advertise `ask_user` only when authorized and answerable.

#### Scenario: No question handler

- **WHEN** a headless agent receives prompts, tool descriptions or listings
- **THEN** none advertises the unavailable question tool

#### Scenario: Interactive questions enabled

- **WHEN** an authorized agent searches for and activates `ask_user`
- **THEN** both operations find the tool
