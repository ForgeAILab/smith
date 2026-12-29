## ADDED Requirements

### Requirement: TOML compatibility
Smith SHALL use one winnow 1.x TOML stack on Rust 1.88 and preserve configuration and plugin manifest behavior.

#### Scenario: Read an existing file
- **WHEN** Smith loads a configuration or manifest
- **THEN** it returns the same values or rejects it at the same location

#### Scenario: Edit user configuration
- **WHEN** setup, account, model or profile changes edit a value
- **THEN** all bytes outside the change, including comments, quoting, spacing and line endings, are preserved
