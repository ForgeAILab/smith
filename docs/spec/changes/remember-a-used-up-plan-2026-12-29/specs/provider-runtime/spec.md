## ADDED Requirements

### Requirement: Remember a used-up plan
Smith SHALL treat error codes 1308, 1309, 1310 and 1113 as non-retryable exhaustion regardless of status or stream framing, without changing 1302. Only for z.ai and bigmodel.cn hosts, interpret the advertised reset as UTC+8 and remember it if future and within eight days. Share it across processes and models by provider and credential reference (digest inline keys), never storing a key. Show active resets in account setup or status.

#### Scenario: Resume before reset
- **WHEN** a main, child, summary, advisor or vision request would reuse a spent login
- **THEN** skip it without a request, preferring eligible pool logins before configured fallback, and announce the reset and switch once per session
- **AND** a new login or expired reset permits normal routing

#### Scenario: Probe a remembered login
- **WHEN** there is no other route, or the user explicitly selects a model for the first time in a session
- **THEN** try the login once despite the memory and clear it on success
