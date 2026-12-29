## MODIFIED Requirements

### Requirement: Usage-aware credential rotation
Before output Smith SHALL automatically try eligible accounts once each per turn before model fallback, including unattended and child calls. Ask mode requires confirmation (including threshold offers); off and explicit pins never rotate. Exhaustion SHALL cool until reset or a bounded default. A shared swap SHALL expire at main reset, returning running sessions at a cold turn boundary or on exhaustion. All spent SHALL report earliest reset.

#### Scenario: Headless quota failure
- **WHEN** main hits quota before streaming
- **THEN** Smith announces and retries on backup without changing the preferred login

#### Scenario: Reserve reached between steps
- **WHEN** any reply or refreshed usage window reaches the reserve boundary
- **THEN** Smith treats that account as exhausted before the next request unless pinned, explaining how to override a blocked reserve
- **AND** usage older than three minutes is refreshed before spending reserved accounts and missing usage warns once without stopping work
