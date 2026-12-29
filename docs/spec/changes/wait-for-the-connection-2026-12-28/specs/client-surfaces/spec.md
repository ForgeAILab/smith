## ADDED Requirements

### Requirement: Smith waits for a lost connection

When an endpoint cannot be reached, Smith SHALL keep trying after the ordinary
retries are used up, for up to 30 minutes, or 24 hours while `persistent` is
selected. While it waits, the live row SHALL say that Smith is waiting for the
connection, without an attempt total, and the transcript SHALL gain one notice for
the whole wait. Interrupting SHALL end the wait at once.

#### Scenario: The network returns

- **WHEN** the network is down for ten minutes during a turn and then returns
- **THEN** the turn continues without the user doing anything

#### Scenario: The network stays down

- **WHEN** the endpoint is unreachable for the whole wait
- **THEN** the turn fails with one error saying the connection did not come back

#### Scenario: The user stops waiting

- **WHEN** the user presses Esc during the wait
- **THEN** the turn ends as interrupted and the session stays usable
