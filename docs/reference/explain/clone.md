# rwv clone

## Purpose

Clone a project into the workspace and bring up every member repo at the
commit the project's `rwv.lock` pins. `clone` reproduces a recorded state: it
never advances a pin, and it never writes the lock.

Given a `source` (a URL — `file://` for a local remote — or a shorthand
naming its registry, `<registry>/<owner>/<repo>`), `clone` clones the project repo into `projects/<name>/`, reads its
`rwv.lock`, and clones every member repo. Each member is born attached to the
local counterpart of the branch its `rwv.toml` entry declares, positioned at
the commit the lock pins for it. When no project is active, `clone` then
activates the project it cloned, as `rwv activate` would.

`clone` reads the records the remote holds for the project's branches first,
then records the branch it leaves checked out as `declared` when they hold none
for it (`rwv branch list` shows it).

The project repo comes first and is in its place only once it is whole; then each
member is, as it has come. A clone that is cut short, by Ctrl-C or a kill, keeps
the project and every member that had come, and `rwv update --project <name>`
brings the rest. The same `rwv clone` again is refused (`project-dir-occupied`)
and names that line. What the cut-short clone had brought of the one that was
coming stays in a hidden folder that `rwv doctor` names (`interrupted-clone`). A `post-checkout` hook of yours runs for the
project and for each member once it is in its place, with what it is given at the end of
a clone (for git, `git clone`). One that
fails is named with the line that runs it again, and keeps nothing else from being done.

A plain path is not a source, and neither is a two-segment `<owner>/<repo>`,
which names no registry: `clone` refuses either (`unresolvable-repo-source`)
and names the spellings that are — the shorthand with its registry
(`github/<owner>/<repo>`, listing the built-in registries), `rwv clone
file://<absolute path>` to clone from a local remote, and `rwv update --project
<name>` for a project already at `projects/<name>/`.

### A member the lock cannot place

A clone completes whatever the lock holds. A member that the lock gives no
commit to be at is cloned on the branch its entry declares, at the tip of that
branch on the remote, and listed:

- **`pin` `none`** — the lock has no entry for the member, or there is no
  `rwv.lock` at all. A lock file that is absent pins nothing, so every member
  is listed.
- **`pin` `unreachable`** — the lock pins a commit that no ref in the clone
  reaches: the commit was rewritten away, or sits on a branch the remote no
  longer has.

`clone` writes no lock entry for either. `rwv explain pin` serves the page for
the state, with the choices to settle it. A CI job checks a reproduction by the exit status: a clone that exits `0`
placed every member at its pin.

### A member that could not be cloned

A member whose remote does not answer, or has no branch of the name its entry
declares, is named with why, whatever its role. The project and the other members
stand, and the project is not activated: its ecosystem tools would fail without
that member. The output ends with the two ways on: `rwv update --project <name>`,
which clones what is missing, and `rwv activate <name>`, to work without it.

## Invocation

```
rwv clone <source> [<dir>] [--init-manifest --history <linear|merge|ff-only>] [--allow-non-empty-dir] [--role <role>...] [--repo <selector>...]
          [-j <N>] [--json] [--no-materialize]
```

- `<source>` — full clone URL (`file://` for a local remote) or
  `<registry>/<owner>/<repo>` shorthand.
- `<dir>` — the directory to make the weave in, created when absent. Omitted,
  the weave is made in the working directory itself, not in a new directory
  named after the project. A directory holding anything is refused
  (`occupied-bootstrap-dir`): a weave root is told to clone another project into
  it with `rwv -C <dir> clone <source>`, and any other occupied directory is
  made the weave only with `--allow-non-empty-dir`.
- `--init-manifest` — the repository holds no `rwv.toml` (an empty one
  included): write the skeleton `rwv.toml` and the lock merge driver's
  attribute line, commit those and nothing else as one commit (the first, for an
  empty repository), then clone as usual. Refused (`inapplicable-flag`) for a
  repository that has an `rwv.toml`.
- `--history <linear|merge|ff-only>` — required with `--init-manifest`, and
  only with it: the top-level `history` the written `rwv.toml` records, as
  `rwv init --history` takes it.
- `--allow-non-empty-dir` — make the weave in a non-empty directory that is not
  already a workspace (normally an error).
- `--role <role>` / `--repo <selector>` — clone only the members they name,
  for this run (useful when mirrors are offline). A member left out is not
  listed and is recorded nowhere, so the next `rwv update` clones it. Repeat
  for union; a selector naming no member is refused before any member is
  cloned, leaving nothing on disk.
- `-j <N>` — run up to `N` per-member clones in parallel. Default:
  `min(nproc, 8)`.
- `--json` — emit machine-readable output (see Output below).
- `--no-materialize` — a clone that activates a project runs the integration
  install hooks; this skips them, and `rwv materialize` runs them later. The
  activation itself still happens.

Run `rwv clone --help` for the full clap surface.

## Output

Default text output is one line per member on the standard text channel,
saying whether it was cloned at its pin or at its branch's tip. Errors
(including per-member failures) are printed to stderr. A summary line reports
how many repos are ready. When members were left, each is then printed as
`rwv clone: <repo>: pin none` or `rwv clone: <repo>: pin unreachable`, with the
choices that settle it and the route line `rwv explain pin`.

Under `--json`, `clone` emits a single JSON envelope after all repos finish,
whatever `-j` is:

