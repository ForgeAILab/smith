## ADDED Requirements

### Requirement: The project root is the folder the user named

An explicit `--project PATH` SHALL be the project root for every command that
accepts it, and Smith MUST NOT use a `.smith` directory above it. Without
`--project`, the root SHALL be the nearest folder that contains `.smith`, from
the current folder up to and including the nearest git root; when there is none,
or no git root and no `.smith` above, the rules for the current folder SHALL
apply as before. A git root is a folder with a `.git` directory or file, so
worktrees and submodules count. The user's own `~/.smith` MUST NOT make the home
folder a project. An explicit `--project` that does not exist or is not a
directory SHALL be refused before any provider request.

#### Scenario: A named copy inside a larger tree

- **GIVEN** `a/.smith` exists and `a/b/c` is a git repository without `.smith`
- **WHEN** the user runs `smith -p` with `--project a/b/c`
- **THEN** the workspace, the shell's working directory, and the session's
  project are `a/b/c`
- **AND** no configuration or file under `a` outside `a/b/c` is used

#### Scenario: Discovery stops at the repository

- **GIVEN** `a/.smith` exists and `a/b` is a git repository without `.smith`
- **WHEN** the user runs Smith in `a/b/src` without `--project`
- **THEN** `a` is not the root

#### Scenario: A subfolder of a configured repository

- **GIVEN** `repo/.git` and `repo/.smith` exist
- **WHEN** the user runs Smith in `repo/src` without `--project`
- **THEN** the root is `repo`

#### Scenario: A linked worktree

- **GIVEN** a git worktree, whose `.git` is a file, below a folder with `.smith`
- **WHEN** the user runs Smith inside the worktree without `--project`
- **THEN** the folder above the worktree is not the root

### Requirement: Smith says which folder it works in

Smith SHALL show the resolved project root when an interactive session starts.
A headless run SHALL print it once on stderr before the first provider request,
and its JSON result SHALL carry it as `workspace`. `smith config explain
workspace` SHALL print the root and the rule that chose it, without a provider
request.

#### Scenario: A headless caller checks the folder

- **WHEN** a headless run with JSON output completes, fails, or is cancelled
  after its project resolved
- **THEN** the result's `workspace` is the canonical project root

#### Scenario: Asking without a model

- **WHEN** the user runs `smith config explain workspace --project a/b/c`
- **THEN** it prints `a/b/c` and that `--project` named it
