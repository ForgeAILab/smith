## ADDED Requirements

### Requirement: Token setting for the start of the automatic summary
Smith SHALL resolve `context.compaction.compact_above` as a whole number of tokens with ordinary configuration provenance and a built-in default of 200000. `0` SHALL turn the setting off, leaving the 85% rule. A value from 1 to 49,999 SHALL be rejected at load with its source. A profile SHALL be able to override it in `[profiles.<name>.context.compaction]`. Smith SHALL work with the key absent.

#### Scenario: No setting
- **WHEN** no layer sets the key
- **THEN** Smith uses 200000 and `smith config explain context.compaction.compact_above` names the built-in default

#### Scenario: A profile raises it
- **GIVEN** the user layer sets nothing and `[profiles.research.context.compaction]` sets `compact_above = 300000`
- **WHEN** a session runs with the `research` profile
- **THEN** the automatic summary starts at 300,000 tokens on a large-window model
- **AND** other profiles keep 200,000

#### Scenario: Turned off
- **WHEN** a layer sets `compact_above = 0`
- **THEN** the automatic summary starts at 85% of the input budget only

#### Scenario: A value that is too small
- **WHEN** a layer sets `compact_above = 2000`
- **THEN** Smith stops at load and names the file, the key and the line

### Requirement: The unused high watermark setting is retired
Smith SHALL still load `context.compaction_high_watermark_percent`, SHALL give it no effect, and SHALL print one startup notice that names `context.compaction.compact_above` as the setting for the start of a summary. The key SHALL NOT appear in the documentation or its examples. `context.compaction_low_watermark_percent` SHALL stay, as the size trimming aims for when a request is over the hard input limit, and SHALL be validated on its own from 1 to 99. A configuration that sets neither key SHALL behave exactly as before.

#### Scenario: An old configuration
- **GIVEN** a configuration copied from the earlier documentation with `compaction_high_watermark_percent = 85`
- **WHEN** Smith starts
- **THEN** it starts, prints the notice once, and behaves as if the key were absent

#### Scenario: A configuration that was valid stays valid
- **GIVEN** a configuration with `compaction_high_watermark_percent = 95` and `compaction_low_watermark_percent = 90`
- **WHEN** Smith loads it
- **THEN** it loads, and trimming on overflow still aims for 90% of the input budget