```
{
  "$schema": "<url>",
  "outcomes": [ { "path": "...", ... }, ... ],
  "left": [ { "path": "...", "axis": "pin", "state": "none", ... }, ... ],
  "placements": [ { "path": "...", "absolute_path": "...", "files": { ... } }, ... ],
  "skipped": [ { "effect": "install-hooks", "reason": "no-materialize", "remedy": "rwv materialize" }, ... ]
}
```

`outcomes` lists the repos sorted by repo path, however the workers finished.
Each record has the shape: `path` (manifest-relative), `absolute_path`
(on-disk), `status` (`ok` / `failed`), `message` (human-readable detail;
absent for `ok`, present for `failed`), and, on a `failed` record whose cause
is a refusal, `refusal`: its token, which `rwv explain <token>` resolves. A
record carries `moved_from`, the branch the checkout was moved off, when it
was neither a declared branch nor named after a recorded weave branch, and
`facts`, what holds for the member in its expected state, such as the branch
it would sit on being checked out in another workspace. The envelope's
`resolution` names the weave root, the workweave when there is one, and the
project; it is absent when no project is resolved.

`left` lists the members the clone brought without a commit to place them
at, one record each: `path`, `axis` (`pin`), `state` (`none` or `unreachable`)
and the `choices` that settle it. A member that could not be cloned is not in it:
its outcome is `failed`. The exit status is `0` exactly when `left` is empty and
no outcome is `failed`.

File counts are never on an outcome. Each checkout whose files the clone
placed gets a placement record: `path`, `absolute_path` (the checkout the
files are in), and `files` (`reflinked`, `hardlinked`, `written`). The
envelope lists them under `placements`, empty when nothing was placed.

A clone that does not activate a project says so in one line naming the
command that does it: `rwv clone: skipping auto-activate (project '<active>'
already active); `rwv activate <cloned>` selects it and runs its install
hooks` (on stdout in text mode, stderr under `--json`). An activation run with
`--no-materialize` says: `[skipped] core: the install hooks did not run
(--no-materialize); `rwv materialize` runs them`. A hook whose tool is not on
`PATH` gets its `tool-missing` warning. The envelope records the same facts in
`skipped`. Each record carries `effect` (`install-hooks`,
`integration-files`, `weave-root-links` or `activation`), `integration`
(present only when one integration's part was skipped), `reason`
(`no-materialize`, `inside-workweave` or `narrowed`, or an object naming what
it concerns: `{"tool-missing": {"tool": …}}`, `{"not-presented": {"project":
…}}`, `{"project-already-active": {"project": …}}`) and `remedy`, the command
that performs the effect.

The `$schema` URL points to the committed schema artifact.

Schema:

https://raw.githubusercontent.com/cwalv/repoweave/v0.28.4/docs/reference/schemas/clone.json (`rwv explain clone --schema` prints it in full)

## Exit codes

- `0` — the project repo and every member repo cloned, and every member sits at
  its pin.
- `3` — the clone completed, and left at least one member without a commit to
  place it at (`pin` `none` or `pin` `unreachable`; `rwv explain pin` serves the
  page for the state), or could not clone at least one. Everything else was done,
  but for the activation where a member is missing. Under `--json` the envelope
  is complete: `left` names the first, an outcome `failed` the second. Also where
  a `post-checkout` hook failed, or the activation left something for you to
  settle (`rwv explain activate`); stderr names each.
- `1` — the project repo failed to clone, or the clone was refused: nothing of
  the project is left on disk. An activation that is refused ends so too, with
  the project and its members in their places.
- `2` — the arguments did not parse.

## Examples

Clone a project from a GitHub shorthand:

```
rwv clone github/owner/myproject
```

Same, with a full URL:

```
rwv clone https://github.com/owner/myproject.git
```

CI — fail unless every member sits at the commit the lock pins:

```
rwv clone github/owner/myproject
```

Leave the reference members out (faster when mirrors are offline):

```
rwv clone github/owner/myproject --role owned --role fork --role dependency
```

Clone with 4 workers and emit the JSON envelope:

```
rwv clone github/owner/myproject -j 4 --json
```

Get the paths of the members the lock left unpinned:

```
rwv clone github/owner/myproject --json | jq -r '.left[].path'
```

## Common errors

- *cannot clone project 'X': projects/X already exists* — if that is the
  project you meant, `rwv update --project X` brings up its members in place;
  otherwise run `rwv clone <source> <dir>` with a new or empty directory, which
  becomes a weave of its own.
- *`<dir>` is a weave already* and *`<dir>` is not empty*
  (`occupied-bootstrap-dir`) — the first names `rwv -C <dir> clone <source>`,
  which adds the project to that weave; the second asks for a new or empty
  directory, or `--allow-non-empty-dir`.
- *`<source>` holds no `rwv.toml`, so it is not a project* (`not-a-project`) —
  the repository is not a project. Nothing was left on disk, unless something
  was put into the clone since, which then stays and is named; the line it
  prints, `rwv clone <source> --init-manifest --history <linear|merge|ff-only>`,
  makes it one.
- *no repoweave workspace found and … is not empty* — the current directory
  is not a workspace; use `--allow-non-empty-dir` to clone here anyway.
- *is a plain path, which names no remote* — spell a local remote as
  `file://<absolute path>`, or run `rwv update --project <name>` for a project
  already in the weave.
- *repository not found* — the source URL is wrong or the remote is private
  and credentials aren't configured.
- *branch … does not exist on the remote* — a member's `branch` names a branch
  the remote does not have, so there is no tip to place the member at.
- *network-error* — connectivity issue; retry.
