## ADDED Requirements

### Requirement: Named account selection
Smith SHALL preserve declaration order for accounts with credential references and optional reserve percentages. Legacy entries retain their reference-derived ids and stored selection. A run flag overrides a profile which overrides stored choice; ids, positions and references are equivalent.

#### Scenario: Pin backup
- **WHEN** `--account backup` overrides a profile
- **THEN** same-provider requests including children inherit backup unless independently profiled, without updating the stored main account
