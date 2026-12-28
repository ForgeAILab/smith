## MODIFIED Requirements

### Requirement: Account usage visibility and manual switching

When the active provider has a credential pool, the TUI SHALL show which pool
member is active, offer an accessible picker listing every member with its
usage meter, cooldown state, and provenance-safe display name, and accept an
explicit manual switch to any member not currently in cooldown. A rotation
offered after limit exhaustion SHALL be presented as an inline prompt the user answers,
stating the cache cost of switching, and its outcome SHALL be recorded in the
transcript. Headless runs SHALL select their member once at session start and
keep it for the whole run, projecting the active member and the typed
exhaustion outcome through the versioned machine output without ever prompting
or rotating.

For ChatGPT, Smith SHALL show the active login in `/status`, every configured
login in `/account` and `smith setup account`, and the newly connected login
on successful connection. Smith SHALL derive the display label locally from
the existing access token, sanitize it for the terminal and bound its length.
Smith SHALL validate email and plan independently, showing a usable email
alone if no plan is usable and falling back to the reference only when email
is unavailable. Shell inspection SHALL NOT refresh or rewrite credentials.
Smith SHALL treat these claims as unverified display data only, never as inputs
to authorization, routing, cache scope or account matching.

#### Scenario: Inspect an existing ChatGPT login

- **GIVEN** a stored ChatGPT bundle with an email and plan in its access token
- **WHEN** the user opens `/account` or `/status` or runs `smith setup account`
- **THEN** Smith shows the email and plan, for example `name@example.com · Pro`,
  without a new login, a network lookup or a credential write
- **AND** the shell command opens no TUI or agent session and lists pooled logins
  in order without refreshing even an expired token

#### Scenario: Connect and distinguish pooled ChatGPT logins

- **WHEN** a user successfully adds another ChatGPT account
- **THEN** the completion identifies the login just added, even if it is not active
- **AND** `/account` lists each login with its own label in pool order
- **AND** after switching, `/status` shows the newly active member's label

#### Scenario: A signed-in account has no usable plan

- **GIVEN** a safe email but an absent, invalid, unsafe or oversized plan
- **WHEN** Smith shows the login
- **THEN** it shows the email alone without guessing the plan

#### Scenario: A signed-in account has no usable email

- **GIVEN** a stored ChatGPT login with absent, invalid, unsafe or oversized email
- **WHEN** Smith shows the login
- **THEN** it shows `Signed in · email not available` with the credential reference
  and the plan if usable, without guessing a value
- **AND** an absent credential is not described as signed in

#### Scenario: The email stays on the requested local surfaces

- **GIVEN** a fixture login with a distinctive email
- **WHEN** the user inspects the account and runs a turn
- **THEN** the decoded email appears only on the local account, status, login
  completion and shell inspection surfaces
- **AND** it does not enter provider requests, model context, session journals
  or snapshots, usage or diagnostic logs, feedback reports or versioned `-p` JSON

#### Scenario: Inspect pool usage

- **GIVEN** the active provider declares a two-member pool
- **WHEN** the user opens the account picker
- **THEN** both members appear in pool order with usage percentage or unknown,
  cooldown state, and which one is active
- **AND** no credential value or secret fragment is displayed

#### Scenario: Manually switch the active account

- **GIVEN** the picker is open and the second member is eligible
- **WHEN** the user selects it
- **THEN** subsequent attempts use the second member
- **AND** the sticky selection persists for future sessions
- **AND** the transcript records the manual switch

#### Scenario: Rotation is offered as an inline prompt and announced

- **GIVEN** an attempt hits limit exhaustion mid-task with an eligible member
  available
- **WHEN** the runtime offers rotation
- **THEN** an inline prompt names the outgoing and incoming members, the outgoing
  member's reset time, and warns that switching resends the turn without the
  provider-side prompt cache
- **AND** confirming it replays the attempt and writes a rotation notice to the
  transcript
- **AND** declining it writes the exhaustion outcome to the transcript instead

#### Scenario: A headless run never rotates

- **GIVEN** `smith -p` starts with a two-member pool and exhausts its member
  mid-run
- **WHEN** the attempt fails with the typed limit-exhaustion error
- **THEN** the run fails with that error and the earliest reset time
- **AND** no prompt is rendered and no member switch occurs
- **AND** machine output names the member the run started on
