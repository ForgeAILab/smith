## MODIFIED Requirements

### Requirement: Bounded image window with a stable prefix

Smith SHALL keep recent pictures until 60 images or 12 MB, then retain
`inline_images`, subject to provider limits. The newest user input remains
protected. Text-only projections SHALL stay unchanged.

#### Scenario: Small screenshots

- **WHEN** the 60th small historical screenshot arrives with defaults
- **THEN** the newest 20 remain inline and older ones become placeholders

## ADDED Requirements

### Requirement: Smaller uploads

Smith SHALL try deterministic JPEG off the UI thread for opaque images over
150 KB, keeping the same dimensions and never changing the source.

#### Scenario: Useful savings

- **WHEN** the JPEG is no more than half the original size
- **THEN** Smith sends it instead of the large opaque picture
