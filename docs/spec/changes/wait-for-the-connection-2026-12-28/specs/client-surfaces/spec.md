## ADDED Requirements

### Requirement: Smith waits for a lost connection

When an endpoint cannot be reached, Smith SHALL keep trying after the ordinary
retries are used up, with a growing gap of at most one minute, for as long as
`limits.offline_wait_ms` allows. The default SHALL be 30 minutes, and `0` SHALL
turn the wait off. While it waits, the live row SHALL say that Smith is waiting for the
connection, without an attempt total, and the transcript SHALL gain one notice for
the whole wait. Interrupting SHALL end the wait at once.

#### Scenario: The network returns

- **WHEN** the network is down for ten minutes during a turn and then returns
- **THEN** the turn continues without the user doing anything

#### Scenario: The network stays down

- **WHEN** the endpoint is unreachable for the whole wait
- **THEN** the turn fails with one error saying the connection did not come back

#### Scenario: The wait is turned off

- **GIVEN** `limits.offline_wait_ms = 0`
- **WHEN** the endpoint cannot be reached
- **THEN** the turn fails once the ordinary retries are used up

#### Scenario: The user stops waiting

- **WHEN** the user presses Esc during the wait
- **THEN** the turn ends as interrupted and the session stays usable
