## ADDED Requirements

### Requirement: Read output separates line numbers from file text

`read` SHALL separate each line number from the line's text with one tab, and
its description SHALL say that the file's text starts after that tab.

#### Scenario: An indented line

- **GIVEN** a file whose twelfth line is indented by four spaces
- **WHEN** the model reads the file
- **THEN** that line is rendered as `12`, a tab, and the line's exact text

### Requirement: A whitespace-only edit miss names the near match

A failed `edit` SHALL show the near match when `old_string` differs from exactly
one place in the file only in each line's leading whitespace. The error SHALL
give that place's starting line number and exact text, bounded in length. The
file SHALL remain unchanged.

#### Scenario: Indentation is two columns too deep

- **GIVEN** a block indented by four spaces in the file
- **WHEN** the model sends the same block indented by six spaces as
  `old_string`
- **THEN** the edit fails and the file is unchanged
- **AND** the error shows the line number and the block as it is in the file
