## ADDED Requirements

### Requirement: Preserve existing secrets in edits
Only edit SHALL resolve registered names and unknown digest markers, and only for values already in the target file. Issuance in this process SHALL NOT be required.

#### Scenario: Maintaining Smith configuration across resume
- **WHEN** an agent reads configuration and a second process resumes, edits and overwrites from history
- **THEN** old text matches and the file retains the correct values, including multiple unknowns identified from the original file.

#### Scenario: Unsafe or literal destination
- **WHEN** an edit contains marker-shaped text
- **THEN** preserve ordinary names and unambiguous literal occurrences; refuse missing credentials or ambiguous substitutions with a reason and no write.

#### Scenario: Incomplete credential
- **WHEN** an edit uses a `:part` marker in either match or replacement text
- **THEN** reject it with a reason rather than writing a fragment, expanding it to a whole credential or writing the marker.
