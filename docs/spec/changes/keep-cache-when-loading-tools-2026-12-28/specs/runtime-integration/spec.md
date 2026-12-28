## ADDED Requirements

### Requirement: A loaded tool is callable without changing the tool list

Loading a tool SHALL return its description and schema as the result, and the
model SHALL call it through the fixed `registry_call` tool, on every provider
whose tool list precedes the conversation and has no form for adding a tool
later.
Smith MUST apply the loaded tool's own validation, limits, approval, hooks,
display, and records to that call. A call to a tool that is not loaded or not
permitted MUST be refused without running anything.

#### Scenario: Approval names the real tool

- **WHEN** the model calls `web_fetch` through `registry_call`
- **THEN** the approval, the transcript, and the session record show `web_fetch`
  with its arguments

#### Scenario: Wrong arguments

- **WHEN** the arguments do not match the loaded tool's schema
- **THEN** the call fails without running, and the error names the wrong field

#### Scenario: A denied tool

- **GIVEN** a session limit that denies a tool
- **WHEN** the model names it in `registry_call`
- **THEN** the call is refused as it is for a native call
