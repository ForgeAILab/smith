## ADDED Requirements

### Requirement: Manual compaction runs at any size
`/compact` SHALL summarize everything before the latest exchange, whatever the size of the conversation or the model's window, and SHALL keep recent user messages within their token budget. Automatic compaction SHALL keep its larger retention.

#### Scenario: Small chat on a large window
- **WHEN** the user runs `/compact` in an idle chat of two or more exchanges that automatic compaction would leave alone
- **THEN** a summary is written, also after a restart

#### Scenario: Nothing before the latest exchange
- **WHEN** nothing before the latest exchange is left to summarize
- **THEN** no request is sent and the notice says so

### Requirement: The summary model chooses the files to keep
Smith SHALL offer the summary model the files opened in the summarized part and SHALL attach those it names, in its order, within the existing limits. Names outside the offer SHALL be ignored. Without a valid answer Smith SHALL attach the newest edits, then the newest reads.

#### Scenario: The model names files
- **WHEN** the notes end with a list of files to keep
- **THEN** only the offered files on it are attached and the list is not part of the notes

#### Scenario: The model needs no file
- **WHEN** the list is empty
- **THEN** no file is attached
