## ADDED Requirements

### Requirement: A read file stays inline up to the output ceiling

Smith SHALL keep a `read` outcome inline when its serialization fits the
resolved `limits.tool_output_limit_bytes`, regardless of
`context.tool_output_inline_bytes`. A larger text outcome SHALL be stored
unchanged as an artifact, and the model SHALL receive the file's beginning up to
that ceiling with the reference, as a fetched page does.

#### Scenario: A 13 KB source file under default settings

- **GIVEN** `tool_output_inline_bytes = 8192` and the default 64 KiB output
  ceiling
- **WHEN** the model reads a 13 KB source file
- **THEN** it receives the whole file in that result
- **AND** no artifact is stored for it
