## ADDED Requirements

### Requirement: Independent fallback controls
Smith SHALL keep run and session model choices, window, effort and output limits on the primary. Each fallback uses its own model controls or defaults.

#### Scenario: Primary window is incompatible with the fallback
- **WHEN** a run selects 60k and the shared fallback has a flat limit
- **THEN** both routes build with their own limits

#### Scenario: Invalid fallback
- **WHEN** an otherwise valid session cannot build its shared `fallback_profile`
- **THEN** warn once and continue without it; a bad explicit profile fallback list remains an error
