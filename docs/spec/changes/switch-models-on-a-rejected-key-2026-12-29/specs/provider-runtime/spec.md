## MODIFIED Requirements

### Requirement: Bounded request-level model fallback

The shared Agent Runtime SHALL select and replan an ordered fallback candidate
for ordinary provider-backed main and child requests on credential rejection, typed quota exhaustion,
exhausted transient network/timeout/server/rate-limit failures, or the configured
first-response deadline. Each binding SHALL be selected at most once per user
turn; the successful candidate SHALL serve subsequent steps in that turn.
Fallback MUST preserve original turn limits and cancellation, MUST NOT replay
completed tools, and MUST NOT advance after meaningful response progress or
when request replay is unsafe. On rejection Smith SHALL try eligible ChatGPT logins as on quota exhaustion
before changing model. Every switch SHALL be visible, including in headless
and child runs. New user turns SHALL start with the configured
primary. No fallback SHALL be inferred for unconfigured auxiliary/synthetic work.

#### Scenario: Transient retries precede failure fallback

- **GIVEN** the primary fails with transient server errors before response progress
- **WHEN** its retry allowance is exhausted while the turn still has time
- **THEN** the shared runtime activates the next compatible candidate and replans the pending request
- **AND** all failed attempts remain observable with their actual bindings

#### Scenario: Cancellation or hard failure

- **WHEN** the user cancels, the turn deadline expires, or the candidate fails with a generic bad request
- **THEN** the runtime preserves that terminal outcome without dispatching another candidate

#### Scenario: Continuation preserves completed tool work

- **GIVEN** a tool completed and its canonical result is already in history
- **WHEN** the next model request fails safely before response progress
- **THEN** the next candidate receives a replanned continuation including that result
- **AND** the completed tool is not run again

#### Scenario: No candidate can serve the request

- **WHEN** every configured candidate fails or is incompatible with the current request
- **THEN** the turn fails once with a redaction-safe summary of attempted/skipped bindings and reasons
- **AND** it does not cycle back to an earlier candidate or reset the turn budgets

#### Scenario: Rejected key

- **WHEN** the provider rejects a key and a configured alternative remains
- **THEN** one plain line identifies the rejection, next route and credential repair command
- **AND** without another route the rejection stays terminal
