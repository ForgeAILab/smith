## ADDED Requirements

### Requirement: The agent is told when to stop

Smith's system prompt SHALL tell the model to change its approach or report the
blocker after repeated attempts at one objective produce no new evidence, and to
deliver what was asked before starting optional work once the main goal is met.
Smith SHALL NOT interrupt a turn on this basis.

#### Scenario: Every root and child prompt carries the rule

- **WHEN** Smith composes the system prompt for a root or child session
- **THEN** the prompt contains the stopping rule once
