## ADDED Requirements

### Requirement: Keep credentials out of model-visible content
Smith SHALL replace configured and loaded credentials, including inactive ones,
with stable `[secret:NAME]` markers before model delivery, user display and
session persistence. Discovery SHALL NOT prompt or unlock the Keychain. Only
recognition of distinctive unknown tokens and private keys MAY be disabled
with `secrets.patterns = false`.

#### Scenario: Live and replayed text
- **WHEN** user, instruction, tool, reasoning, summary or historical text contains a credential
- **THEN** providers, advisors, children and external agents receive markers, including on replay from old artifacts and snapshots, and new session files store no clear value.

#### Scenario: Precise discovery
- **WHEN** credentials are collected or text is pasted
- **THEN** exclude short (<12 characters) and repeated-character literals, login account IDs and non-sensitive MCP headers; match the token in Bearer/Basic headers, uninterrupted alphanumeric sk- (40+) and xai- (60+) keys and Z.ai's 32 lowercase hex, dot and 16 alphanumerics, not ordinary hashes, UUIDs, code, URLs or versions.

#### Scenario: Session continuity
- **WHEN** a match recurs, even after resume
- **THEN** unknown names use `unknown-` and six lowercase SHA-256 hex digits, extended on collision; the user gets a one-time name and source notice. The first request fixes the explanation for the session, included if patterns are on or credentials are known.

#### Scenario: Shortened and wrapped credentials
- **WHEN** a preview, shell command or tool limit leaves only part of a known credential
- **THEN** mask runs of 16 or more consecutive characters from any offset with `[secret:NAME:part]`, merging overlaps. Preserve whole-value matches including values of 12–15 characters. Exclude windows from JWT headers and public configuration names, URLs and models. Reserve the `:part` suffix and retain stable request prefixes and cached checks.

#### Scenario: Distinctive unknown prefixes
- **WHEN** a previously unknown sk-ant-, sk-proj-, sk-or-, ghp_, github_pat_, AIza, Slack xox?- or xai- key is shortened
- **THEN** recognize distinctive suffixes from 12 characters, avoiding ordinary words, identifiers and documented markers.
