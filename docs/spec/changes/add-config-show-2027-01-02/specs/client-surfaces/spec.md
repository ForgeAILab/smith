## ADDED Requirements

### Requirement: Config show command

`smith config show` SHALL list resolved keys with values in sorted key order,
one per line as `key = value  (source)`, redacting secrets. `smith config explain`
without a key SHALL print the same list with the same selection options.

#### Scenario: Plain listing

- **WHEN** the user runs `smith config show` with a valid selection
- **THEN** the listing includes `approval.mode` with its value and winning source

#### Scenario: Inline key is not shown

- **GIVEN** a provider with an inline `api_key`
- **WHEN** the user runs either listing command
- **THEN** the key's value is redacted and the secret does not appear
