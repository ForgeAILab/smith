## ADDED Requirements

### Requirement: A response that is still arriving is not cut off

Smith SHALL limit how long an endpoint may take to begin a response separately
from how long the response may last. While bytes keep arriving, Smith MUST NOT end
a response within its first 30 minutes because of elapsed time. Silence, a byte
limit, cancellation, and a user's own time limit SHALL still end it.

#### Scenario: A model writes a long file

- **WHEN** a response streams steadily for ten minutes
- **THEN** Smith receives all of it in one attempt

#### Scenario: The endpoint never answers

- **WHEN** no response begins within five minutes
- **THEN** the attempt fails with a retryable timeout

#### Scenario: The endpoint goes quiet

- **GIVEN** a response that has begun
- **WHEN** no byte arrives for 60 seconds
- **THEN** the attempt fails with a retryable timeout
