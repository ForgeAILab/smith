## MODIFIED Requirements

### Requirement: Compaction instructions and persistent controls

Smith SHALL take all text after `/compact` as instructions for that attempt and
SHALL accept `/compact-settings model`, `/compact-settings instructions`, and
`/compact-settings idle` for persistent defaults. `/compact-settings` alone
SHALL show the summary model and the idle setting in effect. Setting commands SHALL run only at an idle boundary and SHALL
preserve comments and unrelated user configuration through validated atomic
publication. `default` SHALL remove the corresponding user-layer override.
The active idle session SHALL adopt the committed selection safely.

#### Scenario: A user customizes one summary

- **WHEN** a user runs `/compact preserve the test results and next steps`
- **THEN** those instructions apply only to that attempt and no config is written

#### Scenario: A user changes the default summary model

- **WHEN** a user runs `/compact-settings model zai/glm-4.5-air`
- **THEN** Smith validates and persists the default and applies it to subsequent compaction
- **AND** canonical history and prior summary provenance remain recoverable

#### Scenario: A user changes a model's idle cutoff

- **WHEN** a user runs `/compact-settings idle 15m`
- **THEN** Smith persists 900000 milliseconds for the active provider/model
- **AND** reports the effective value and its source

#### Scenario: Instructions begin with a setting's name

- **WHEN** a user runs `/compact model decisions and why we made them`
- **THEN** the whole text is the instruction and no setting changes
