# rwv init

## Purpose

Create a new project in the workspace. A project that already exists on a
remote comes from `rwv clone <source>`, the one verb that takes a project from
a remote. `init` is the day-0 verb: it bootstraps the workspace (if needed), creates
`projects/<name>/`, writes a skeletal `rwv.toml`, authors the integration
files it implies, commits exactly the files it wrote as the project's first
commit, and auto-activates the project when none is active. It records the branch the
project repo is on as `declared` (`rwv branch list` shows it).

`rwv init <name>` authors what an empty manifest implies — with the default
integrations, `<name>.code-workspace` — before it activates, so a new project
starts with nothing for `rwv doctor` to report.

### Empty-directory bootstrap

When invoked in an empty directory that has no workspace markers, `rwv init`
creates the minimal workspace skeleton (`projects/`) before proceeding. This
makes the standard day-0 flow work immediately:

```
mkdir my-ws && cd my-ws
rwv init my-project --history linear   # bootstraps projects/ and initializes the project
rwv member add <url>              # works — workspace context resolves
```

Running `rwv init` in a non-empty, non-workspace directory is refused with a
clear error naming the state and the corrective action.

If CWD is already a workspace, `init` skips the bootstrap and creates the
project directory inside the existing workspace.

### New-project form (`rwv init <name> --history <h>`)

1. Validates `<name>` against rwv's naming rules, before anything touches
   disk.
2. Bootstraps the workspace skeleton if CWD is empty.
3. Resolves the weave root from CWD.
4. Creates `projects/<name>/`.
5. Initializes a repository in the new directory (for git, `git init`).
6. Writes a skeletal `rwv.toml`: a bare `[repositories]` table and the
   top-level `history` `--history` names.
7. Sets up the lock merge driver: `rwv.lock merge=rwv-lock` in
   `.gitattributes`, and `merge.rwv-lock.driver` naming `rwv lock
   --merge-driver %O %A %B` in the project repo's config.
8. If `--provider` is given, adds a git remote using the registry's clone URL
   pattern and records it as the project repo's url remote, the remote `rwv
   push` publishes the project repo to.
9. Authors the integration files the empty manifest implies into
   `projects/<name>/`, and writes the `rwv.lock` of a project with no
   members, so the project is never without one.
10. Commits `rwv.toml`, `rwv.lock`, `.gitattributes` and the authored
    integration files as the project repo's first commit, and nothing else. It
    does not push.
11. Activates the project (writes `.rwv-active`, surfaces symlinks) when no
    project is active. Where one is, it prints `rwv init: skipping
    auto-activate (project '<active>' already active)` with `rwv activate
    <name>` as the command that selects the new one, and leaves `.rwv-active`
    alone. With `--no-activate` it prints `rwv activate <name>` as the first
    next step instead.

Before anything is written, `init` refuses when no commit author is
configured, naming the setting. A commit refused after the files are written
(a commit hook that declines it) names the files left uncommitted, and the
project is not activated.

## Invocation

```
rwv init <name> --history <linear|merge|ff-only> [--provider <registry/owner>] [--no-activate]
```

- `<name>` — project name. Creates `projects/<name>/` as a new repository (for git, `git init`) with a
  skeletal `rwv.toml`.
- `--history <linear|merge|ff-only>` — required: how a repo holding new work
  takes in when it lands, recorded as the project's top-level `history`.
  Leaving it out is a usage error naming the three values.
- `--no-activate` — create the project without selecting it even when none is active, leaving
  `.rwv-active` and the weave-root links with the project they present.
- `--adopt-project-repo` — make the repository already at
  `projects/<name>`, which holds no `rwv.toml`, the project: write the skeleton
  `rwv.toml` and the lock merge driver's attribute line into it and commit
  them, as `rwv clone --init-manifest` does for a cloned one.
- `--provider <registry/owner>` — configure a git remote for the new project
  repo. Format: `<registry>/<owner>` (e.g., `github/myorg`). The remote URL
  is derived from the named registry. Known registries: `github`, `gitlab`,
  `bitbucket`.

Run `rwv init --help` for the full clap surface.

## Output

Progress messages to stderr:

- `Bootstrapped workspace at <path> (created projects/)` — emitted when an
  empty directory is converted into a workspace.
- `Initialized project '<name>' at <path>` — project created successfully.
- `Committed <files>` — the files `init` wrote, committed.

Integration activation output follows on stderr (symlinks created/updated).
A hook whose tool is not on `PATH` is skipped with its `tool-missing` warning.

## Exit codes

- `0` — project created and committed, and activated when no project was
  active.
- non-zero — CWD is a non-empty non-workspace directory; project already
  exists at `projects/<name>/`; the provider registry is unknown; no commit
  author is configured; the commit failed; or activation returned
  an error.

## Examples

Bootstrap a fresh workspace and create the first project:

```
mkdir my-ws && cd my-ws
rwv init my-project --history linear
```

Create a project in an existing workspace:

```
rwv init another-project --history merge --no-activate
```

Create a project and configure a GitHub remote:

```
rwv init my-lib --history linear --provider github/myorg
```

## Common errors

- *invalid project name* — `<name>` fails rwv's naming rules: an ambiguous
  `--` delimiter or an embedded `+` are `unrenderable-name`; anything else git
  won't accept as a ref component is `invalid-ref-name`. Refused before
  anything touches disk — see the token `rwv explain` prints for the exit.
- *`rwv init` requires either an existing workspace or an empty directory* —
  CWD contains files but is not a repoweave workspace. Run `rwv init` in a
  fresh empty directory, or `cd` into an existing workspace.
- *project '<name>' already exists at projects/<name>/* — a project directory
  with this name already exists. Choose a different name or remove the
  existing directory. A second `init` of the same name changes and commits
  nothing.
- *no author is configured for that commit* — `init` commits what it writes;
  configure the author name and email it prints, then run it again. Nothing
  was written.
- *invalid --provider format '...', expected 'registry/owner'* — the
  `--provider` argument must be `<registry>/<owner>` (e.g., `github/myorg`).
- *unknown registry '...'* — the registry name is not one of `github`,
  `gitlab`, `bitbucket`.
